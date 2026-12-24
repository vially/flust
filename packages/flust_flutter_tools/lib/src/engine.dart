import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:flutter_tools_core/flutter_tools_core.dart';
import 'package:flutter_tools_extension/flutter_tools_extension.dart';

/// The engine library, and the files that go with it.
const String kEngineLibrary = 'libflutter_engine.so';

/// Kernel of the Dart VM service, which debug engines load from the assets.
const String kVmServiceKernel = 'vmservice_snapshot.dill';

/// AOT snapshot of the Dart VM service, which profile engines load from `lib/`.
const String kVmServiceLibrary = 'libvmservice_snapshot.so';

/// The debug engine: a directory with [kEngineLibrary] and [kVmServiceKernel].
///
/// Only debug is an artifact. The host resolves every artifact a build target
/// declares whatever the build mode, and fails the build if one can't be
/// provided (https://forge.lab.vially.dev/vially/flust/issues/31), so
/// declaring the profile and release engines, which often don't exist, would
/// break debug builds. See [findLocalEngine] for those.
const ExtensionArtifact kDebugEngineArtifact = ExtensionArtifact('flust_engine_debug');

/// `FLUTTER_ENGINE_LIB_PATH`: a directory with an engine library to use
/// instead, in every build mode. `flust-engine-sys` reads it too.
Directory? get engineOverride => switch (Platform.environment['FLUTTER_ENGINE_LIB_PATH']) {
  final String path when path.isNotEmpty => Directory(path).absolute,
  _ => null,
};

/// The engine version of the SDK at [flutterRoot], or null if it isn't known.
String? readEngineVersion(String flutterRoot) {
  final stamp = File('$flutterRoot/bin/cache/engine.stamp');
  return stamp.existsSync() ? stamp.readAsStringSync().trim() : null;
}

/// Where Flust keeps engine files: the cache of the `flust-build` crate.
Directory get _cacheDirectory {
  final Map<String, String> environment = Platform.environment;
  final String? xdgCache = environment['XDG_CACHE_HOME'];
  final String cache = xdgCache != null && xdgCache.startsWith('/')
      ? xdgCache
      : '${environment['HOME']}/.cache';
  return Directory('$cache/flutter-engine-lib');
}

/// The engine built locally for [engineVersion] and [buildMode]
/// (`tools/flutter-fork build-engine`), if there is one.
Directory? findLocalEngine(String engineVersion, BuildMode buildMode) {
  final directory = Directory(
    '${_cacheDirectory.path}/by-engine-version/$engineVersion/${buildMode.cliName}',
  );
  return File('${directory.path}/$kEngineLibrary').existsSync() ? directory : null;
}

/// [ArtifactService] providing the debug engine library that Flutter's CI
/// publishes for every engine version.
final class FlustArtifactService extends ArtifactService {
  @override
  Future<List<ArtifactDependency>> listRequiredArtifacts({
    required String engineVersion,
    required HostPlatform hostPlatform,
    Set<String>? targetPlatforms,
  }) async {
    final String platform = hostPlatform.cliName;
    if (engineOverride case final Directory directory) {
      return <ArtifactDependency>[
        ArtifactDependency.local(
          name: kDebugEngineArtifact.name,
          localUri: directory.uri,
          stampUri: directory.uri.resolve(kEngineLibrary),
          hostPlatform: hostPlatform,
          targetPlatform: platform,
        ),
      ];
    }
    final Uri url = _embedderArchiveUrl(engineVersion, platform);
    return <ArtifactDependency>[
      ArtifactDependency.remote(
        name: kDebugEngineArtifact.name,
        url: url,
        sha256: await _archiveSha256(url, engineVersion, platform),
        hostPlatform: hostPlatform,
        targetPlatform: platform,
      ),
    ];
  }
}

Uri _embedderArchiveUrl(String engineVersion, String platform) {
  final String base =
      Platform.environment['FLUTTER_STORAGE_BASE_URL'] ?? 'https://storage.googleapis.com';
  return Uri.parse(
    '$base/flutter_infra_release/flutter/$engineVersion/$platform/$platform-embedder.zip',
  );
}

/// The SHA-256 of the archive at [url], which the host requires.
///
/// Flutter's storage only publishes an MD5, so the first time an engine
/// version is used, the archive (about 20 MB) is downloaded here to check it
/// against that and compute its SHA-256, which is then remembered. This gives
/// the same guarantee as the `flutter` tool's own engine downloads: it catches
/// corrupted downloads, not a compromised server.
Future<String> _archiveSha256(Uri url, String engineVersion, String platform) async {
  final digestFile = File('${_cacheDirectory.path}/embedder-sha256/$engineVersion-$platform');
  if (digestFile.existsSync()) {
    final String digest = digestFile.readAsStringSync().trim();
    if (RegExp(r'^[0-9a-f]{64}$').hasMatch(digest)) {
      return digest;
    }
  }

  final client = HttpClient();
  try {
    final HttpClientResponse response = await (await client.getUrl(url)).close();
    if (response.statusCode != HttpStatus.ok) {
      throw ToolExtensionException(
        'No debug engine library for engine $engineVersion on $platform '
        '(HTTP ${response.statusCode} for $url). Set FLUTTER_ENGINE_LIB_PATH to a directory '
        'with a $kEngineLibrary built for this engine version.',
      );
    }
    final bytes = BytesBuilder(copy: false);
    await response.forEach(bytes.add);
    final List<int> archive = bytes.takeBytes();

    final String? expectedMd5 = _publishedMd5(response.headers);
    if (expectedMd5 != null && base64.encode(md5.convert(archive).bytes) != expectedMd5) {
      throw ToolExtensionException('The download of $url is corrupted (MD5 mismatch). Try again.');
    }
    final digest = '${sha256.convert(archive)}';
    digestFile.parent.createSync(recursive: true);
    // Renamed into place, so that a concurrent reader never sees half of it.
    File('${digestFile.path}.$pid')
      ..writeAsStringSync(digest)
      ..renameSync(digestFile.path);
    return digest;
  } on IOException catch (error) {
    throw ToolExtensionException('Failed to download the engine library from $url: $error');
  } finally {
    client.close(force: true);
  }
}

/// The base64 MD5 in Google Cloud Storage's `x-goog-hash` headers
/// (`crc32c=…` and `md5=…`), if there is one; mirrors may not send it.
String? _publishedMd5(HttpHeaders headers) {
  const prefix = 'md5=';
  for (final String header in headers['x-goog-hash'] ?? const <String>[]) {
    for (final String hash in header.split(',')) {
      if (hash.trim().startsWith(prefix)) {
        return hash.trim().substring(prefix.length);
      }
    }
  }
  return null;
}
