import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/database/database.dart' as db;
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/custom_profile_import.dart';
import 'package:fl_clash/models/custom_profile_issues.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:riverpod/riverpod.dart';
import 'package:yaml/yaml.dart';

import '../helpers/app_paths.dart';
import '../helpers/core_mocks.dart';
import '../helpers/database.dart';
import '../helpers/test_profiles.dart';

CustomImportApp _app({
  CoreCapabilities capabilities = const CoreCapabilities.everything(),
  Map<String, String> profiles = const {},
  Map<ProviderSource, String> keyedProfiles = const {},
  Set<String> profileLabels = const {},
  Map<String, String> ruleProviders = const {},
  Set<String> ruleProviderLabels = const {},
  List<Map<String, dynamic>> proxies = const [],
  Set<String> groupNames = const {},
}) => (
  capabilities: capabilities,
  ruleBaseTargets: RuleTarget.baseTargetNames,
  providerNames: {...profiles.values, ...keyedProfiles.values},
  profileLabels: {
    ...profileLabels,
    ...profiles.values,
    ...keyedProfiles.values,
  },
  profileSources: {
    for (final MapEntry(:key, :value) in profiles.entries)
      (url: key, ageSecretKey: ''): value,
    ...keyedProfiles,
  },
  ruleProviderLabels: {...ruleProviderLabels, ...ruleProviders.values},
  ruleProviderSources: {
    for (final MapEntry(:key, :value) in ruleProviders.entries)
      (url: key, ageSecretKey: ''): value,
  },
  proxies: proxies,
  groupNames: groupNames,
);

CustomProfileImport _read(String config, [CustomImportApp? app]) =>
    readCustomProfileImport((bytes: utf8.encode(config), app: app ?? _app()));

Matcher _issue(CustomImportIssue issue, {String? item}) =>
    isA<CustomImportException>()
        .having((error) => error.issue, 'issue', issue)
        .having((error) => error.item, 'item', item ?? anything);

void main() {
  group('proxy providers', () {
    test('uses a provider the app already has under its label', () {
      final config = _read('''
proxy-providers:
  sub:
    type: http
    url: https://example.com/sub
proxy-groups:
  - {name: Proxy, type: select, use: [sub]}
''', _app(profiles: {'https://example.com/sub': 'My sub'}));

      expect(config.proxyProviders, isEmpty);
      expect(config.proxyGroups.single.use, ['My sub']);
    });

    test('only a use that would bind a filtered provider is refused', () {
      const source = '''
proxy-providers:
  local: {type: inline, filter: dropped, payload: [{name: X, type: zerotier}]}
  sub: {type: http, url: https://example.com, filter: retained}
proxy-groups:
  - name: Pick
    type: select
    proxies: [DIRECT, REJECT]
    use: [sub, external]
    use-position: {local: 1, sub: 0, external: 1}
''';
      final app = _app(profiles: {'https://example.com': 'local'});
      final group = _read(source, app);
      expect(group.skipped, 1);
      expect(group.proxyGroups.single.use, ['local', 'external']);
      expect(group.proxyGroups.single.usePosition, {'local': 0, 'external': 1});
      expect(group.overrides.proxyProviders, {
        'local': const ProxyProviderOptions(filter: 'retained'),
      });
      final direct = source.replaceFirst('use: [sub,', 'use: [local,');
      expect(
        () => _read(direct, app),
        throwsA(_issue(.provider, item: 'local')),
      );
      final missing = _read(direct, _app(profileLabels: {'local'}));
      expect(missing.skipped, 1);
      expect(missing.proxyGroups.single.use, ['local', 'external']);
      expect(missing.proxyGroups.single.usePosition, {
        'local': 1,
        'external': 1,
      });
      expect(missing.overrides.proxyProviders, isEmpty);
    });

    test('a filtered source cannot take a newly assigned provider label', () {
      expect(
        () => _read('''
proxy-providers:
  local: {type: file}
  local(1): {type: inline, payload: [{name: X, type: zerotier}]}
proxy-groups: [{name: Pick, type: select, use: [local(1)]}]
''', _app(profileLabels: {'local'})),
        throwsA(_issue(.provider, item: 'local(1)')),
      );
    });

    test('places a renamed provider where use-position puts it', () {
      final config = _read('''
proxy-providers:
  sub:
    type: http
    url: https://example.com/sub
proxy-groups:
  - name: Proxy
    type: select
    proxies: [DIRECT, REJECT]
    use: [sub, other]
    use-position: {sub: 1, other: 2}
''', _app(profiles: {'https://example.com/sub': 'My sub'}));

      final group = config.proxyGroups.single;
      expect(group.use, ['My sub', 'other']);
      expect(group.usePosition, {'My sub': 1});
    });

    test('moves a new provider off a label the app uses', () {
      final config = _read('''
proxy-providers:
  sub:
    type: http
    url: https://example.com/new
    health-check: {enable: true, url: https://cp.example.com, interval: 300}
    override: {additional-prefix: '[sub] '}
proxy-groups:
  - {name: Proxy, type: select, use: [sub, other]}
''', _app(profileLabels: {'sub'}));

      expect(config.proxyProviders, [
        (
          label: 'sub(1)',
          url: 'https://example.com/new',
          ageSecretKey: '',
          content: '',
        ),
      ]);
      expect(config.proxyGroups.single.use, ['sub(1)', 'other']);
      expect(config.overrides.proxyProviders, {
        'sub(1)': const ProxyProviderOptions(
          healthCheck: ProviderHealthCheck(
            url: 'https://cp.example.com',
            interval: 300,
          ),
          proxyOverride: ProviderOverride(additionalPrefix: '[sub] '),
        ),
      });
    });

    test('adds file providers empty and inline ones with their proxies', () {
      final config = _read('''
proxy-providers:
  local: {type: file, path: ./local.yaml}
  inline:
    type: inline
    payload:
      - {name: A, type: ss, server: a.example.com}
''');

      expect(config.proxyProviders.first, (
        label: 'local',
        url: '',
        ageSecretKey: '',
        content: '',
      ));
      final inline = config.proxyProviders.last;
      expect(inline.label, 'inline');
      expect(inline.url, isEmpty);
      expect(loadYaml(inline.content), {
        'proxies': [
          {'name': 'A', 'type': 'ss', 'server': 'a.example.com'},
        ],
      });
    });

    test('matches a provider without a key by its url alone', () {
      final config = _read(
        '''
proxy-providers:
  sub: {type: http, url: https://example.com/sub}
proxy-groups:
  - {name: Proxy, type: select, use: [sub]}
''',
        _app(
          keyedProfiles: {
            (url: 'https://example.com/sub', ageSecretKey: 'AGE-SECRET-KEY-1A'):
                'Keyed',
          },
        ),
      );

      expect(config.proxyProviders, isEmpty);
      expect(config.proxyGroups.single.use, ['Keyed']);
    });

    test('matches a provider with a key by its url and key', () {
      final config = _read(
        '''
proxy-providers:
  same:
    type: http
    url: https://example.com/sub
    age-secret-key: AGE-SECRET-KEY-1A
  other:
    type: http
    url: https://example.com/sub
    age-secret-key: AGE-SECRET-KEY-1B
proxy-groups:
  - {name: Proxy, type: select, use: [same, other]}
''',
        _app(
          profiles: {'https://example.com/sub': 'Plain'},
          keyedProfiles: {
            (url: 'https://example.com/sub', ageSecretKey: 'AGE-SECRET-KEY-1A'):
                'Keyed',
          },
        ),
      );

      expect(config.proxyProviders, [
        (
          label: 'other',
          url: 'https://example.com/sub',
          ageSecretKey: 'AGE-SECRET-KEY-1B',
          content: '',
        ),
      ]);
      expect(config.proxyGroups.single.use, ['Keyed', 'other']);
    });

    test('adds one provider for two names sharing a url', () {
      final config = _read('''
proxy-providers:
  a: {type: http, url: https://example.com/sub}
  b: {type: http, url: https://example.com/sub}
proxy-groups:
  - {name: Proxy, type: select, use: [a, b]}
''');

      expect(config.proxyProviders.single.label, 'a');
      expect(config.proxyGroups.single.use, ['a']);
    });

    test('applies merge keys', () {
      final config = _read('''
p: &p
  type: http
  interval: 3600
proxy-providers:
  sub:
    <<: *p
    url: https://example.com/sub
''');

      expect(config.proxyProviders.single.url, 'https://example.com/sub');
    });
  });

  group('rule providers', () {
    test('renames every reference to a moved rule set', () {
      final config = _read(
        '''
rule-providers:
  ads: {type: http, url: https://example.com/ads.yaml, behavior: domain}
  cn: {type: http, url: https://example.com/cn.yaml, behavior: domain}
rules:
  - RULE-SET,ads,REJECT
  - AND,((RULE-SET,ads),(NETWORK,UDP)),REJECT
  - RULE-SET,cn,DIRECT
  - MATCH,DIRECT
dns:
  nameserver-policy:
    rule-set:ads,cn: https://dns.example.com/dns-query
  fake-ip-filter: ['rule-set:ads', '+.lan']
sniffer:
  skip-domain: ['rule-set:cn']
''',
        _app(
          ruleProviders: {'https://example.com/cn.yaml': 'China'},
          ruleProviderLabels: {'ads'},
        ),
      );

      expect(config.ruleProviders, [
        (
          label: 'ads(1)',
          url: 'https://example.com/ads.yaml',
          ageSecretKey: '',
          content: '',
        ),
      ]);
      expect(
        [for (final rule in config.rules) rule.rawValue],
        [
          'RULE-SET,ads(1),REJECT',
          'AND,((RULE-SET,ads(1)),(NETWORK,UDP)),REJECT',
          'RULE-SET,China,DIRECT',
          'MATCH,DIRECT',
        ],
      );
      expect(config.overrides, const ProfileOverrides());
      expect(config.skipped, 2);
      expect(config.rules[1].ruleSets, ['ads(1)']);
    });

    test('adds an inline set with its payload', () {
      final config = _read('''
rule-providers:
  local: {type: file, path: ./local.yaml, behavior: classical}
  inline: {type: inline, behavior: domain, payload: [+.example.com]}
''');

      expect(config.ruleProviders.first.content, isEmpty);
      expect(loadYaml(config.ruleProviders.last.content), {
        'payload': ['+.example.com'],
      });
    });
  });

  group('proxies and groups', () {
    test('keeps a proxy the app holds as it is under the app name', () {
      final config = _read(
        '''
proxies:
  - {name: Hong Kong, type: ss, server: hk.example.com, port: 443}
proxy-groups:
  - {name: Proxy, type: select, proxies: [Hong Kong, DIRECT]}
rules:
  - MATCH,Proxy
''',
        _app(
          proxies: [
            {
              'name': 'HK',
              'type': 'ss',
              'server': 'hk.example.com',
              'port': 443,
            },
          ],
        ),
      );

      expect(config.proxies, isEmpty);
      expect(config.proxyGroups.single.proxies, ['HK', 'DIRECT']);
    });

    test('reads the port a share link writes as text as a number', () {
      final config = _read(
        '''
proxies:
  - {name: Hong Kong, type: ss, server: hk.example.com, port: 443}
''',
        _app(
          proxies: [
            {
              'name': 'HK',
              'type': 'ss',
              'server': 'hk.example.com',
              'port': '443',
            },
          ],
        ),
      );

      expect(config.proxies, isEmpty);
    });

    test('takes a proxy keeping an app proxy name, server and credentials '
        'as that proxy, whatever else a share link changed', () {
      final config = _read(
        '''
proxies:
  - name: HK
    type: trojan
    server: hk.example.com
    port: 443
    password: secret
    sni: hk.example.com
  - {name: SG, type: trojan, server: sg.example.com, port: 443, password: new}
proxy-groups:
  - {name: Proxy, type: select, proxies: [HK, SG]}
''',
        _app(
          proxies: [
            {
              'name': 'HK',
              'type': 'trojan',
              'server': 'hk.example.com',
              'port': '443',
              'password': 'secret',
              'udp': true,
              'skip-cert-verify': false,
            },
            {
              'name': 'SG',
              'type': 'trojan',
              'server': 'sg.example.com',
              'port': '443',
              'password': 'old',
            },
          ],
        ),
      );

      expect([for (final proxy in config.proxies) proxy['name']], ['SG-01']);
      expect(config.proxyGroups.single.proxies, ['HK', 'SG-01']);
    });

    test('counts removed dialers even on reused proxies', () {
      final config = _read(
        '''
proxies:
  - {name: Hong Kong, type: ss, server: hk.example.com, dialer-proxy: Relay}
  - {name: Relay, type: ss, server: relay.example.com, dialer-proxy: Chain}
proxy-groups:
  - {name: Chain, type: select, proxies: [DIRECT]}
''',
        _app(
          proxies: [
            {
              'name': 'HK',
              'type': 'ss',
              'server': 'hk.example.com',
              'dialer-proxy': 'Old',
            },
          ],
        ),
      );

      expect(config.proxies, [
        {'name': 'Relay', 'type': 'ss', 'server': 'relay.example.com'},
      ]);
      expect(config.skipped, 2);
    });

    test('moves a proxy and a group off the names of app proxies', () {
      final config = _read(
        '''
proxies:
  - {name: HK, type: ss, server: new.example.com, port: 443}
  - {name: SG, type: ss, server: sg.example.com, dialer-proxy: Auto}
proxy-groups:
  - {name: Auto, type: url-test, proxies: [HK]}
  - {name: Proxy, type: select, proxies: [Auto, SG]}
rules:
  - DOMAIN,example.com,Auto
ntp: {enable: true, dialer-proxy: Auto}
''',
        _app(
          proxies: [
            {'name': 'HK', 'type': 'ss', 'server': 'old.example.com'},
            {'name': 'Auto', 'type': 'ss', 'server': 'auto.example.com'},
          ],
        ),
      );

      expect(
        [for (final proxy in config.proxies) proxy['name']],
        ['HK-01', 'SG'],
      );
      expect(config.proxies.last, isNot(contains('dialer-proxy')));
      expect(config.skipped, 2);
      expect(
        [for (final group in config.proxyGroups) group.name],
        ['Auto-01', 'Proxy'],
      );
      expect(
        [for (final group in config.proxyGroups) group.proxies],
        [
          ['HK-01'],
          ['Auto-01', 'SG'],
        ],
      );
      expect(config.rules.single.ruleTarget, 'Auto-01');
      expect(config.overrides, const ProfileOverrides());
    });

    test('moves a proxy, not a group, off another profile\'s groups', () {
      final config = _read('''
proxies:
  - {name: Auto, type: ss, server: new.example.com}
proxy-groups:
  - {name: Proxy, type: select, proxies: [Auto]}
rules:
  - MATCH,Proxy
''', _app(groupNames: {'Auto', 'Proxy'}));

      expect([for (final proxy in config.proxies) proxy['name']], ['Auto-01']);
      expect(config.proxyGroups.single.name, 'Proxy');
      expect(config.proxyGroups.single.proxies, ['Auto-01']);
    });

    test('moves a name the file repeats off its first holder', () {
      final config = _read('''
proxies:
  - {name: A, type: ss, server: a.example.com, dialer-proxy: G}
  - {name: A, type: ss, server: b.example.com}
proxy-groups:
  - {name: G, type: select, proxies: [A]}
  - {name: G, type: select, proxies: [DIRECT]}
rules:
  - MATCH,G
''');

      expect(
        [for (final proxy in config.proxies) proxy['name']],
        ['A', 'A-01'],
      );
      expect(
        [for (final group in config.proxyGroups) group.name],
        ['G', 'G-01'],
      );
      expect(config.proxyGroups.first.proxies, ['A']);
      expect(config.skipped, 1);
      expect(config.rules.single.ruleTarget, 'G');
    });

    test('takes a proxy the file repeats whole as its first holder', () {
      final config = _read('''
proxies:
  - {name: A, type: ss, server: a.example.com, dialer-proxy: G}
  - {name: A, type: ss, server: a.example.com, dialer-proxy: H}
proxy-groups:
  - {name: G, type: select, proxies: [A]}
  - {name: H, type: select, proxies: [A]}
''');

      expect([for (final proxy in config.proxies) proxy['name']], ['A']);
      expect(config.skipped, 2);
    });

    test('moves a proxy, not the file\'s group of its name, off another '
        'profile\'s groups', () {
      final config = _read('''
proxies:
  - {name: Auto, type: ss, server: a.example.com}
proxy-groups:
  - {name: Auto, type: select, proxies: [DIRECT]}
''', _app(groupNames: {'Auto'}));

      expect([for (final proxy in config.proxies) proxy['name']], ['Auto-01']);
      expect(config.proxyGroups.single.name, 'Auto');
    });

    test('empty credentials only reuse the same definition', () {
      const node = 'name: X, type: http, server: a.test, username: ""';
      final app = _app(proxies: [Map.of(loadYaml('{$node}') as Map).cast()]);
      expect(_read('proxies: [{$node}]', app).proxies, isEmpty);
      expect(_read('proxies: [{$node, tls: true}]', app).proxies, hasLength(1));
    });

    test('tells accounts of a type without credentials by its key', () {
      List<Object?> namesOf(String proxy, String held) => [
        for (final item in _read(
          'proxies:\n  - $proxy\n',
          _app(proxies: [Map.of(loadYaml(held) as Map).cast()]),
        ).proxies)
          item['name'],
      ];
      const held = '{name: S, type: snell, server: s.example.com, psk: old}';

      expect(
        namesOf(
          '{name: S, type: snell, server: s.example.com, psk: old, udp: true}',
          held,
        ),
        isEmpty,
      );
      expect(
        namesOf(
          '{name: S, type: snell, server: s.example.com, psk: new}',
          held,
        ),
        ['S-01'],
      );
    });

    test('reads names trimmed, with references following', () {
      final config = _read(
        '''
proxies:
  - {name: "HK ", type: ss, server: new.example.com}
proxy-groups:
  - {name: " G", type: select, proxies: ["HK "]}
rules:
  - MATCH,G
''',
        _app(
          proxies: [
            {'name': 'HK', 'type': 'ss', 'server': 'old.example.com'},
          ],
        ),
      );

      expect([for (final proxy in config.proxies) proxy['name']], ['HK-01']);
      expect(config.proxyGroups.single.name, 'G');
      expect(config.proxyGroups.single.proxies, ['HK-01']);
    });

    test('names a proxy without one after its server', () {
      final config = _read('''
proxies:
  - {type: ss, server: a.example.com}
  - {type: ss, server: b.example.com}
''');

      expect(
        [for (final proxy in config.proxies) proxy['name']],
        ['a.example.com', 'b.example.com'],
      );
    });

    test('moves a proxy off a name the Core keeps, but not a group', () {
      final config = _read('''
proxies:
  - {name: GLOBAL, type: ss, server: a.example.com}
proxy-groups:
  - {name: GLOBAL, type: select, proxies: [DIRECT]}
''');

      expect(
        [for (final proxy in config.proxies) proxy['name']],
        ['GLOBAL-01'],
      );
      expect(config.proxyGroups.single.name, 'GLOBAL');
    });

    test('keeps the keys that take in every proxy or provider', () {
      final config = _read('''
proxy-groups:
  - {name: Plain, type: select, proxies: [DIRECT], include-all: false}
  - {name: All, type: select, proxies: [DIRECT], include-all: true}
  - {name: Providers, type: select, include-all-providers: true}
''');

      final [plain, all, providers] = config.proxyGroups;
      expect(plain.definition, {
        'name': 'Plain',
        'type': 'select',
        'proxies': ['DIRECT'],
      });
      expect(all.definition, {
        'name': 'All',
        'type': 'select',
        'proxies': ['DIRECT'],
        'include-all-proxies': true,
        'include-all-providers': true,
      });
      expect(providers.definition, {
        'name': 'Providers',
        'type': 'select',
        'include-all-providers': true,
      });
    });

    test('drops the SUB-RULE lines, since there are no sub-rules', () {
      final config = _read('''
rules:
  - SUB-RULE,(NETWORK,tcp),streaming
  - MATCH,DIRECT
sub-rules:
  streaming:
    - DOMAIN,video.example,DIRECT
''');

      expect(
        [for (final rule in config.rules) rule.rawValue],
        ['MATCH,DIRECT'],
      );
      expect(config.skipped, 2);
    });

    test('leaves ids for the caller to assign', () {
      final config = _read('''
proxy-groups:
  - {name: Proxy, type: select, proxies: [DIRECT]}
rules:
  - MATCH,Proxy
''');

      expect(config.proxyGroups.single.id, 0);
      expect(config.rules.single.id, 0);
    });
  });

  test('counts whole unsupported sections without decoding their contents', () {
    final result = _read('''
rules: ["MATCH,DIRECT"]
dns: {nameserver-policy: [], fallback-filter: false, fake-ip-filter: [a]}
ntp: {enable: true, dialer-proxy: Old}
sniffer: {sniff: []}
tun: []
mixed-port: 7000
''');
    expect(result.skipped, 5);
    expect(result.overrides, const ProfileOverrides());
    expect(result.rules.single.rawValue, 'MATCH,DIRECT');
  });

  test('filters inline and local nodes with the same editor capabilities', () {
    final app = _app(
      capabilities: CoreCapabilities.fromJson({
        'proxy-types': [
          'vmess',
          'ss',
          'masque',
          'mieru',
          'zerotier',
          'rematch',
        ],
        'transports': ['ws'],
        'ss-plugins': ['obfs'],
      }),
    );
    final config = _read('''
proxies: &nodes
  - {name: valid, type: vmess, network: ws, dialer-proxy: Auto, extra: {x: 42}}
  - {name: text, type: ss, plugin: obfs, plugin-opts: {host: a.test}}
  - {name: m, type: masque, network: h2}
  - {name: bad, type: unknown, dialer-proxy: ignored}
  - {name: unsupported, type: http}
  - {name: bad-plugin, type: ss, plugin: restls}
  - {name: bad-network, type: vmess, network: grpc}
  - {name: bad-transport, type: mieru, transport: tls}
  - {name: z, type: zerotier, network: xyz}
  - {name: sub, type: rematch, target-sub-rule: a}
proxy-providers:
  local: {type: inline, payload: *nodes}
''', app);
    expect(config.skipped, 16);
    expect(config.proxies, [
      {
        'name': 'valid',
        'type': 'vmess',
        'network': 'ws',
        'extra': {'x': 42},
      },
      {
        'name': 'text',
        'type': 'ss',
        'plugin': 'obfs',
        'plugin-opts': {'host': 'a.test'},
      },
      {'name': 'm', 'type': 'masque', 'network': 'h2'},
    ]);
    expect(loadYaml(config.proxyProviders.single.content), {
      'proxies': config.proxies,
    });
  });

  test('uses GUI choices even when capabilities are unrestricted', () {
    final result = _read('''
proxies:
  - {name: A, type: ss, plugin: unknown}
  - {name: B, type: trojan, network: xhttp}
  - {name: C, type: masque, network: ws}
  - {name: D, type: http, dialer-proxy: null}
  - {name: E, type: hysteria, protocol: tls}
proxy-groups: [{name: Pick, type: select, proxies: [A,B,C,D,external]}]
rules: ["MATCH,A"]
''');
    expect(result.skipped, 5);
    expect(result.proxies.single, {'name': 'D', 'type': 'http'});
    expect(result.proxyGroups.single.proxies, ['A', 'B', 'C', 'D', 'external']);
    expect(result.rules.single.realTarget, 'A');
  });

  test(
    'reuses identical nodes and does not confuse a projected name with a skipped reference',
    () {
      final result = _read(
        '''
proxies:
  - {name: HK, type: unsupported}
  - {name: A, type: http, server: p, dialer-proxy: DIRECT}
  - {name: B, type: http, server: p, dialer-proxy: REJECT}
proxy-groups: [{name: Pick, type: select, proxies: [A,B], default-selected: A, empty-fallback: B}]
rules: ["MATCH,B"]
''',
        _app(
          proxies: [
            {'name': 'HK', 'type': 'http', 'server': 'p'},
          ],
        ),
      );
      expect(result.skipped, 3);
      expect(result.proxies, isEmpty);
      final group = result.proxyGroups.single;
      expect(group.proxies, ['HK']);
      expect(group.defaultSelected, 'HK');
      expect(group.emptyFallback, 'HK');
      expect(result.rules.single.realTarget, 'HK');
    },
  );

  test('a generated group name avoids trimmed skipped rule targets', () {
    final result = _read(
      '''
proxies: [{name: " HK-01 ", type: zerotier}]
proxy-groups:
  - {name: HK, type: select, proxies: [DIRECT]}
  - {name: Pick, type: select, proxies: [HK, HK-01]}
rules: ["DOMAIN-REGEX,a,b,HK-01", "MATCH,HK"]
''',
      _app(
        proxies: [
          {'name': 'HK', 'type': 'http', 'server': 'old.example.com'},
        ],
      ),
    );
    expect(result.skipped, 1);
    expect(result.proxyGroups.first.name, 'HK-02');
    expect(result.proxyGroups.last.proxies, ['HK-02', 'HK-01']);
    expect(result.rules.map((rule) => rule.realTarget), ['HK-01', 'HK-02']);
  });

  test('keeps only editable group and provider settings', () {
    final result = _read('''
proxy-providers:
  local: {type: file, filter: A, path: secret, interval: 60, override: {udp: false, extra: true}}
  unused: {type: file, filter: B}
proxy-groups:
  - {name: Pick, type: select, use: [local], order: a, profileId: 5, memberLayout: [x], exclude-type: ss, strategy: invalid, policy-priority: skip, tolerance: bad}
  - {name: Balance, type: load-balance, strategy: round-robin, hash-key: bad, proxies: [Pick], default-selected: Pick}
''');
    expect(result.skipped, 0);
    final group = result.proxyGroups.first;
    expect([
      group.profileId,
      group.order,
      group.memberLayout,
      group.tolerance,
      group.policyPriority,
      group.strategy,
    ], everyElement(isNull));
    expect(group.excludeType, 'ss');
    expect(result.proxyGroups.last.defaultSelected, isNull);
    expect(result.proxyGroups.last.hashKey, isNull);
    expect(result.overrides.proxyProviders.keys, ['local']);
    expect(result.overrides.proxyProviders['local']!.definition, {
      'filter': 'A',
      'override': {'udp': false},
    });
  });

  test('empty rule targets never acquire an unnamed proxy', () {
    final config = _read('''
proxies: [{type: http, server: p}]
proxy-groups: [{name: Pick, type: select, proxies: [""], default-selected: "", empty-fallback: ""}]
rules: ["MATCH,", "DOMAIN,a, "]
''');
    expect(config.rules.map((rule) => rule.realTarget), everyElement(isNull));
    expect(config.proxyGroups.single.proxies, ['p']);
    expect(config.proxyGroups.single.defaultSelected, '');
    expect(config.proxyGroups.single.emptyFallback, '');
  });

  test('refuses to reinterpret a payload or parameter as a missing target', () {
    for (final input in [
      'DOMAIN-REGEX,a,b,',
      'IP-CIDR,1.2.3.4/32,,no-resolve',
    ]) {
      expect(Rule.parse(input, resolve: (_) => 'anonymous').realTarget, isNull);
      expect(
        () => _read('rules: ["$input"]'),
        throwsA(_issue(.ruleType, item: input)),
      );
    }
  });

  test('rejects ambiguous rule set labels at their source', () {
    const header = 'rule-providers: {r: {type: http, url: https://r}}\n';
    final app = _app(ruleProviders: {'https://r': 'a,b'});
    for (final rule in ['RULE-SET,r,DIRECT', 'NOT,((RULE-SET,r)),DIRECT']) {
      expect(
        () => _read('${header}rules: ["$rule"]', app),
        throwsA(_issue(.ruleType)),
      );
    }
  });

  test('assigned rule target must survive field trimming', () {
    expect(
      () => _read(
        '''
proxies: [{name: B, type: http, server: p}]
proxy-groups: [{name: Pick, type: select, proxies: [B]}]
rules: ["MATCH,B"]
''',
        _app(
          proxies: [
            {'name': ' X ', 'type': 'http', 'server': 'p'},
          ],
        ),
      ),
      throwsA(_issue(.ruleType)),
    );
  });

  test('matches the original rule target before trimming it', () {
    final config = _read(
      '''
proxies: [{name: " HK ", type: http, server: new}]
proxy-groups: [{name: Pick, type: select, proxies: [" HK "]}]
rules: ["MATCH, HK "]
''',
      _app(
        proxies: [
          {'name': 'HK', 'type': 'http', 'server': 'old'},
        ],
      ),
    );
    expect(config.rules.single.realTarget, 'HK-01');
  });

  group('refuses', () {
    test('a file that is not a config', () {
      expect(() => _read('- a\n- b\n'), throwsA(_issue(.unreadable)));
      expect(() => _read('{}'), throwsA(_issue(.unreadable)));
      expect(() => _read('proxies: [\n'), throwsA(_issue(.unreadable)));
    });

    test('a rule of a type the app does not know', () {
      expect(
        () => _read('rules:\n  - UNKNOWN,a,DIRECT\n'),
        throwsA(_issue(.ruleType, item: 'UNKNOWN,a,DIRECT')),
      );
    });

    for (final source in [
      'proxy-groups: [null, {name: bad, type: odd}]',
      'proxy-groups: [null, {name: bad, type: relay}]',
      'proxy-providers: {first: null, bad: {health-check: []}}',
      'proxy-providers: {first: null, bad: {override: []}}',
      'proxy-providers: {first: null, bad: {health-check: {enable: true, interval: []}}}',
      'proxy-providers: {first: null, bad: {override: {udp: []}}}',
    ]) {
      test('original position for $source', () {
        expect(() => _read(source), throwsA(_issue(.entry, item: '#2 bad')));
      });
    }

    test('rejects an unavailable fallback at its original position', () {
      expect(
        () => _read('''
proxies: [{name: A, type: ss}]
proxy-groups: [null, {name: Pick, type: select, proxies: [DIRECT], empty-fallback: A}]
'''),
        throwsA(_issue(.proxy, item: '#2 Pick → A')),
      );
    });

    test('rejects a local rule target outside all groups', () {
      expect(
        () => _read('''
proxies: [{name: A, type: http}]
rules: ["SUB-RULE,(NETWORK,tcp),sub", "MATCH,A"]
'''),
        throwsA(_issue(.ruleType, item: '#2 MATCH,A')),
      );
    });

    test('a group the app cannot hold, naming it', () {
      expect(
        () => _read('proxy-groups:\n  - {name: Odd, type: odd}\n'),
        throwsA(_issue(.entry, item: '#1 Odd')),
      );
    });
  });

  group('importing into a custom profile', () {
    const profileId = 1;
    const custom = Profile(
      id: profileId,
      label: 'Custom',
      overrides: ProfileOverrides(dnsOverrideKeys: {DnsOverrideKey.enable}),
      type: ProfileType.custom,
      autoUpdateDuration: Duration.zero,
    );
    const hongKong = CustomProxy(
      id: 5,
      definition: {'name': 'HK', 'type': 'ss', 'server': 'hk.example.com'},
    );

    late Directory home;
    late db.Database testDatabase;
    late ProviderContainer container;
    late List<String> inspectedUrls;
    late CoreMocks core;

    setUp(() async {
      loadAppLocalizations(const Locale('en'));
      home = Directory.systemTemp.createTempSync('flclash-custom-import-');
      addTearDown(() => home.deleteSync(recursive: true));
      await useAppPaths(home);
      testDatabase = useTestDatabase();
      await testDatabase.profiles.put(custom.toCompanion());
      await testDatabase.customProxies.put(hongKong.toCompanion('a0'));
      await testDatabase.proxyGroups.put(
        const ProxyGroup(
          id: 7,
          name: 'Old',
          type: GroupType.Selector,
          proxies: ['HK'],
          order: 'a0',
        ).toCompanion(profileId),
      );
      await testDatabase.rulesDao.putRule(
        const Rule(id: 8, ruleAction: RuleAction.MATCH, ruleTarget: 'Old'),
        profileId: profileId,
      );
      await testDatabase.proxyDialers.put(
        const ProxyDialer(
          profileId: profileId,
          proxyId: 5,
          target: 'Old',
        ).toCompanion(),
      );
      inspectedUrls = [];
      final mocks = core = coreMocks();
      when(
        () => mocks.api.checkFile(),
      ).thenAnswer((_) async => const ProfilePreview());
      when(
        () => mocks.api.inspectRuleSet(any(), url: any(named: 'url')),
      ).thenAnswer((invocation) async {
        inspectedUrls.add(invocation.namedArguments[#url] as String? ?? '');
        return const RuleSetInfoDto(behavior: 'classical', format: 'text');
      });
      container = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([custom])),
          coreHandlerProvider.overrideWithValue(mocks.controller),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container
        ..listen(customProxiesProvider, (_, _) {})
        ..listen(clashProvidersProvider, (_, _) {})
        ..listen(proxyGroupsProvider(profileId), (_, _) {})
        ..listen(profileRulesProvider(profileId), (_, _) {})
        ..listen(proxyDialersProvider(profileId), (_, _) {});
      await pumpEventQueue();
    });

    test(
      'provider positions use final members in preview and storage',
      () async {
        for (final (members, position, use, expected) in [
          ('DIRECT,DIRECT', 1, true, null),
          ('HK,B', 1, true, null),
          ('HK,B', -1, true, 0),
          ('', -1, true, null),
          ('DIRECT,HK', 1, true, 1),
          ('DIRECT,HK', 1, false, null),
        ]) {
          final action = container.read(profilesActionProvider.notifier);
          final config = await action.readCustomImport(
            profileId,
            utf8.encode('''
proxies: [{name: B, type: ss, server: hk.example.com}]
proxy-providers:
  Custom: {type: inline, payload: []}
proxy-groups:
  - name: Pick
    type: select
    proxies: [$members]
    use: ${use ? '[Custom]' : '[]'}
    use-position: {Custom: $position}
'''),
          );
          final group = config.proxyGroups.single;
          if (use) expect(group.use!.single, isNot('Custom'));
          final positions = expected == null
              ? null
              : {group.use!.single: expected};
          expect(group.usePosition, positions);
          expect(group.definition['use-position'], positions);
          await action.importCustomProfile(profileId, config);
          await pumpEventQueue();
          final saved =
              (await testDatabase.proxyGroupsDao.query(profileId).get()).single;
          expect(saved.usePosition, positions);
          expect(saved.definition['use-position'], positions);
        }
      },
    );

    test(
      'refuses empty and unsupported templates without replacing the profile',
      () async {
        final action = container.read(profilesActionProvider.notifier);
        container
            .read(coreCapabilitiesStateProvider.notifier)
            .value = CoreCapabilities.fromJson({
          'proxy-types': ['ss'],
        });
        for (final source in [
          'rules: []',
          'dns: {nameserver: [private]}',
          'proxies: [{name: private, type: http}]',
          'proxy-providers: {sub: {type: inline, payload: [{type: http}]}}',
          'rules: ["SUB-RULE,(NETWORK,tcp),private"]',
        ]) {
          await expectLater(
            action.readCustomImport(profileId, utf8.encode(source)),
            throwsA(
              isA<MessageException>().having(
                (e) => e.message,
                'message',
                source == 'rules: []'
                    ? currentAppLocalizations.importConfigInvalid
                    : currentAppLocalizations.customImportSkipped(1),
              ),
            ),
          );
        }
        expect(
          (await testDatabase.proxyGroupsDao.query(profileId).get())
              .single
              .name,
          'Old',
        );
        expect(
          (await testDatabase.proxyDialersDao.query(profileId).get())
              .single
              .target,
          'Old',
        );
        expect(
          container.read(profileProvider(profileId))?.overrides,
          custom.overrides,
        );
      },
    );

    test('a filtered inline source cannot borrow an existing file', () async {
      final local = Profile.normal(label: 'local');
      final file = await (await local.file).create(recursive: true);
      await file.writeAsString(
        'proxies: [{name: Old-US, type: http, server: old.example.com, port: 8080}]',
      );
      container.read(profilesProvider.notifier).put(local);
      final action = container.read(profilesActionProvider.notifier);
      const source = '''
proxy-providers:
  local:
    type: inline
    payload:
      - {name: New-HK, type: zerotier, network: abc}
proxy-groups:
  - name: Pick
    type: select
    use: [local]
rules:
  - MATCH,Pick
''';
      await expectLater(
        action.readCustomImport(profileId, utf8.encode(source)),
        throwsA(
          isA<MessageException>().having(
            (e) => e.message,
            'message',
            currentAppLocalizations.invalidProxyProvider('local'),
          ),
        ),
      );
      expect(
        (await testDatabase.proxyGroupsDao.query(profileId).get()).single.name,
        'Old',
      );
      expect(
        (await testDatabase.rulesDao.queryProfileRules(profileId).get())
            .single
            .realTarget,
        'Old',
      );
      expect(
        (await testDatabase.proxyDialersDao.query(profileId).get())
            .single
            .target,
        'Old',
      );
      expect(
        container.read(profileProvider(profileId))?.overrides,
        custom.overrides,
      );
    });

    test('a generated proxy name leaves skipped targets missing', () async {
      const old = CustomProxy(
        id: 5,
        definition: {
          'name': 'HK',
          'type': 'http',
          'server': 'old.example.com',
          'port': 8080,
        },
      );
      await testDatabase.customProxiesDao.order(proxy: old, order: 'a0');
      await pumpEventQueue();
      final action = container.read(profilesActionProvider.notifier);
      final config = await action.readCustomImport(
        profileId,
        utf8.encode('''
proxies:
  - name: HK
    type: http
    server: new.example.com
    port: 8080
  - name: HK-01
    type: zerotier
    network: abc

proxy-groups:
  - name: Pick
    type: select
    proxies: [HK, HK-01]
    default-selected: HK-01
    empty-fallback: HK-01

rules:
  - MATCH,HK-01
'''),
      );
      expect(config.skipped, 1);
      await action.importCustomProfile(profileId, config);
      await pumpEventQueue();
      final saved =
          (await testDatabase.proxyGroupsDao.query(profileId).get()).single;
      final rules = await testDatabase.rulesDao
          .queryProfileRules(profileId)
          .get();
      final nodes = await testDatabase.customProxiesDao.query().get();
      expect(
        {for (final node in nodes) node.name: node.server},
        {'HK': 'old.example.com', 'HK-02': 'new.example.com'},
      );
      for (final group in [config.proxyGroups.single, saved]) {
        expect(group.proxies, ['HK-02', 'HK-01']);
        expect(group.defaultSelected, 'HK-01');
        expect(group.emptyFallback, 'HK-01');
      }
      expect(rules.single.rawValue, 'MATCH,HK-01');
      final data = container.read(customProfileDataProvider(profileId))!;
      expect(
        proxyGroupIssues(saved, data),
        contains(const CustomIssue.missingProxies(['HK-01'])),
      );
      expect(data.isRuleTarget('HK-01'), isFalse);
      expect(data.isRuleTarget('HK-02'), isTrue);
    });

    test(
      'skipped references never bind to a same-named existing proxy',
      () async {
        final action = container.read(profilesActionProvider.notifier);
        for (final link in [
          'proxy-groups: [{name: G, type: select, proxies: [HK]}]',
          'proxy-groups: [{name: G, type: select, default-selected: HK}]',
          'proxy-groups: [{name: G, type: select, empty-fallback: HK}]',
          'rules: ["MATCH, HK"]',
          'rules: ["DOMAIN-REGEX,a,b,HK"]',
        ]) {
          await expectLater(
            action.readCustomImport(
              profileId,
              utf8.encode('proxies: [{name: " HK ", type: unknown}]\n$link'),
            ),
            throwsA(
              isA<MessageException>().having(
                (e) => e.message,
                'message',
                currentAppLocalizations.invalidProxy('HK'),
              ),
            ),
          );
        }
        expect(
          (await testDatabase.proxyGroupsDao.query(profileId).get())
              .single
              .name,
          'Old',
        );
        expect(
          (await testDatabase.rulesDao.queryProfileRules(profileId).get())
              .single
              .realTarget,
          'Old',
        );
        expect(
          (await testDatabase.proxyDialersDao.query(profileId).get())
              .single
              .target,
          'Old',
        );
        expect(
          container.read(profileProvider(profileId))?.overrides,
          custom.overrides,
        );
      },
    );

    for (final (type, key) in [('tuic', 'token'), ('ssh', 'private-key')]) {
      test('persists both $type definitions when only $key differs', () async {
        final action = container.read(profilesActionProvider.notifier);
        final username = type == 'ssh' ? 'username: alice, ' : '';
        for (final value in ['first', 'second']) {
          final config = await action.readCustomImport(
            profileId,
            utf8.encode('''
proxies:
  - {name: Node, type: $type, server: a.test, port: 443, $username$key: $value}
proxy-groups:
  - {name: Pick, type: select, proxies: [Node]}
'''),
          );
          await action.importCustomProfile(profileId, config);
          await pumpEventQueue();
        }
        final proxies = await testDatabase.customProxiesDao.query().get();
        expect(
          {
            for (final proxy in proxies)
              if (proxy.type == type) proxy.name: proxy.definition[key],
          },
          {'Node': 'first', 'Node-01': 'second'},
        );
        final groups = await testDatabase.proxyGroupsDao.query(profileId).get();
        expect(groups.single.proxies, ['Node-01']);
      });
    }

    test(
      'Tailscale upstream stays local when replacing a custom profile',
      () async {
        final action = container.read(profilesActionProvider.notifier);
        container
            .read(profilesProvider.notifier)
            .put(
              custom.copyWith(
                overrides: const ProfileOverrides(tailscaleDialerProxy: 'Old'),
              ),
            );
        final config = await action.readCustomImport(
          profileId,
          utf8.encode('''
proxy-groups:
  - {name: New, type: select, proxies: [DIRECT]}
mesh:
  tailscale: {enable: true, dialer-proxy: New}
'''),
        );
        await action.importCustomProfile(profileId, config);
        expect(
          container
              .read(profileProvider(profileId))!
              .overrides
              .tailscaleDialerProxy,
          'Old',
        );
        await pumpEventQueue();
      },
    );

    for (final change in ['deleted', 'moved', 'saved']) {
      test('${change == 'saved' ? 'F2217' : 'F2195'} a provider $change while '
          'queued is not written back', () async {
        globalState.packageInfo = PackageInfo(
          appName: 'FlClash',
          packageName: 'com.follow.clash',
          version: '1.0.0',
          buildNumber: '1',
        );
        final overrides = HttpOverrides.current;
        HttpOverrides.global = null;
        addTearDown(() => HttpOverrides.global = overrides);
        final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
        final release = Completer<void>();
        final requests = <String>[];
        addTearDown(() async {
          if (!release.isCompleted) release.complete();
          await server.close(force: true);
        });
        server.listen((request) async {
          requests.add(request.uri.path);
          await release.future;
          request.response.write('proxies: []');
          await request.response.close();
        });
        String url(int index) => 'http://127.0.0.1:${server.port}/$index';
        final action = container.read(profilesActionProvider.notifier);
        final config = await action.readCustomImport(
          profileId,
          utf8.encode('''
proxy-providers:
${[for (var i = 1; i <= 5; i++) '  p$i: {type: http, url: ${url(i)}}'].join('\n')}
proxy-groups:
  - {name: Proxy, type: select, use: [p1, p2, p3, p4, p5]}
'''),
        );
        final importing = action.importCustomProfile(profileId, config);
        while (requests.length < 4) {
          await pumpEventQueue();
        }
        Profile? last() => container
            .read(profilesProvider)
            .where((profile) => profile.label == 'p5')
            .firstOrNull;
        final queued = last()!;
        final file = await queued.file;
        final expected = switch (change) {
          'deleted' => null,
          'moved' => queued.copyWith(url: url(6)),
          _ => queued.copyWith(autoUpdate: false),
        };
        if (change == 'deleted') {
          await action.deleteProfile(queued.id);
        } else if (change == 'moved') {
          container.read(profilesProvider.notifier).put(expected!);
        } else {
          await action.saveContent(expected!, utf8.encode('mine'));
        }
        release.complete();
        await importing;

        expect(requests, isNot(contains('/5')));
        expect(last()?.copyWith(lastUpdateDate: null), expected);
        expect(
          await file.exists() ? await file.readAsString() : null,
          change == 'saved' ? 'mine' : null,
        );
      });
    }

    group('F2218 failures of a mixed import', () {
      late HttpServer server;
      late List<String> logs;
      late Completer<void> release;

      setUp(() async {
        TestWidgetsFlutterBinding.ensureInitialized();
        globalState.packageInfo = PackageInfo(
          appName: 'FlClash',
          packageName: 'com.follow.clash',
          version: '1.0.0',
          buildNumber: '1',
        );
        final overrides = HttpOverrides.current;
        HttpOverrides.global = null;
        addTearDown(() => HttpOverrides.global = overrides);
        server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
        release = Completer<void>();
        addTearDown(() => server.close(force: true));
        server.listen((request) async {
          await release.future;
          request.response.statusCode = 404;
          await request.response.close();
        });
        when(() => core.api.checkFile()).thenAnswer((call) async {
          if (File(
            (call.positionalArguments.single as Recipe).source,
          ).readAsStringSync().contains('BAD')) {
            throw const CoreMethodException(
              code: 'rejected',
              message: 'refused',
            );
          }
          return const ProfilePreview();
        });
        when(() => core.api.convertSubscription(any())).thenThrow(Exception());
        logs = [];
        final previous = debugPrint;
        addTearDown(() => debugPrint = previous);
        debugPrint = (message, {wrapWidth}) => logs.add(message ?? '');
      });

      String own(String name) =>
          '  own: {type: inline, payload: [{name: $name, type: ss, '
          'server: x.test, port: 1, cipher: none, password: p}]}';
      String remote() =>
          '  far: {type: http, url: http://127.0.0.1:${server.port}/far}';

      Future<void> import(List<String> providers) async {
        final action = container.read(profilesActionProvider.notifier);
        final config = await action.readCustomImport(
          profileId,
          utf8.encode('''
proxy-providers:
${providers.join('\n')}
proxy-groups:
  - {name: Proxy, type: select, use: [own, far]}
'''),
        );
        final importing = action.importCustomProfile(profileId, config);
        await pumpEventQueue();
        release.complete();
        await importing;
        await pumpEventQueue();
      }

      Iterable<String> where(String mark) =>
          logs.where((line) => line.contains(mark));

      test('names the one that failed by its place in the config', () async {
        await import([own('X'), remote()]);
        expect(where('banner: ').single, contains('#2: '));
        expect(where(' ===> '), hasLength(1));
      });

      for (final order in ['inline first', 'remote first']) {
        test('reports both once, $order, each under its own place', () async {
          final providers = [own('BAD'), remote()];
          await import(
            order == 'inline first' ? providers : providers.reversed.toList(),
          );
          expect(
            where('banner: ').single,
            contains(currentAppLocalizations.failedCount(2)),
          );
          final inlinePlace = order == 'inline first' ? 1 : 2;
          expect(where('#$inlinePlace ===> ').single, contains('refused'));
          expect(
            where('#${3 - inlinePlace} ===> ').single,
            isNot(contains('refused')),
          );
        });
      }

      test('F2221 an inline provider that failed is absent, still named, and '
          'bound again once imported whole', () async {
        Iterable<Profile> rows() => container
            .read(profilesProvider)
            .where((profile) => profile.label == 'own');
        Future<List<String>?> used() async =>
            (await testDatabase.proxyGroupsDao.query(profileId).get())
                .single
                .use;

        await import([own('BAD')]);
        expect(rows(), isEmpty);
        expect(await used(), ['own', 'far']);

        release = Completer<void>();
        await import([own('X')]);
        expect(await (await rows().single.file).exists(), isTrue);
        expect(await used(), ['own', 'far']);
      });

      test('F2221 a profile made by hand under the failed name is the one '
          'the group names, and a later import takes another name', () async {
        await import([own('BAD')]);
        final action = container.read(profilesActionProvider.notifier);
        final byHand = await Profile.normal(
          label: 'own',
        ).saveFile(utf8.encode('proxies: []'), validate: (_, _) async => null);
        action.putProfile(byHand);
        Future<List<String>> used() async =>
            (await testDatabase.proxyGroupsDao.query(profileId).get())
                .single
                .use!;
        List<String> labels() => [
          for (final profile in container.read(profilesProvider))
            if (profile.label.startsWith('own')) profile.label,
        ];
        expect(labels(), ['own']);
        expect((await used()).first, 'own');

        release = Completer<void>();
        await import([own('X')]);
        expect(labels(), hasLength(2));
        expect(container.read(profileProvider(byHand.id)), byHand);
        expect(
          await byHand.file.then((file) => file.readAsString()),
          'proxies: []',
        );
        expect((await used()).first, labels().last);
        expect((await used()).first, isNot('own'));
      });
    });

    for (final kind in ['proxy', 'rule']) {
      for (final change in ['deleted', 'edited']) {
        test('F2208 an inline $kind provider $change while others download is '
            'not created again', () async {
          globalState.packageInfo = PackageInfo(
            appName: 'FlClash',
            packageName: 'com.follow.clash',
            version: '1.0.0',
            buildNumber: '1',
          );
          final overrides = HttpOverrides.current;
          HttpOverrides.global = null;
          addTearDown(() => HttpOverrides.global = overrides);
          final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
          final release = Completer<void>();
          var requests = 0;
          addTearDown(() async {
            if (!release.isCompleted) release.complete();
            await server.close(force: true);
          });
          server.listen((request) async {
            requests++;
            await release.future;
            request.response.write('proxies: []');
            await request.response.close();
          });
          final action = container.read(profilesActionProvider.notifier);
          final config = await action.readCustomImport(
            profileId,
            utf8.encode('''
proxy-providers:
${[for (var i = 1; i <= 4; i++) '  p$i: {type: http, url: http://127.0.0.1:${server.port}/$i}'].join('\n')}
  own: {type: inline, payload: [{name: X, type: ss, server: x.test, port: 1, cipher: none, password: p}]}
rule-providers:
  set: {type: inline, behavior: domain, payload: [first.test]}
proxy-groups:
  - {name: Proxy, type: select, use: [p1, p2, p3, p4, own]}
rules:
  - RULE-SET,set,Proxy
  - MATCH,Proxy
'''),
          );
          final importing = action.importCustomProfile(profileId, config);
          bool created() =>
              container
                  .read(profilesProvider)
                  .any((profile) => profile.label == 'own') &&
              container
                  .read(clashProvidersProvider)
                  .requireValue
                  .any((provider) => provider.label == 'set');
          while (requests < 4 || !created()) {
            await pumpEventQueue();
          }
          const mine = 'mine.test';
          Future<File> file;
          Object? Function() row;
          if (kind == 'proxy') {
            Profile? own() => container
                .read(profilesProvider)
                .where((profile) => profile.label == 'own')
                .firstOrNull;
            final created = own()!;
            file = created.file;
            row = own;
            change == 'deleted'
                ? await action.deleteProfile(created.id)
                : container
                      .read(profilesProvider.notifier)
                      .put(
                        await created.saveFile(
                          utf8.encode(mine),
                          validate: (_, _) async => null,
                        ),
                      );
          } else {
            final providers = container.read(
              clashProvidersActionProvider.notifier,
            );
            ClashProvider? set() => container
                .read(clashProvidersProvider)
                .requireValue
                .where((provider) => provider.label == 'set')
                .firstOrNull;
            final created = set()!;
            file = created.path.then(File.new);
            row = set;
            change == 'deleted'
                ? container
                      .read(clashProvidersProvider.notifier)
                      .del(created.id)
                : await providers.putProvider(
                    created,
                    previous: created,
                    content: utf8.encode(mine),
                  );
          }
          release.complete();
          await importing;

          expect(row(), change == 'deleted' ? isNull : isNotNull);
          final saved = await file;
          if (change == 'edited') {
            expect(await saved.readAsString(), mine);
          } else if (kind == 'proxy') {
            expect(await saved.exists(), isFalse);
          }
        });
      }
    }

    test('replaces the profile and adds what it brings to the app', () async {
      final action = container.read(profilesActionProvider.notifier);
      final config = await action.readCustomImport(
        profileId,
        utf8.encode('''
proxy-providers:
  local: {type: file, path: ./local.yaml}
rule-providers:
  ads: {type: http, url: https://example.com/ads.txt}
proxies:
  - {name: SG, type: ss, server: sg.example.com, dialer-proxy: HK}
proxy-groups:
  - {name: Proxy, type: select, proxies: [SG, HK], use: [local]}
rules:
  - RULE-SET,ads,REJECT
  - MATCH,Proxy
dns:
  enable: true
'''),
      );

      await action.importCustomProfile(profileId, config);
      await pumpEventQueue();

      final local = container
          .read(profilesProvider)
          .singleWhere((profile) => profile.label == 'local');
      expect(local.type, ProfileType.file);
      expect(local.lastUpdateDate, isNotNull);
      expect(await (await local.file).readAsString(), isEmpty);
      expect(
        [
          for (final provider
              in await testDatabase.clashProvidersDao.query().get())
            (provider.label, provider.url),
        ],
        [('ads', 'https://example.com/ads.txt')],
      );
      expect(inspectedUrls, ['https://example.com/ads.txt']);
      final proxies = await testDatabase.customProxiesDao.query().get();
      expect([for (final proxy in proxies) proxy.name], ['HK', 'SG']);
      final groups = await testDatabase.proxyGroupsDao.query(profileId).get();
      expect([for (final group in groups) group.name], ['Proxy']);
      expect(groups.single.proxies, ['SG', 'HK']);
      expect(groups.single.use, ['local']);
      expect(
        [
          for (final rule
              in await testDatabase.rulesDao.queryProfileRules(profileId).get())
            rule.rawValue,
        ],
        ['RULE-SET,ads,REJECT', 'MATCH,Proxy'],
      );
      expect(
        await testDatabase.proxyDialersDao.query(profileId).get(),
        isEmpty,
      );
      expect(proxies.last.definition, isNot(contains('dialer-proxy')));
      expect(config.skipped, 2);
      expect(
        container.read(profileProvider(profileId))?.overrides,
        const ProfileOverrides(),
      );
    });

    test('keeps the policy-priority of a smart group it saves', () async {
      final action = container.read(profilesActionProvider.notifier);
      final config = await action.readCustomImport(
        profileId,
        utf8.encode('''
proxy-groups:
  - {name: Smart, type: smart, proxies: [HK], policy-priority: 'HK:1.5;US:0.8'}
rules:
  - MATCH,Smart
'''),
      );

      await action.importCustomProfile(profileId, config);
      await pumpEventQueue();

      final groups = await testDatabase.proxyGroupsDao.query(profileId).get();
      expect(groups.single.definition, {
        'name': 'Smart',
        'type': 'smart',
        'proxies': ['HK'],
        'policy-priority': 'HK:1.5;US:0.8',
      });
    });

    test(
      'reuses an existing proxy but clears the old profile dialer',
      () async {
        await testDatabase.customProxies.put(
          hongKong
              .copyWith(
                definition: {...hongKong.definition, 'dialer-proxy': 'Old'},
              )
              .toCompanion('a0'),
        );
        await pumpEventQueue();
        final action = container.read(profilesActionProvider.notifier);
        final config = await action.readCustomImport(
          profileId,
          utf8.encode('''
proxies:
  - {name: Hong Kong, type: ss, server: hk.example.com, dialer-proxy: Relay}
proxy-groups:
  - {name: Relay, type: select, proxies: [DIRECT]}
  - {name: Proxy, type: select, proxies: [Hong Kong]}
'''),
        );

        await action.importCustomProfile(profileId, config);
        await pumpEventQueue();

        expect(
          [
            for (final proxy
                in await testDatabase.customProxiesDao.query().get())
              proxy.id,
          ],
          [hongKong.id],
        );
        expect(
          await testDatabase.proxyDialersDao.query(profileId).get(),
          isEmpty,
        );
      },
    );

    test('reports what it cannot read in the app language', () async {
      final action = container.read(profilesActionProvider.notifier);

      await expectLater(
        action.readCustomImport(
          profileId,
          utf8.encode('rules:\n  - UNKNOWN,a,DIRECT\n'),
        ),
        throwsA(
          isA<MessageException>().having(
            (error) => error.message,
            'message',
            currentAppLocalizations.failedItem(
              'UNKNOWN,a,DIRECT',
              currentAppLocalizations.ruleTextInvalid,
            ),
          ),
        ),
      );
      await expectLater(
        action.readCustomImport(profileId, utf8.encode('- invalid\n')),
        throwsA(
          isA<MessageException>().having(
            (error) => error.message,
            'message',
            currentAppLocalizations.importConfigInvalid,
          ),
        ),
      );
    });
  });
}
