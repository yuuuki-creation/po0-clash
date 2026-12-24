import 'dart:convert';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_compose.dart';

Map<String, dynamic> _profileSniffer() => jsonDecode('''
{
  "enable": false,
  "override-destination": false,
  "skip-domain": ["keep.me"],
  "sniff": {"tls": {"ports": [443]}, "HTTP": {"ports": [80]}}
}
''');

const _overrides = ProfileOverrides(
  sniffer: Sniffer(
    enable: true,
    forceDomain: ['+.example.com'],
    sniff: {
      'TLS': SnifferConfig(ports: ['443', '8443']),
    },
  ),
  snifferOverrideKeys: {
    SnifferOverrideKey.enable,
    SnifferOverrideKey.forceDomain,
    SnifferOverrideKey.sniffTls,
  },
);

Future<Map<String, Object?>?> _snifferOf({
  required Map<String, dynamic> rawConfig,
  ProfileOverrides overrides = _overrides,
}) async {
  final result = await composedByCore(
    rawConfig,
    recipePatchOf(
      PatchInputs(
        patchConfig: const PatchClashConfig(),
        overrides: overrides,
        appendSystemDns: false,
        addedRules: const [],
        defaultUA: 'FlClash-Test',
      ),
    ),
  );
  final config = result;
  return config['sniffer'] as Map<String, Object?>?;
}

void main() {
  composedTest(
    'overrides only the selected sniffer keys of a profile',
    () async {
      final sniffer = await _snifferOf(
        rawConfig: {'sniffer': _profileSniffer()},
      );

      expect(sniffer!['enable'], true);
      expect(sniffer['force-domain'], ['+.example.com']);
      expect(sniffer['override-destination'], false);
      expect(sniffer['skip-domain'], ['keep.me']);
    },
  );

  composedTest('leaves the profile alone without picked keys', () async {
    final sniffer = await _snifferOf(
      rawConfig: {'sniffer': _profileSniffer()},
      overrides: const ProfileOverrides(),
    );

    expect(sniffer!['enable'], false);
    expect(
      sniffer,
      (await unpatchedByCore({'sniffer': _profileSniffer()}))['sniffer'],
    );
  });

  composedTest(
    'a profile without a sniffer gets only the selected keys',
    () async {
      final sniffer = await _snifferOf(rawConfig: {});

      expect(sniffer, {
        ...(await unpatchedByCore({'sniffer': <String, Object?>{}}))['sniffer']
            as Map,
        'enable': true,
        'force-domain': ['+.example.com'],
        'sniff': {
          'TLS': {
            'ports': ['443', '8443'],
          },
        },
      });
    },
  );
}
