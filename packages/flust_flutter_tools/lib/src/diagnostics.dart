import 'dart:io';

import 'package:flutter_tools_core/flutter_tools_core.dart';
import 'package:flutter_tools_extension/flutter_tools_extension.dart';

import 'engine.dart';

/// `flutter doctor` section for Flust: the Rust toolchain, a Wayland session
/// and the engine libraries.
final class FlustDiagnostics extends DiagnosticsExtension {
  @override
  String get title => 'Flust';

  @override
  Future<List<ValidationResult>> runDiagnostics() async {
    final messages = <ValidationMessage>[];
    var type = ValidationType.success;

    for (final tool in <String>['cargo', 'rustc']) {
      try {
        final ProcessResult result = await Process.run(tool, <String>['--version']);
        if (result.exitCode == 0) {
          messages.add(ValidationMessage((result.stdout as String).trim()));
          continue;
        }
      } on ProcessException {
        // Reported below.
      }
      type = ValidationType.missing;
      messages.add(ValidationMessage.error('$tool not found; install Rust with rustup.'));
    }

    final String? wayland = Platform.environment['WAYLAND_DISPLAY'];
    if (wayland == null || wayland.isEmpty) {
      if (type == ValidationType.success) {
        type = ValidationType.partial;
      }
      messages.add(
        const ValidationMessage.hint('WAYLAND_DISPLAY is not set; Flust apps need a Wayland session.'),
      );
    } else {
      messages.add(ValidationMessage('Wayland display: $wayland'));
    }

    messages.addAll(_engineMessages());

    return <ValidationResult>[ValidationResult(type, messages)];
  }

  /// Which build modes have an engine library. A missing one is only a hint:
  /// debug builds work without the others.
  List<ValidationMessage> _engineMessages() {
    if (engineOverride case final Directory directory) {
      return <ValidationMessage>[
        ValidationMessage('Engine library: ${directory.path} (FLUTTER_ENGINE_LIB_PATH)'),
      ];
    }
    final String? flutterRoot = Platform.environment['FLUTTER_ROOT'];
    final String? engineVersion = flutterRoot == null ? null : readEngineVersion(flutterRoot);
    if (engineVersion == null) {
      return const <ValidationMessage>[];
    }
    return <ValidationMessage>[
      ValidationMessage('Engine $engineVersion (debug): downloaded when needed'),
      for (final buildMode in const <BuildMode>[BuildMode.profile, BuildMode.release])
        if (findLocalEngine(engineVersion, buildMode) case final Directory directory)
          ValidationMessage('Engine $engineVersion (${buildMode.cliName}): ${directory.path}')
        else
          ValidationMessage.hint(
            'No ${buildMode.cliName} engine for $engineVersion; build it with '
            '`tools/flutter-fork build-engine ${buildMode.cliName}` in the flust repository.',
          ),
    ];
  }
}
