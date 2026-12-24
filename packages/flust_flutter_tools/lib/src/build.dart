import 'dart:convert';
import 'dart:io';

import 'package:flutter_tools_core/flutter_tools_core.dart';
import 'package:flutter_tools_extension/flutter_tools_extension.dart';

import 'engine.dart';
import 'project.dart';

// Flust apps are host builds for now: the Dart side is built exactly like a
// Linux desktop app (same kernel, same AOT snapshot), only the runner differs.
final String _kTargetPlatform = hostTargetPlatform;

/// `flutter build flust`: the Dart bundle, the Cargo binary and the engine
/// library, laid out the way Flust loads them:
///
/// ```
/// bundle/<binary>
/// bundle/data/flutter_assets/       (with vmservice_snapshot.dill in debug)
/// bundle/data/icudtl.dat
/// bundle/lib/libapp.so              (profile and release)
/// bundle/lib/libflutter_engine.so
/// bundle/lib/libvmservice_snapshot.so  (profile)
/// ```
final class FlustBuildTarget extends BuildTarget {
  FlustBuildTarget()
    : super(
        description: 'Build a Flust (Rust, Wayland) application.',
        outputDir: '${BuiltInPlaceholders.outputDir}/flust/${BuiltInPlaceholders.buildMode}',
        targetPlatform: _kTargetPlatform,
      );

  @override
  String get name => FlustBuildService.buildTargetName;

  @override
  Set<ExtensionArtifact> get artifacts => const <ExtensionArtifact>{
    BuiltInArtifacts.icuData,
    kDebugEngineArtifact,
  };

  @override
  Future<ExtensionBuildResult> build(ExtensionBuildContext context) async {
    final projectDir = Directory.fromUri(context.projectRoot);
    final Directory? runnerDir = findRunnerDirectory(projectDir);
    if (runnerDir == null) {
      throw ToolExtensionException(
        'No Cargo.toml in ${projectDir.path}/flust or ${projectDir.path}.',
      );
    }
    final String flutterRoot = Directory.fromUri(context.flutterRoot).path;
    final bundleDir = Directory('${Directory.fromUri(context.outputDir).path}/bundle');
    final dataDir = Directory('${bundleDir.path}/data');
    final libDir = Directory('${bundleDir.path}/lib');
    final String mode = context.buildMode.cliName;
    final Directory engineDir = _engineDirectory(context, flutterRoot);

    // 1. The Dart side, through this extension's assemble targets: kernel and
    //    assets in debug, plus the AOT snapshot (libapp.so) otherwise.
    final dartOut = Directory('${Directory.fromUri(context.outputDir).path}/dart');
    final String flutter = '$flutterRoot/bin/flutter';
    stdout.writeln('Building the Dart bundle ($mode)...');
    final int assembleExitCode = await _run(flutter, <String>[
      'assemble',
      '--no-version-check',
      '--output=${dartOut.path}',
      '-dTargetPlatform=$_kTargetPlatform',
      '-dBuildMode=$mode',
      '-dTargetFile=${context.mainPath}',
      '-dTrackWidgetCreation=${context.trackWidgetCreation}',
      '-dTreeShakeIcons=${context.treeShakeIcons}',
      '-dDartObfuscation=${context.dartObfuscation}',
      if (context.flavor case final String flavor when flavor.isNotEmpty) '-dFlavor=$flavor',
      if (context.buildName case final String buildName) '-dBuildName=$buildName',
      if (context.buildNumber case final String buildNumber) '-dBuildNumber=$buildNumber',
      if (context.splitDebugInfo case final Uri splitDebugInfo)
        '-dSplitDebugInfo=${splitDebugInfo.toFilePath()}',
      if (context.dartDefines.isNotEmpty)
        '--DartDefines=${_encodeDartDefines(context.dartDefines)}',
      if (context.extraFrontEndOptions.isNotEmpty)
        '--ExtraFrontEndOptions=${context.extraFrontEndOptions.join(',')}',
      if (context.extraGenSnapshotOptions.isNotEmpty)
        '--ExtraGenSnapshotOptions=${context.extraGenSnapshotOptions.join(',')}',
      FlustDartBundle.targetName(context.buildMode),
    ], workingDirectory: projectDir.path);
    if (assembleExitCode != 0) {
      throw ToolExtensionException('flutter assemble failed with exit code $assembleExitCode.');
    }

    // 2. The Rust side, linked with the engine library that is bundled below.
    stdout.writeln('Building the runner (${runnerDir.path})...');
    // The engine's build mode follows FLUST_BUILD_MODE, not Cargo's profile.
    final environment = <String, String>{
      'FLUTTER_ROOT': flutterRoot,
      'FLUST_BUILD_MODE': mode,
      'FLUTTER_ENGINE_LIB_PATH': engineDir.path,
    };
    final (int cargoExitCode, List<String> executables) = await _cargoBuild(
      release: context.buildMode != BuildMode.debug,
      workingDirectory: runnerDir.path,
      environment: environment,
    );
    if (cargoExitCode != 0) {
      throw ToolExtensionException(
        'Building the runner failed (cargo exit code $cargoExitCode).',
      );
    }
    if (executables.length != 1) {
      throw ToolExtensionException('Expected the runner to build one binary, got: $executables.');
    }
    final executable = File(executables.single);

    // 3. The bundle.
    if (bundleDir.existsSync()) {
      bundleDir.deleteSync(recursive: true);
    }
    dataDir.createSync(recursive: true);
    libDir.createSync(recursive: true);
    final flutterAssets = Directory('${dataDir.path}/flutter_assets');
    _copyDirectory(Directory('${dartOut.path}/flutter_assets'), flutterAssets);
    if (context.buildMode == BuildMode.debug) {
      File('${dartOut.path}/$_kKernelBlob').copySync('${flutterAssets.path}/$_kKernelBlob');
    } else {
      File('${dartOut.path}/lib/$_kLibApp').copySync('${libDir.path}/$_kLibApp');
    }
    final String? icuData = context.resolvedArtifacts[BuiltInArtifacts.icuData.name];
    if (icuData == null) {
      throw ToolExtensionException('Missing icuData artifact.');
    }
    File(icuData).copySync('${dataDir.path}/icudtl.dat');

    File('${engineDir.path}/$kEngineLibrary').copySync('${libDir.path}/$kEngineLibrary');
    // The engine loads the Dart VM service from a file of its own, except in
    // release, which has none.
    final (String, String)? vmService = switch (context.buildMode) {
      BuildMode.debug => (kVmServiceKernel, flutterAssets.path),
      BuildMode.profile => (kVmServiceLibrary, libDir.path),
      _ => null,
    };
    if (vmService case (final String name, final String destination)) {
      final source = File('${engineDir.path}/$name');
      if (source.existsSync()) {
        source.copySync('$destination/$name');
      } else {
        stdout.writeln(
          'Warning: no $name in ${engineDir.path}. '
          'Hot reload and DevTools need it with engines since Flutter 3.52.',
        );
      }
    }

    final String binaryName = executable.uri.pathSegments.last;
    final File bundled = executable.copySync('${bundleDir.path}/$binaryName');
    return ExtensionBuildResult(executableUri: bundled.absolute.uri);
  }
}

/// The directory of the engine library to build with.
Directory _engineDirectory(ExtensionBuildContext context, String flutterRoot) {
  if (engineOverride case final Directory directory) {
    if (!File('${directory.path}/$kEngineLibrary').existsSync()) {
      throw ToolExtensionException(
        'FLUTTER_ENGINE_LIB_PATH is set, but there is no $kEngineLibrary in ${directory.path}.',
      );
    }
    return directory;
  }
  if (context.buildMode == BuildMode.debug) {
    final String? path = context.resolvedArtifacts[kDebugEngineArtifact.name];
    if (path == null) {
      throw ToolExtensionException('Missing ${kDebugEngineArtifact.name} artifact.');
    }
    return Directory(path);
  }
  final String? engineVersion = readEngineVersion(flutterRoot);
  final Directory? local = engineVersion == null
      ? null
      : findLocalEngine(engineVersion, context.buildMode);
  if (local == null) {
    final String mode = context.buildMode.cliName;
    throw ToolExtensionException(
      'No $mode engine library for engine ${engineVersion ?? '(unknown version)'}. Flutter only '
      'publishes debug ones: build it with `tools/flutter-fork build-engine $mode` in the flust '
      'repository, or set FLUTTER_ENGINE_LIB_PATH to a directory with a $kEngineLibrary built '
      'for this engine version.',
    );
  }
  return local;
}

/// [BuildService] contributing `flutter build flust`.
final class FlustBuildService extends BuildService {
  static const String buildTargetName = 'flust';

  @override
  List<BuildTarget> get buildTargets => <BuildTarget>[FlustBuildTarget()];

  @override
  List<AssembleTarget> get assembleTargets => <AssembleTarget>[
    FlustDartBundle(BuildMode.debug),
    FlustDartBundle(BuildMode.profile),
    FlustDartBundle(BuildMode.release),
  ];
}

const String _kKernelBlob = 'kernel_blob.bin';
const String _kLibApp = 'libapp.so';

/// `flutter assemble flust_dart_bundle_<mode>`: the Dart side of a Flust
/// bundle, without the GTK runner that Flutter's Linux bundle targets unpack.
///
/// ```text
/// <output>/flutter_assets  -> {BUILD_DIR}/flutter_assets (symlink)
/// <output>/kernel_blob.bin    (debug)
/// <output>/lib/libapp.so      (profile and release)
/// ```
///
/// There is no built-in AOT target yet
/// (https://github.com/flutter/flutter/issues/197344), so profile and release
/// depend on Flutter's internal `aot_elf_<mode>` targets by name
/// (https://forge.lab.vially.dev/vially/flust/issues/29). The host registers
/// them for android-arm, so the cache hashes that `gen_snapshot`, but they run
/// the one for `-dTargetPlatform`.
final class FlustDartBundle extends AssembleTarget {
  FlustDartBundle(this.buildMode)
    : super(
        description: 'The Dart side of a Flust bundle: assets, plus the kernel or AOT snapshot.',
        targetPlatform: _kTargetPlatform,
      );

  final BuildMode buildMode;

  static String targetName(BuildMode buildMode) => 'flust_dart_bundle_${buildMode.cliName}';

  @override
  String get name => targetName(buildMode);

  @override
  List<String> get dependencies => <String>[
    BuiltInTargets.copyAssets,
    if (buildMode == BuildMode.debug)
      BuiltInTargets.kernelSnapshot
    else
      'aot_elf_${buildMode.cliName}',
  ];

  @override
  List<ExtensionSource> get inputs => <ExtensionSource>[
    ExtensionSource.pattern('${BuiltInPlaceholders.buildDir}/${_snapshot.$1}'),
  ];

  @override
  List<ExtensionSource> get outputs => <ExtensionSource>[
    ExtensionSource.pattern('${BuiltInPlaceholders.outputDir}/${_snapshot.$2}'),
  ];

  /// The snapshot in the build directory, and where it goes in the output.
  (String, String) get _snapshot =>
      buildMode == BuildMode.debug ? ('app.dill', _kKernelBlob) : ('app.so', 'lib/$_kLibApp');

  @override
  Future<void> build(ExtensionAssembleContext context) async {
    // Assets are linked rather than copied: an extension target can't declare
    // copy_assets' depfile, so a copy would go stale when only an asset changes
    // (this target only reruns when the snapshot does).
    final flutterAssets = Link.fromUri(context.outputDir.resolve('flutter_assets'));
    final String assetsSource = context.buildDir.resolve('flutter_assets').toFilePath();
    final FileSystemEntityType type = FileSystemEntity.typeSync(
      flutterAssets.path,
      followLinks: false,
    );
    if (type == FileSystemEntityType.link) {
      flutterAssets.updateSync(assetsSource);
    } else {
      if (type != FileSystemEntityType.notFound) {
        // A real directory, left by an earlier version of this extension.
        Directory(flutterAssets.path).deleteSync(recursive: true);
      }
      flutterAssets.createSync(assetsSource, recursive: true);
    }

    final (String snapshot, String destination) = _snapshot;
    final source = File.fromUri(context.buildDir.resolve(snapshot));
    if (!source.existsSync()) {
      throw ToolExtensionException('Missing ${source.path}.');
    }
    final target = File.fromUri(context.outputDir.resolve(destination));
    target.parent.createSync(recursive: true);
    source.copySync(target.path);
  }
}

String _encodeDartDefines(Map<String, String> defines) => <String>[
  for (final MapEntry<String, String> entry in defines.entries)
    base64.encode(utf8.encode('${entry.key}=${entry.value}')),
].join(',');

/// Builds the runner's binary and returns the paths of the binaries cargo
/// produced.
///
/// The binary looks for the engine library and `libapp.so` in `lib/` next to
/// itself (an `$ORIGIN/lib` run path), so the bundle runs without
/// LD_LIBRARY_PATH. The link argument is passed with `cargo rustc`, which
/// only applies it to the binary: changing RUSTFLAGS instead would rebuild
/// every dependency whenever plain `cargo build` and `flutter build`
/// alternate.
Future<(int, List<String>)> _cargoBuild({
  required bool release,
  required String workingDirectory,
  required Map<String, String> environment,
}) async {
  final Process process = await Process.start(
    'cargo',
    <String>[
      'rustc',
      if (release) '--release',
      '--message-format=json-render-diagnostics',
      '--',
      r'-Clink-arg=-Wl,-rpath,$ORIGIN/lib',
    ],
    workingDirectory: workingDirectory,
    environment: environment,
  );
  final executables = <String>[];
  final Future<void> stdoutDone = process.stdout
      .transform(const Utf8Decoder(allowMalformed: true))
      .transform(const LineSplitter())
      .listen((String line) {
        final Object? message;
        try {
          message = json.decode(line);
        } on FormatException {
          stdout.writeln(line);
          return;
        }
        if (message case {
          'reason': 'compiler-artifact',
          'executable': final String path,
          'target': {'kind': final List<Object?> kind},
        } when kind.contains('bin')) {
          executables.add(path);
        }
      })
      .asFuture<void>();
  final Future<void> stderrDone = process.stderr.listen(stderr.add).asFuture<void>();
  final int exitCode = await process.exitCode;
  await (stdoutDone, stderrDone).wait;
  return (exitCode, executables);
}

Future<int> _run(String executable, List<String> arguments, {String? workingDirectory}) async {
  final Process process = await Process.start(
    executable,
    arguments,
    workingDirectory: workingDirectory,
  );
  final (int exitCode, _, _) = await (
    process.exitCode,
    process.stdout.listen(stdout.add).asFuture<void>(),
    process.stderr.listen(stderr.add).asFuture<void>(),
  ).wait;
  return exitCode;
}

void _copyDirectory(Directory source, Directory destination) {
  destination.createSync(recursive: true);
  for (final FileSystemEntity entity in source.listSync(followLinks: false)) {
    final String name = entity.uri.pathSegments.lastWhere((String e) => e.isNotEmpty);
    if (entity is Directory) {
      _copyDirectory(entity, Directory('${destination.path}/$name'));
    } else if (entity is File) {
      entity.copySync('${destination.path}/$name');
    }
  }
}
