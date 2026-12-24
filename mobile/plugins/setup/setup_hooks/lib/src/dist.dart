import 'dart:convert';
import 'dart:io';

import 'package:code_assets/code_assets.dart';
import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import 'error.dart';
import 'options.dart';
import 'target.dart';
import 'util.dart';

final _log = Logger('dist');

/// The deployment target of macos/Runner.xcodeproj, for everything the Core loads.
const macosDeploymentTarget = '12.0';

class Dist {
  const Dist(this.out, this.manifest);

  final String out;
  final DistManifest manifest;

  String get core => p.join(out, manifest.core.file);
  String get library => p.join(out, manifest.library);
}

String _cacheDir(String rootDir) =>
    p.join(rootDir, '.dart_tool', 'setup_build_cache');

String distOut(String rootDir, Target target) =>
    p.join(_cacheDir(rootDir), 'dist', target.key);

Future<Dist> runDist({
  required String rootDir,
  required BuildConfig config,
  required Target target,
}) async {
  final out = distOut(rootDir, target);
  final macos = target.os == OS.macOS;
  _log.info('Building the Core: $target');
  await runCommandStream(
    'cargo',
    distArguments(
      rootDir: rootDir,
      target: target,
      out: out,
      infoPlist: macos ? writeInfoPlist(rootDir, config.coreBundleId) : null,
    ),
    workingDirectory: p.join(rootDir, config.concordDir),
    environment: distEnvironment(
      config,
      sdkRoot: macos ? macosSdkRoot() : null,
    ),
  );
  return Dist(out, DistManifest.read(p.join(out, 'dist.json')));
}

List<String> distArguments({
  required String rootDir,
  required Target target,
  required String out,
  String? infoPlist,
}) => [
  'run',
  '--locked',
  '--target',
  'host-tuple',
  '-p',
  'xtask',
  '--',
  'dist',
  '--target',
  target.triple,
  '--out',
  out,
  '--remap',
  '$rootDir=.',
  if (infoPlist != null) ...['--macos-info-plist', infoPlist],
];

Map<String, String> distEnvironment(BuildConfig config, {String? sdkRoot}) => {
  'CONCORD_PRODUCT_NAME': config.productName,
  if (sdkRoot != null) ...{
    'SDKROOT': sdkRoot,
    'MACOSX_DEPLOYMENT_TARGET': macosDeploymentTarget,
  },
};

/// Rewritten only when the bundle id changes, as the Core relinks on its time.
String writeInfoPlist(String rootDir, String bundleId) {
  final file = File(p.join(_cacheDir(rootDir), 'core-info.plist'));
  final content = coreInfoPlist(bundleId);
  if (!file.existsSync() || file.readAsStringSync() != content) {
    ensureDir(file.parent.path);
    file.writeAsStringSync(content, flush: true);
  }
  return file.path;
}

class DistManifest {
  const DistManifest({
    required this.core,
    required this.library,
    required this.files,
    required this.directories,
  });

  final ({String file, String sha256}) core;
  final String library;
  final List<String> files;
  final List<String> directories;

  static DistManifest read(String path) {
    final Object? json;
    try {
      json = jsonDecode(File(path).readAsStringSync());
    } on FormatException catch (error) {
      throw BuildException('$path is not JSON: ${error.message}');
    }
    if (json case {
      'schema': 1,
      'core': {'file': final String coreFile, 'sha256': final String coreSha},
      'tsnet': {'file': final String library},
      'inputs': {
        'files': final List<Object?> files,
        'directories': final List<Object?> directories,
      },
    } when [...files, ...directories].every((name) => name is String)) {
      return DistManifest(
        core: (file: coreFile, sha256: coreSha),
        library: library,
        files: files.cast<String>(),
        directories: directories.cast<String>(),
      );
    }
    throw BuildException('$path is not a schema 1 dist manifest');
  }
}

/// A non-root Core sees other sockets on macOS 27 only under a dotted id.
String coreInfoPlist(String bundleId) {
  if (!RegExp(r'^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$').hasMatch(bundleId)) {
    throw BuildException(
      'core_bundle_id must be a reverse-DNS name with a dot: $bundleId',
    );
  }
  return '''
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleIdentifier</key>
\t<string>$bundleId</string>
</dict>
</plist>
''';
}
