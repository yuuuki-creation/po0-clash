import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:freezed_annotation/freezed_annotation.dart'
    show EqualUnmodifiableListView;
import 'package:test/test.dart';

void main() {
  group('fastSortProxiesByDelay', () {
    test(
      'orders positive, untested, timed-out, failed, empty-name, and nested groups',
      () {
        const testUrl = 'https://default.test';
        const nestedUrl = 'https://nested.test';
        const nestedFast = Group(
          name: 'nested-fast',
          type: GroupType.URLTest,
          now: 'leaf-fast',
          testUrl: nestedUrl,
          all: [Proxy(name: 'leaf-fast', type: 'ss')],
        );
        const nestedUntested = Group(
          name: 'nested-untested',
          type: GroupType.Selector,
          all: [Proxy(name: 'leaf-untested', type: 'ss')],
        );
        const proxies = [
          Proxy(name: '', type: 'ss'),
          Proxy(name: 'err-2', type: 'ss'),
          Proxy(name: 'err-5', type: 'ss'),
          Proxy(name: 'timeout-a', type: 'ss'),
          Proxy(name: 'timeout-b', type: 'ss'),
          Proxy(name: 'untested-a', type: 'ss'),
          Proxy(name: 'nested-untested', type: 'Selector'),
          Proxy(name: 'slow', type: 'ss'),
          Proxy(name: 'mid-a', type: 'ss'),
          Proxy(name: 'mid-b', type: 'ss'),
          Proxy(name: 'nested-fast', type: 'URLTest'),
          Proxy(name: 'fast', type: 'ss'),
        ];
        final groups = [
          const Group(name: 'main', type: GroupType.Selector, all: proxies),
          nestedFast,
          nestedUntested,
        ];
        final delayMap = <String, Map<String, int?>>{
          testUrl: {
            '': 0,
            'err-2': -2,
            'err-5': -5,
            'timeout-a': -1,
            'timeout-b': -1,
            'untested-a': 0,
            'slow': 300,
            'mid-a': 80,
            'mid-b': 80,
            'fast': 20,
          },
          nestedUrl: {'leaf-fast': 15},
        };

        final actual = fastSortProxiesByDelay(
          proxies: proxies,
          delayMap: delayMap,
          testUrl: testUrl,
          groupRanks: groupDelayRanks(
            groups: groups,
            testUrl: testUrl,
            selectedMap: const {},
            delayMap: delayMap,
          ),
        );

        expect(actual, isA<EqualUnmodifiableListView<Proxy>>());
        expect(actual.map((p) => p.name).toList(), const [
          'nested-fast',
          'fast',
          'mid-a',
          'mid-b',
          'slow',
          'untested-a',
          'nested-untested',
          '',
          'timeout-a',
          'timeout-b',
          'err-5',
          'err-2',
        ]);
      },
    );

    test(
      'preserves relative order among tied delays past quicksort cutoff',
      () {
        const testUrl = 'https://default.test';
        final delays = <String, int?>{};
        final proxies = <Proxy>[];
        for (var i = 0; i < 120; i++) {
          final bucket = i % 4;
          final name = 'p-${i.toString().padLeft(3, '0')}';
          proxies.add(Proxy(name: name, type: 'ss'));
          delays[name] = switch (bucket) {
            0 => -2,
            1 => -1,
            2 => 0,
            _ => 50,
          };
        }
        final delayMap = <String, Map<String, int?>>{testUrl: delays};
        final sorted = fastSortProxiesByDelay(
          proxies: proxies,
          delayMap: delayMap,
          testUrl: testUrl,
          groupRanks: const {},
        );

        final expected = [
          for (final bucket in const [3, 2, 1, 0])
            for (var i = bucket; i < 120; i += 4)
              'p-${i.toString().padLeft(3, '0')}',
        ];
        expect(sorted.map((p) => p.name).toList(), expected);
      },
    );

    test('returns the original list untouched when already ordered', () {
      const testUrl = 'https://default.test';
      final proxies = EqualUnmodifiableListView<Proxy>(const [
        Proxy(name: 'a', type: 'ss'),
        Proxy(name: 'b', type: 'ss'),
      ]);
      final result = fastSortProxiesByDelay(
        proxies: proxies,
        delayMap: const {
          testUrl: {'a': 10, 'b': 50},
        },
        testUrl: testUrl,
        groupRanks: const {},
      );
      expect(identical(result, proxies), isTrue);
    });
  });

  group('fastSortProxiesByName', () {
    test(
      'sorts stably past quicksort cutoff and skips already-sorted input',
      () {
        final unsorted = [
          for (var i = 0; i < 80; i++)
            Proxy(name: i.isEven ? 'b' : 'a', type: 't$i'),
        ];
        final sorted = fastSortProxiesByName(unsorted);
        expect(sorted, isA<EqualUnmodifiableListView<Proxy>>());
        expect(sorted.map((p) => p.type).toList(), [
          for (var i = 1; i < 80; i += 2) 't$i',
          for (var i = 0; i < 80; i += 2) 't$i',
        ]);
        expect(identical(fastSortProxiesByName(sorted), sorted), isTrue);
      },
    );
  });

  group('ProxySearchCache', () {
    test(
      'matches ASCII, non-ASCII, multi-term, narrows, widens, and swaps source',
      () {
        final cache = ProxySearchCache();
        final groupsA = EqualUnmodifiableListView<Group>(const [
          Group(
            name: 'Main',
            type: GroupType.Selector,
            all: [
              Proxy(name: 'HK 01', type: 'Shadowsocks'),
              Proxy(name: 'HK 02', type: 'VMess'),
              Proxy(name: '🇭🇰 香港节点', type: 'Trojan'),
              Proxy(name: '\u0130stanbul', type: 'ss'),
              Proxy(name: '\u212Aelvin', type: 'ss'),
              Proxy(name: 'JP 01', type: 'ss'),
            ],
          ),
        ]);

        List<String> names(List<Group> result) => [
          for (final group in result)
            for (final proxy in group.all) proxy.name,
        ];

        final rH = cache.filter(groupsA, SearchQuery('h'));
        final rHk = cache.filter(groupsA, SearchQuery('HK'));
        final rHkRepeat = cache.filter(groupsA, SearchQuery('  hk  '));
        final rHkVm = cache.filter(groupsA, SearchQuery('hk vmess'));
        final rBack = cache.filter(groupsA, SearchQuery('hk'));

        expect(names(rH), ['HK 01', 'HK 02']);
        expect(names(rHk), ['HK 01', 'HK 02']);
        expect(identical(rHk, rHkRepeat), isTrue);
        expect(names(rHkVm), ['HK 02']);
        expect(names(rBack), ['HK 01', 'HK 02']);

        expect(names(cache.filter(groupsA, SearchQuery('香港'))), ['🇭🇰 香港节点']);
        expect(names(cache.filter(groupsA, SearchQuery('istanbul'))), [
          '\u0130stanbul',
        ]);
        expect(names(cache.filter(groupsA, SearchQuery('kelvin'))), [
          '\u212Aelvin',
        ]);
        for (final raw in const [
          'h',
          'HK',
          'hk vmess',
          '香港',
          'istanbul',
          'kelvin',
          'ss',
        ]) {
          final query = SearchQuery(raw);
          final expected = [
            for (final proxy in groupsA.single.all)
              if (query.matches(proxy.searchFields)) proxy.name,
          ];
          expect(names(cache.filter(groupsA, query)), expected);
        }

        final groupsB = EqualUnmodifiableListView<Group>(const [
          Group(
            name: 'Main',
            type: GroupType.Selector,
            all: [Proxy(name: 'HK 99', type: 'ss')],
          ),
        ]);
        expect(names(cache.filter(groupsB, SearchQuery('hk'))), ['HK 99']);
      },
    );
  });

  group('isGroupMember', () {
    test(
      'returns false on empty groups and never leaks across group updates',
      () {
        const empty = Group(name: 'G', type: GroupType.Selector);
        expect(isGroupMember(empty, 'a'), isFalse);
        expect(empty.getCurrentSelectedName('a'), 'a');

        final first = Group(
          name: 'G',
          type: GroupType.Selector,
          now: 'b',
          all: EqualUnmodifiableListView<Proxy>(const [
            Proxy(name: 'a', type: 'ss'),
            Proxy(name: 'b', type: 'ss'),
          ]),
        );
        final updated = Group(
          name: 'G',
          type: GroupType.Selector,
          now: 'b',
          all: EqualUnmodifiableListView<Proxy>(const [
            Proxy(name: 'b', type: 'ss'),
          ]),
        );
        expect(isGroupMember(first, 'a'), isTrue);
        expect(first.getCurrentSelectedName('a'), 'a');
        expect(isGroupMember(updated, 'a'), isFalse);
        expect(updated.getCurrentSelectedName('a'), 'b');
      },
    );
  });
}
