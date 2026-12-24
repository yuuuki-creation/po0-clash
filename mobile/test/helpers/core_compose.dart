import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/recipe.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:path/path.dart';
import 'package:yaml/yaml.dart';

final String? concordBinary = Platform.environment['CONCORD_BIN'];

const concordSkip = 'CONCORD_BIN names no concord binary';

void composedTest(String description, Future<void> Function() body) =>
    test(description, body, skip: concordBinary == null ? concordSkip : false);

/// Holds the values the Core fills in for keys a profile leaves out.
Future<Map<String, dynamic>> unpatchedByCore(Map<String, Object?> source) =>
    composedByCore(source, const []);

/// Leaves out the keys a host owns, as the profile a host's apply saves.
Future<Map<String, dynamic>> composedByCore(
  Map<String, Object?> source,
  List<PatchEntry> patch, {
  bool inbounds = true,
  bool system = true,
  bool hostEffects = true,
  bool android = false,
}) async {
  final dir = await Directory.systemTemp.createTemp('composed');
  try {
    await File(
      join(dir.path, 'source.yaml'),
    ).writeAsString(json.encode(source));
    final recipe = Recipe(
      source: 'source.yaml',
      inbounds: inbounds,
      system: system,
    ).withPatch(patch, hostEffects: hostEffects);
    final recipeFile = File(join(dir.path, 'recipe.yaml'))
      ..writeAsStringSync(json.encode({'compose': recipe.toJson()}));
    final result = await Process.run(concordBinary!, [
      '-t',
      '-c',
      recipeFile.path,
      '--document',
      if (android) '--android',
    ]);
    final report = json.decode(result.stdout as String) as Map;
    if (report['error'] case final Object error) {
      throw StateError('$error (${report['reason']} at ${report['path']})');
    }
    return json.decode(json.encode(loadYaml(report['document'] as String)))
        as Map<String, dynamic>;
  } finally {
    await dir.delete(recursive: true);
  }
}

Future<Map<String, dynamic>> composedWithPatch(
  Map<String, Object?> source, {
  PatchClashConfig patchConfig = const PatchClashConfig(),
  ProfileOverrides overrides = const ProfileOverrides(),
  bool appendSystemDns = false,
  String? os,
  List<Rule> addedRules = const [],
  List<String> authentication = const [],
  Map<String, String> exitTargets = const {},
  List<MitmModuleSource> mitmModules = const [],
  Tailscale tailscale = defaultTailscale,
}) => composedByCore(
  source,
  android: os == 'android',
  recipePatchOf(
    PatchInputs(
      patchConfig: patchConfig,
      overrides: overrides,
      appendSystemDns: appendSystemDns,
      os: os,
      addedRules: addedRules,
      defaultUA: 'FlClash-Test',
      authentication: authentication,
      exitTargets: exitTargets,
      mitmModules: mitmModules,
      tailscale: tailscale,
    ),
  ),
);

Matcher refusedWith(String message) => throwsA(
  isA<StateError>().having(
    (error) => error.message,
    'message',
    contains(message),
  ),
);
