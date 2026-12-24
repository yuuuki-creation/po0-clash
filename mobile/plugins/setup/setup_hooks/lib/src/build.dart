import 'dart:io';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import 'artifact_set.dart';
import 'build_cache.dart';
import 'dist.dart';
import 'fingerprint.dart';
import 'options.dart';
import 'rust_builder.dart';
import 'target.dart';

final _log = Logger('setup_hooks');

class BuildRequest {
  const BuildRequest({
    required this.rootDir,
    required this.target,
    this.harnessDir,
  });

  final String rootDir;
  final Target target;

  final String? harnessDir;
}

class BuildReport {
  const BuildReport({
    required this.inputs,
    required this.inputDirectories,
    required this.outputDirectory,
    required this.current,
  });

  final List<String> inputs;

  /// Directories whose listing the build read, so a file added there reruns
  /// the hook.
  final List<String> inputDirectories;

  /// The published set; a directory dependency hashes child names, so a
  /// member removed from it reruns the hook.
  final String outputDirectory;

  /// The pointer installers read to choose the set.
  final String current;
}

Future<BuildReport> buildPlatform(BuildRequest request) async {
  final stopwatch = Stopwatch()..start();
  final target = request.target;
  final rootDir = request.rootDir;
  final config = BuildConfig.load(rootDir: rootDir);
  final cache = BuildCache(rootDir: rootDir);
  final harnessInputs = switch (request.harnessDir) {
    null => const <String>[],
    final dir => collectPackageInputs(dir),
  };

  return cache.locked(target.key, () async {
    final dist = await runDist(
      rootDir: rootDir,
      config: config,
      target: target,
    );
    final configFile = p.join(rootDir, 'build_config.yaml');
    final inputs = {
      ...dist.manifest.files,
      ...harnessInputs,
      if (File(configFile).existsSync()) configFile,
    };
    final ext = target.executableExtension;
    final files = {
      '$coreName$ext': dist.core,
      dist.manifest.library: dist.library,
    };

    final coreSha256 = target.hasHelper ? dist.manifest.core.sha256 : null;
    if (coreSha256 != null) {
      final helper = await RustBuilder(
        rootDir: rootDir,
        config: config,
        cache: cache,
        harnessInputs: harnessInputs,
      ).build(target, coreSha256, dist.manifest.library);
      files['$helperName$ext'] = helper.path;
      inputs.addAll(helper.inputs);
    }

    final set = await publishSet(
      p.join(rootDir, artifactsDir, target.key),
      files,
      coreSha256: coreSha256,
    );
    _log.info('Done in ${stopwatch.elapsed}: $set');
    return BuildReport(
      inputs: inputs.toList()..sort(),
      inputDirectories: dist.manifest.directories.toList()..sort(),
      outputDirectory: set,
      current: p.join(p.dirname(set), currentName),
    );
  });
}
