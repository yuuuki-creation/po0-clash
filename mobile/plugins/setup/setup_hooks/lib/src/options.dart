import 'dart:io';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;
import 'package:yaml/yaml.dart';

final _log = Logger('options');

class BuildConfig {
  const BuildConfig({
    required this.concordDir,
    required this.coreBundleId,
    required this.productName,
    required this.helperDir,
  });

  final String concordDir;
  final String coreBundleId;
  final String productName;
  final String helperDir;

  static const _defaults = BuildConfig(
    concordDir: 'concord',
    coreBundleId: 'io.github.yuuukicreation.po0clash.core',
    productName: 'po0-clash',
    helperDir: 'services/helper',
  );

  static BuildConfig load({required String rootDir}) {
    final file = File(p.join(rootDir, 'build_config.yaml'));
    if (!file.existsSync()) {
      _log.fine('No build_config.yaml found, using defaults');
      return _defaults;
    }
    final yaml = loadYaml(file.readAsStringSync()) as YamlMap?;
    if (yaml == null) return _defaults;
    return BuildConfig(
      concordDir: yaml['concord_dir'] as String? ?? _defaults.concordDir,
      coreBundleId: yaml['core_bundle_id'] as String? ?? _defaults.coreBundleId,
      productName: yaml['product_name'] as String? ?? _defaults.productName,
      helperDir: yaml['helper_dir'] as String? ?? _defaults.helperDir,
    );
  }

  Map<String, String> toFingerprintMap() => {
    'concord_dir': concordDir,
    'core_bundle_id': coreBundleId,
    'product_name': productName,
    'helper_dir': helperDir,
  };
}
