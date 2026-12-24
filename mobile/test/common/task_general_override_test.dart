import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_compose.dart';

const _profile = <String, dynamic>{
  'unified-delay': false,
  'tcp-concurrent': false,
  'ipv6': true,
  'geodata-loader': 'standard',
};

Future<Map<String, Object?>> _configOf(PatchClashConfig patchConfig) async {
  final result = await composedByCore(
    _profile,
    recipePatchOf(
      PatchInputs(
        patchConfig: patchConfig,
        overrides: const ProfileOverrides(),
        appendSystemDns: false,
        addedRules: const [],
        defaultUA: 'FlClash-Test',
      ),
    ),
  );
  return result;
}

void main() {
  composedTest('leaves the profile alone without picked keys', () async {
    final config = await _configOf(const PatchClashConfig());

    for (final MapEntry(:key, :value) in _profile.entries) {
      expect(config[key], value, reason: key);
    }
  });

  composedTest('replaces only the picked keys', () async {
    final config = await _configOf(
      const PatchClashConfig(
        tcpConcurrent: true,
        generalOverrideKeys: {GeneralOverrideKey.tcpConcurrent},
      ),
    );

    expect(config['tcp-concurrent'], true);
    expect(config['unified-delay'], false);
    expect(config['ipv6'], true);
  });

  composedTest('keeps the test URL out of the profile', () async {
    final config = await _configOf(
      const PatchClashConfig(
        testUrl: 'https://probe.test/204',
        generalOverrideKeys: {GeneralOverrideKey.testUrl},
      ),
    );

    expect(config.containsKey('test-url'), isFalse);
  });
}
