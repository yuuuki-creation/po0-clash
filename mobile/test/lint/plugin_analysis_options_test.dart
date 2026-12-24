import 'dart:io';

import 'package:path/path.dart' as p;
import 'package:test/test.dart';
import 'package:yaml/yaml.dart';

const _rootLintOptions = 'lint_options.yaml';
const _standaloneSubmodules = {'plugins/prism_ui'};
const _skipDirs = {'build', '.dart_tool', 'example', 'target'};

List<String> _discoverPluginPackages() {
  final root = Directory('plugins');
  if (!root.existsSync()) {
    fail('plugins directory no longer exists.');
  }
  final packages = <String>[];
  final queue = <Directory>[root];
  while (queue.isNotEmpty) {
    final current = queue.removeLast();
    for (final entity in current.listSync(followLinks: false)) {
      if (entity is Directory) {
        if (_skipDirs.contains(p.basename(entity.path))) {
          continue;
        }
        queue.add(entity);
      } else if (entity is File && p.basename(entity.path) == 'pubspec.yaml') {
        final dir = p.posix.joinAll(p.split(p.relative(current.path)));
        packages.add(dir);
      }
    }
  }
  packages.sort();
  return packages;
}

List<String> _includesOf(File file) {
  final parsed = loadYaml(file.readAsStringSync());
  if (parsed is! YamlMap) {
    return const [];
  }
  final include = parsed['include'];
  if (include is String) {
    return [include];
  }
  if (include is YamlList) {
    return [
      for (final item in include)
        if (item is String) item,
    ];
  }
  return const [];
}

void main() {
  test('root analysis_options.yaml includes root lint_options.yaml', () {
    final file = File('analysis_options.yaml');
    expect(file.existsSync(), isTrue);
    expect(_includesOf(file), contains(_rootLintOptions));
  });

  test(
    'every plugin package analysis_options.yaml includes root lint_options.yaml',
    () {
      final rootLint = File(_rootLintOptions).readAsStringSync();
      final packages = _discoverPluginPackages();
      expect(
        packages,
        isNotEmpty,
        reason: 'no plugin packages found under plugins/',
      );

      final offenders = <String>[];
      for (final packageDir in packages) {
        final optionsFile = File(p.join(packageDir, 'analysis_options.yaml'));
        if (!optionsFile.existsSync()) {
          offenders.add('$packageDir/analysis_options.yaml is missing');
          continue;
        }
        final resolved = {
          for (final include in _includesOf(optionsFile))
            p.posix.normalize(p.posix.join(packageDir, include)),
        };
        if (_standaloneSubmodules.contains(packageDir)) {
          final localLintPath = p.posix.join(packageDir, _rootLintOptions);
          if (!resolved.contains(localLintPath)) {
            offenders.add(
              '$packageDir/analysis_options.yaml must include $_rootLintOptions',
            );
            continue;
          }
          final localLint = File(localLintPath);
          if (!localLint.existsSync() ||
              localLint.readAsStringSync() != rootLint) {
            offenders.add(
              '$localLintPath must stay identical to $_rootLintOptions',
            );
          }
        } else if (!resolved.contains(_rootLintOptions)) {
          offenders.add(
            '$packageDir/analysis_options.yaml must include root '
            '$_rootLintOptions (found: ${resolved.join(', ')})',
          );
        }
      }

      expect(offenders, isEmpty, reason: offenders.join('\n'));
    },
  );
}
