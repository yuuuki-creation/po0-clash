import 'dart:io';

import 'package:code_assets/code_assets.dart';
import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import 'artifact_set.dart';
import 'build_cache.dart';
import 'fingerprint.dart';
import 'options.dart';
import 'path_remap.dart';
import 'target.dart';
import 'util.dart';

final _log = Logger('rust_builder');

class RustBuilder {
  RustBuilder({
    required this.rootDir,
    required this.config,
    required this.cache,
    this.harnessInputs = const [],
    this.cargo = runCommandStream,
    Map<String, String>? environment,
  }) : _environment = environment ?? Platform.environment;

  final String rootDir;
  final BuildConfig config;
  final BuildCache cache;
  final List<String> harnessInputs;
  final StreamedCommand cargo;
  final Map<String, String> _environment;

  String get _helperPath => p.join(rootDir, config.helperDir);
  String get _targetDir => cargoTargetDir(_helperPath, _environment);

  /// Where Cargo built the Helper pinned to [coreSha256] and told the name of the Core's
  /// [library], and what that build read.
  Future<({String path, List<String> inputs})> build(
    Target target,
    String coreSha256,
    String library,
  ) async {
    final triple = target.triple;
    final args = [
      'build',
      '--locked',
      '--target',
      triple,
      if (target.os == OS.windows) ...['--features', 'windows-service'],
      '--release',
    ];
    final env = {
      'CORE_SHA256': coreSha256,
      'CORE_NAME': '$coreName${target.executableExtension}',
      'CORE_LIBRARY': library,
      ...trimmedPathEnvironment(
        checkoutDir: rootDir,
        toolchainDir: _helperPath,
        targetTriple: triple,
      ),
    };

    final srcPath = p.join(
      _targetDir,
      triple,
      'release',
      'helper${target.executableExtension}',
    );
    final inputs = await cache.run(
      key: '${target.key}-helper-release',
      fingerprint: () => _calculateFingerprint(
        target: target,
        coreSha256: coreSha256,
        args: args,
        env: env,
      ),
      primaryOutput: srcPath,
      build: () async {
        _log.info('Building Rust helper: $target');

        await cargo(
          'cargo',
          args,
          workingDirectory: _helperPath,
          environment: env,
        );
        _log.info('Built: $srcPath');
      },
    );
    return (path: srcPath, inputs: inputs);
  }

  Future<Fingerprint> _calculateFingerprint({
    required Target target,
    required String coreSha256,
    required List<String> args,
    required Map<String, String> env,
  }) async {
    final builder = FingerprintBuilder(rootDir: rootDir)
      ..addValue('cache_schema', BuildCache.schemaVersion)
      ..addValue('kind', 'helper')
      ..addValue('target', target.triple)
      ..addValue('arguments', args)
      ..addValue('core_sha256', coreSha256)
      ..addValue('environment', {..._rustEnvironment(), ...env})
      ..addValue('config', config.toFingerprintMap());

    final cargoVersion = runCommand('cargo', [
      '--version',
    ], workingDirectory: _helperPath);
    builder.addValue('cargo_version', (cargoVersion.stdout as String).trim());
    final rustVersion = runCommand('rustc', [
      '-Vv',
    ], workingDirectory: _helperPath);
    builder.addValue('rustc_version', (rustVersion.stdout as String).trim());

    final inputs = collectFiles(
      _helperPath,
      excludedDirectories: const {'target', '.git', '.idea'},
    )..addAll(harnessInputs);
    builder.addFiles(inputs);
    return builder.finishWithInputs();
  }

  Map<String, String> _rustEnvironment() {
    const exactKeys = {
      'CARGO_BUILD_TARGET',
      'CARGO_ENCODED_RUSTFLAGS',
      'RUSTFLAGS',
      'RUSTUP_TOOLCHAIN',
      'RUSTC_WRAPPER',
      'RUSTC_WORKSPACE_WRAPPER',
    };
    final values = <String, String>{};
    final entries = Platform.environment.entries.toList()
      ..sort((a, b) => a.key.compareTo(b.key));
    for (final entry in entries) {
      if (exactKeys.contains(entry.key) ||
          entry.key.startsWith('CARGO_PROFILE_') ||
          entry.key.startsWith('CARGO_TARGET_')) {
        values[entry.key] = entry.value;
      }
    }
    return values;
  }
}
