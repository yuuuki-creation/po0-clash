import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_compose.dart';

const _profileDns = <String, dynamic>{
  'enable': true,
  'listen': '0.0.0.0:53',
  'nameserver': ['9.9.9.9'],
  'fallback-filter': {
    'geoip': false,
    'domain': ['keep.me'],
  },
};

const _dns = Dns(
  listen: ':1053',
  ipv6: true,
  nameserver: ['1.1.1.1'],
  fallbackFilter: FallbackFilter(geoip: true),
);

const _keys = {
  DnsOverrideKey.nameserver,
  DnsOverrideKey.fallbackFilterGeoip,
  DnsOverrideKey.ipv6,
};

Future<Map<String, Object?>> _dnsOf({
  required Map<String, dynamic> rawConfig,
  Dns dns = _dns,
  Set<DnsOverrideKey> keys = _keys,
}) async {
  final result = await composedByCore(
    rawConfig,
    recipePatchOf(
      PatchInputs(
        patchConfig: const PatchClashConfig(),
        overrides: ProfileOverrides(dns: dns, dnsOverrideKeys: keys),
        appendSystemDns: false,
        addedRules: const [],
        defaultUA: 'FlClash-Test',
      ),
    ),
  );
  final config = result;
  return config['dns'] as Map<String, Object?>;
}

Future<Map<String, Object?>> _unpatchedDns(Map<String, Object?> source) async =>
    (await unpatchedByCore(source))['dns'] as Map<String, Object?>;

void main() {
  group('DNS', () {
    composedTest(
      'appends after the Core defaults only for an omitted list',
      () async {
        const source = {
          'dns': {'enable': true},
        };
        final omitted = await composedWithPatch(source, appendSystemDns: true);
        expect(omitted['dns']['nameserver'], [
          ...defaultDns.nameserver,
          'system://',
        ]);

        for (final cleared in [null, <String>[]]) {
          final empty = await composedWithPatch({
            'dns': {'enable': true, 'nameserver': cleared},
          }, appendSystemDns: true);
          expect(empty['dns']['nameserver'], ['system://']);
        }
      },
    );

    composedTest(
      'the default has one system resolver with either setting',
      () async {
        for (final enabled in [false, true]) {
          final config = await composedWithPatch({}, appendSystemDns: enabled);
          expect(config['dns']['nameserver'], [
            '223.5.5.5',
            '119.29.29.29',
            '8.8.4.4',
            '1.0.0.1',
            'system://',
          ]);
        }
      },
    );

    composedTest(
      'the setting appends even to a profile with a system resolver',
      () async {
        final config = await composedWithPatch({
          'dns': {
            ..._profileDns,
            'nameserver': ['system://', '9.9.9.9'],
          },
        }, appendSystemDns: true);
        expect(config['dns']['nameserver'], [
          'system://',
          '9.9.9.9',
          'system://',
        ]);
      },
    );

    for (final enabled in [false, true]) {
      composedTest(
        'the setting appends after a nameserver override with profile DNS $enabled',
        () async {
          final config = await composedWithPatch(
            {
              'dns': {..._profileDns, 'enable': enabled},
            },
            appendSystemDns: true,
            overrides: const ProfileOverrides(
              dns: Dns(nameserver: ['1.1.1.1']),
              dnsOverrideKeys: {DnsOverrideKey.nameserver},
            ),
          );
          expect(config['dns']['nameserver'], ['1.1.1.1', 'system://']);
        },
      );
    }
  });

  composedTest(
    'overrides only the selected DNS keys of an enabled profile',
    () async {
      final dns = await _dnsOf(rawConfig: {'dns': _profileDns});
      final profile = await _unpatchedDns({'dns': _profileDns});

      expect(dns['nameserver'], ['1.1.1.1']);
      expect(dns['ipv6'], true);
      expect(dns['listen'], '0.0.0.0:53');
      expect(dns['fallback-filter'], {
        ...profile['fallback-filter'] as Map,
        'geoip': true,
        'domain': ['keep.me'],
      });
    },
  );

  composedTest('leaves an enabled profile alone without picked keys', () async {
    final dns = await _dnsOf(rawConfig: {'dns': _profileDns}, keys: {});

    expect(dns['nameserver'], ['9.9.9.9']);
    expect(dns, await _unpatchedDns({'dns': _profileDns}));
  });

  composedTest(
    'fills the default DNS plus overrides for a profile without DNS on',
    () async {
      final dns = await _dnsOf(rawConfig: {});
      final fallback = await _unpatchedDns({'dns': defaultDnsSection});

      expect(dns, {
        ...fallback,
        'nameserver': ['1.1.1.1'],
        'ipv6': true,
        'fallback-filter': {
          ...fallback['fallback-filter'] as Map,
          'geoip': true,
        },
      });
    },
  );

  composedTest(
    'an app entry emptied over a subscription clears its value',
    () async {
      const profile = {
        'dns': {
          ..._profileDns,
          'fallback': ['8.8.8.8'],
        },
      };
      final dns = await _dnsOf(
        rawConfig: profile,
        dns: const Dns(
          fallback: [],
          listen: '',
          fallbackFilter: FallbackFilter(domain: []),
        ),
        keys: {
          DnsOverrideKey.fallback,
          DnsOverrideKey.listen,
          DnsOverrideKey.fallbackFilterDomain,
        },
      );

      expect(dns['fallback'], isEmpty);
      expect(dns['listen'], '');
      expect(dns['fallback-filter'], {
        ...(await _unpatchedDns(profile))['fallback-filter'] as Map,
        'domain': [],
      });
    },
  );
  composedTest(
    'a picked policy map or list replaces the profile one whole',
    () async {
      final dns = await _dnsOf(
        rawConfig: {
          'dns': {
            'enable': true,
            'nameserver': ['9.9.9.9', '8.8.8.8'],
            'nameserver-policy': {'a.com': '9.9.9.9', 'b.com': '8.8.8.8'},
          },
        },
        dns: const Dns(
          nameserver: ['1.1.1.1'],
          nameserverPolicy: {'a.com': '1.1.1.1'},
        ),
        keys: {DnsOverrideKey.nameserver, DnsOverrideKey.nameserverPolicy},
      );

      expect(dns['nameserver'], ['1.1.1.1']);
      expect(dns['nameserver-policy'], {'a.com': '1.1.1.1'});
    },
  );

  group('an emptied nameserver list', () {
    const overrides = ProfileOverrides(
      dns: Dns(nameserver: [], ipv6: true),
      dnsOverrideKeys: {DnsOverrideKey.nameserver, DnsOverrideKey.ipv6},
    );

    test('is not sent, while the other picked keys are', () {
      final pointers = [
        for (final entry in recipePatchOf(
          const PatchInputs(
            patchConfig: PatchClashConfig(),
            overrides: overrides,
            appendSystemDns: false,
            defaultUA: 'FlClash-Test',
          ),
        ))
          pointerOf(entry.path),
      ];

      expect(pointers, isNot(contains('/dns/nameserver')));
      expect(pointers, contains('/dns/ipv6'));
    });

    composedTest('leaves the profile its own servers', () async {
      final dns = await _dnsOf(
        rawConfig: {'dns': _profileDns},
        dns: overrides.dns,
        keys: overrides.dnsOverrideKeys,
      );

      expect(dns['nameserver'], ['9.9.9.9']);
      expect(dns['ipv6'], true);
    });
  });
}
