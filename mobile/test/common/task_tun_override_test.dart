import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_compose.dart';

const _overrides = ProfileOverrides(
  tun: ProfileTun(
    mtu: 1400,
    disableIcmpForwarding: true,
    excludeInterface: ['docker0'],
  ),
  tunOverrideKeys: {
    TunOverrideKey.mtu,
    TunOverrideKey.disableIcmpForwarding,
    TunOverrideKey.excludeInterface,
  },
);

Future<Map<String, Object?>> _tunOf({
  required Map<String, dynamic> rawConfig,
  ProfileOverrides overrides = _overrides,
  bool bypassPrivateRoute = false,
  String os = 'linux',
}) async {
  final result = await composedByCore(
    rawConfig,
    android: os == 'android',
    recipePatchOf(
      PatchInputs(
        patchConfig: const PatchClashConfig(),
        overrides: overrides,
        bypassPrivateRoute: bypassPrivateRoute,
        appendSystemDns: false,
        os: os,
        addedRules: const [],
        defaultUA: 'FlClash-Test',
      ),
    ),
  );
  final config = result;
  return config['tun'] as Map<String, Object?>;
}

void main() {
  composedTest('adds no DNS mode, which Concord does not read', () async {
    final macos = await _tunOf(rawConfig: {}, os: 'macos');
    final picked = await _tunOf(
      rawConfig: {
        'tun': {'dns-mode': 'disabled'},
      },
      os: 'macos',
    );

    expect(
      macos['dns-mode'],
      (await unpatchedByCore({'tun': <String, Object?>{}}))['tun']['dns-mode'],
    );
    expect(picked['dns-mode'], 'disabled');
  });

  composedTest(
    'writes the selected keys beside the network settings',
    () async {
      final tun = await _tunOf(rawConfig: {});

      expect(tun['disable-icmp-forwarding'], true);
      expect(tun['exclude-interface'], ['docker0']);
      expect(tun['mtu'], 1400);
    },
  );

  composedTest(
    'replaces the same keys of the profile and keeps the rest',
    () async {
      final tun = await _tunOf(
        rawConfig: {
          'tun': {
            'exclude-interface': ['eth1'],
            'include-uid': [1000],
          },
        },
      );

      expect(tun['exclude-interface'], ['docker0']);
      expect(tun['include-uid'], [1000]);
    },
  );

  composedTest('hijacks every port 53 query over the profile unless a key is '
      'picked', () async {
    const profileHijack = {
      'tun': {
        'dns-hijack': ['198.18.0.2:53'],
      },
    };
    final tun = await _tunOf(
      rawConfig: profileHijack,
      overrides: const ProfileOverrides(),
    );
    final picked = await _tunOf(
      rawConfig: profileHijack,
      overrides: const ProfileOverrides(
        tun: ProfileTun(dnsHijack: ['tcp://any:53']),
        tunOverrideKeys: {TunOverrideKey.dnsHijack},
      ),
    );

    expect(tun['dns-hijack'], defaultDnsHijack);
    expect(picked['dns-hijack'], ['tcp://any:53']);
  });

  composedTest(
    'excludes private ranges after the routes the profile excludes',
    () async {
      final tun = await _tunOf(
        rawConfig: {
          'tun': {
            'route-exclude-address': ['100.64.0.0/10'],
          },
        },
        overrides: const ProfileOverrides(),
        bypassPrivateRoute: true,
      );

      expect(tun['route-exclude-address'], [
        '100.64.0.0/10',
        ...privateRouteAddress,
      ]);
    },
  );

  composedTest('leaves the profile alone without picked keys', () async {
    final tun = await _tunOf(
      rawConfig: {
        'tun': {
          'mtu': 1500,
          'exclude-interface': ['eth1'],
        },
      },
      overrides: const ProfileOverrides(
        tun: ProfileTun(disableIcmpForwarding: true),
      ),
    );

    expect(tun['mtu'], 1500);
    expect(tun['exclude-interface'], ['eth1']);
    expect(tun.containsKey('disable-icmp-forwarding'), isFalse);
  });
}
