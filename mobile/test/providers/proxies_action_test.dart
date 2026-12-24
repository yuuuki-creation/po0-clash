import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/database/database.dart' as db;
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/route_state.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:riverpod/riverpod.dart';

import '../helpers/core_mocks.dart';
import '../helpers/database.dart';
import '../helpers/test_profiles.dart';

const _testUrl = 'http://delay.test';

Group _group(String name, List<Proxy> all) =>
    Group(type: GroupType.Selector, name: name, all: all);

const _proxy = Proxy(name: 'HK-01', type: 'ss');

class _ThrowingGroupsDto extends ProxyGroupsDto {
  const _ThrowingGroupsDto();

  @override
  List<GroupInfo> get groups => throw const FormatException('bad groups dto');
}

Profile _selectedProfile(String proxyName) => Profile(
  id: 1,
  autoUpdateDuration: Duration.zero,
  selectedMap: {'Proxy': proxyName},
);

final _delayKey = delayTestKey(_testUrl, 'HK-01');

Future<DelayResult> _delayCall(MockCoreApi api, [String? proxy, String? url]) =>
    api.testDelay(
      proxy ?? any(),
      url: url ?? any(named: 'url'),
      timeout: any(named: 'timeout'),
      abort: any(named: 'abort'),
    );

class _Probe {
  _Probe(this.name, this.url, this.timeout, Future<void>? abort) {
    unawaited(
      abort?.then((_) {
        if (!_answer.isCompleted) {
          aborted = true;
          fail(const CoreMethodException(code: 'cancelled', message: ''));
        }
      }),
    );
  }

  final String name;
  final String url;
  final int? timeout;
  final Completer<DelayResult> _answer = Completer();
  bool aborted = false;

  bool get inFlight => !_answer.isCompleted;

  Future<DelayResult> get future => _answer.future;

  void answer(int value) =>
      _answer.complete(DelayResult(name: name, url: url, value: value));

  void fail(Object error) => _answer.completeError(error);
}

List<_Probe> _stubProbes(
  MockCoreApi api, [
  void Function(_Probe probe)? drive,
]) {
  final probes = <_Probe>[];
  when(() => _delayCall(api)).thenAnswer((invocation) {
    final probe = _Probe(
      invocation.positionalArguments[0] as String,
      invocation.namedArguments[#url] as String,
      invocation.namedArguments[#timeout] as int?,
      invocation.namedArguments[#abort] as Future<void>?,
    );
    probes.add(probe);
    if (drive != null) {
      scheduleMicrotask(() => drive(probe));
    }
    return probe.future;
  });
  return probes;
}

List<Proxy> _nodes(String prefix, int count) =>
    List.generate(count, (index) => Proxy(name: '$prefix-$index', type: 'ss'));

ProviderContainer _delayContainer(ProviderContainer Function() build) {
  final container = build();
  container.read(patchClashConfigProvider.notifier).value =
      const PatchClashConfig(testUrl: _testUrl);
  return container;
}

ProviderInfo _providerInfo(String name, {int count = 1}) => ProviderInfo(
  name: name,
  type: ProviderKindDto.proxy,
  vehicleType: 'HTTP',
  count: count,
  path: '',
  updatedAt: DateTime.utc(2026).millisecondsSinceEpoch,
);

ExternalProvider _provider(String name, {int count = 1}) =>
    providerOf(_providerInfo(name, count: count));

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late CoreMocks mocks;

  setUpAll(() async {
    loadAppLocalizations(const Locale('en'));
  });

  setUp(() => mocks = coreMocks());

  ProviderContainer buildContainer({Profile? profile}) {
    final container = ProviderContainer(
      overrides: [
        coreHandlerProvider.overrideWithValue(mocks.controller),
        profilesProvider.overrideWith(() => TestProfiles([?profile])),
        currentProfileIdProvider.overrideWithBuild((_, _) => profile?.id),
      ],
    );
    addTearDown(container.dispose);
    return container;
  }

  ProxiesAction actionOf(ProviderContainer container) =>
      container.read(proxiesActionProvider.notifier);

  ProviderContainer runningContainer() {
    final container = buildContainer();
    container.read(initProvider.notifier).value = true;
    container.read(runTimeProvider.notifier).value = 1;
    return container;
  }

  const proxyListing = ProxyGroupsDto(
    order: ['Proxy', 'Direct'],
    groups: [
      GroupInfo(
        name: 'Proxy',
        type: 'Selector',
        now: 'HK-01',
        all: ['HK-01'],
        testUrl: '',
        hidden: false,
        icon: '',
        emptyFallback: '',
      ),
      GroupInfo(
        name: 'Direct',
        type: 'Direct',
        testUrl: '',
        hidden: false,
        icon: '',
        emptyFallback: '',
      ),
    ],
    nodes: [NodeInfo(name: 'HK-01', type: 'ss')],
  );

  group('updateGroups', () {
    void told(ProviderContainer container, ProxyGroupsDto listing) =>
        container.read(proxyWorkerProvider).apply(DecodedProxiesReset(listing));

    ProxyGroupsDto listingOf(
      String group,
      List<String> members, {
      String type = 'Selector',
    }) => ProxyGroupsDto(
      order: [group],
      groups: [
        GroupInfo(
          name: group,
          type: type,
          now: members.first,
          all: members,
          testUrl: '',
          hidden: false,
          icon: '',
          emptyFallback: '',
        ),
      ],
      nodes: [for (final name in members) NodeInfo(name: name, type: 'ss')],
    );

    List<String> namesIn(ProviderContainer container) => [
      for (final group in container.read(groupsProvider)) group.name,
    ];

    test('publishes the groups of the listing the watch holds', () async {
      final container = buildContainer();
      told(container, proxyListing);

      await actionOf(container).updateGroups();

      expect(namesIn(container), ['Proxy']);
      expect(
        container.read(groupsProvider).single.all.map((proxy) => proxy.name),
        ['HK-01'],
      );
    });

    test(
      'a restarted Core with no config yet leaves the groups shown',
      () async {
        final container = buildContainer();
        told(container, proxyListing);
        await actionOf(container).updateGroups();

        told(container, const ProxyGroupsDto());
        await actionOf(container).updateGroups();

        expect(namesIn(container), ['Proxy']);
      },
    );

    test('keeps a smart group', () async {
      final container = buildContainer();
      told(container, listingOf('S', ['a'], type: 'Smart'));

      await actionOf(container).updateGroups();

      expect(container.read(groupsProvider).single.type, GroupType.Smart);
    });

    test('sorts by the delays measured when it sorts by delay', () async {
      final container = buildContainer();
      told(container, listingOf('Proxy', ['Slow', 'Fast']));
      container
          .read(proxiesStyleSettingProvider.notifier)
          .update((state) => state.copyWith(sortType: ProxiesSortType.delay));
      final testUrl = container.read(patchClashConfigProvider).testUrl;
      container.read(delayDataSourceProvider.notifier)
        ..setDelay(Delay(url: testUrl, name: 'Slow', value: 300))
        ..setDelay(Delay(url: testUrl, name: 'Fast', value: 40));

      await actionOf(container).updateGroups();

      expect(container.read(groupsProvider).single.all.map((p) => p.name), [
        'Fast',
        'Slow',
      ]);
    });

    test('an older listing never lands on a newer one', () async {
      final container = buildContainer();
      final action = actionOf(container);
      told(
        container,
        listingOf('Older', [for (var i = 0; i < 100000; i++) 'node-$i']),
      );
      final older = action.updateGroups();
      told(container, listingOf('Newer', ['a']));

      await Future.wait([older, action.updateGroups()]);

      expect(namesIn(container), ['Newer']);
    });

    test(
      'a call ends with its build while more keep being asked for',
      () async {
        final container = buildContainer();
        final action = actionOf(container);
        var churning = true;
        var published = 0;
        container.listen(groupsProvider, (_, _) {
          published++;
          if (churning) {
            told(container, listingOf('Round$published', ['a']));
            unawaited(action.updateGroups());
          }
        });
        told(container, listingOf('First', ['a']));
        final first = action.updateGroups();
        final second = action.updateGroups();

        await first.timeout(const Duration(seconds: 5));
        expect(published, 1);
        await second.timeout(const Duration(seconds: 5));
        expect(published, 2);

        churning = false;
        await action.updateGroups();
      },
    );

    test('the requests made during a build share the next one', () async {
      final container = buildContainer();
      final action = actionOf(container);
      final published = <List<String>>[];
      container.listen(
        groupsProvider,
        (_, groups) => published.add([for (final group in groups) group.name]),
      );
      told(container, listingOf('First', ['a']));
      final first = action.updateGroups();
      told(container, listingOf('Second', ['a']));
      final second = action.updateGroups();
      told(container, listingOf('Third', ['a']));

      await Future.wait([first, second, action.updateGroups()]);

      expect(published, [
        ['First'],
        ['Third'],
      ]);
    });

    test('a core status change alone does not clear the groups', () {
      final container = buildContainer();
      actionOf(container);
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      container.read(groupsProvider.notifier).value = [
        _group('Stale', const []),
      ];

      container.read(coreStatusProvider.notifier).value =
          CoreStatus.disconnected;

      expect(container.read(groupsProvider).map((group) => group.name), [
        'Stale',
      ]);
    });

    test(
      'an apply error does not hang updateGroups and recovers on the next reset',
      () async {
        final container = buildContainer();
        final action = actionOf(container);
        told(container, listingOf('Initial', ['a']));
        await action.updateGroups();
        expect(namesIn(container), ['Initial']);

        told(container, const _ThrowingGroupsDto());
        await action.updateGroups().timeout(const Duration(seconds: 2));
        expect(namesIn(container), ['Initial']);

        container
            .read(proxyWorkerProvider)
            .apply(
              const ProxiesChanged(
                ProxyDelta(
                  order: ['Partial'],
                  groups: [
                    GroupInfo(
                      name: 'Partial',
                      type: 'Selector',
                      now: 'p',
                      all: ['p'],
                      testUrl: '',
                      hidden: false,
                      icon: '',
                      emptyFallback: '',
                    ),
                  ],
                  nodes: [NodeInfo(name: 'p', type: 'ss')],
                ),
              ),
            );
        await action.updateGroups().timeout(const Duration(seconds: 2));
        expect(namesIn(container), ['Initial']);

        told(container, listingOf('Recovered', ['r']));
        await action.updateGroups().timeout(const Duration(seconds: 2));
        expect(namesIn(container), ['Recovered']);
      },
    );
  });

  group('changeProxy', () {
    setUp(() {
      when(
        () => mocks.api.selectProxy(any(), any()),
      ).thenAnswer((_) async => (changed: true, seq: 1));
      when(mocks.api.closeConnections).thenAnswer((_) async {});
      when(mocks.api.resetNetwork).thenAnswer((_) async {});
    });

    test('closes connections when enabled', () async {
      final container = runningContainer();
      container.read(appSettingProvider.notifier).value = const AppSettingProps(
        closeConnections: true,
      );

      await actionOf(
        container,
      ).changeProxy(groupName: 'Proxy', proxyName: 'HK-01');

      verify(() => mocks.api.selectProxy('Proxy', 'HK-01')).called(1);
      verify(mocks.api.closeConnections).called(1);
      verifyNever(mocks.api.resetNetwork);
    });

    test('resets connections instead when the setting is off', () async {
      final container = buildContainer();
      container.read(appSettingProvider.notifier).value = const AppSettingProps(
        closeConnections: false,
      );

      await actionOf(
        container,
      ).changeProxy(groupName: 'Proxy', proxyName: 'HK-01');

      verify(mocks.api.resetNetwork).called(1);
      verifyNever(mocks.api.closeConnections);
    });

    test('a failing connection reset does not fail the switch', () async {
      when(mocks.api.closeConnections).thenThrow(
        const CoreMethodException(
          code: 'transport_disconnected',
          message: 'Core RPC client is closed',
        ),
      );
      final container = buildContainer(profile: _selectedProfile('HK-00'));
      container.read(appSettingProvider.notifier).value = const AppSettingProps(
        closeConnections: true,
      );

      await actionOf(
        container,
      ).changeProxy(groupName: 'Proxy', proxyName: 'HK-01');

      verify(mocks.api.closeConnections).called(1);
      expect(container.read(currentProfileProvider)?.selectedMap, {
        'Proxy': 'HK-01',
      });
      expect(container.read(routeTrackerProvider).picks, 1);
    });

    test('skips the connection reset when the switch itself fails', () async {
      when(
        () => mocks.api.selectProxy(any(), any()),
      ).thenThrow(StateError('core down'));
      final container = runningContainer();

      await actionOf(
        container,
      ).changeProxy(groupName: 'Proxy', proxyName: 'HK-01');

      verifyNever(mocks.api.closeConnections);
      verifyNever(mocks.api.resetNetwork);
    });

    test(
      'skips the connection reset when the Core reports no change',
      () async {
        when(
          () => mocks.api.selectProxy(any(), any()),
        ).thenAnswer((_) async => (changed: false, seq: 1));
        final container = runningContainer();

        await actionOf(
          container,
        ).changeProxy(groupName: 'Proxy', proxyName: 'HK-01');

        verifyNever(mocks.api.closeConnections);
        verifyNever(mocks.api.resetNetwork);
        expect(container.read(routeTrackerProvider).picks, 0);
      },
    );

    test('rolls the selection back when the Core refuses the switch', () async {
      when(() => mocks.api.selectProxy(any(), any())).thenThrow(
        const CoreMethodException(
          code: 'not_found',
          message: 'proxy not exist',
        ),
      );
      final container = buildContainer(profile: _selectedProfile('HK-00'));

      await actionOf(
        container,
      ).changeProxy(groupName: 'Proxy', proxyName: 'HK-01');

      verifyNever(mocks.api.closeConnections);
      expect(container.read(currentProfileProvider)?.selectedMap, {
        'Proxy': 'HK-00',
      });
    });

    test('commits the selection the Core accepted', () async {
      final container = buildContainer(profile: _selectedProfile('HK-00'));

      await actionOf(
        container,
      ).changeProxy(groupName: 'Proxy', proxyName: 'HK-01');

      expect(container.read(currentProfileProvider)?.selectedMap, {
        'Proxy': 'HK-01',
      });
    });

    test('rolls the selection back when the switch fails', () async {
      when(
        () => mocks.api.selectProxy(any(), any()),
      ).thenThrow(StateError('core down'));
      final container = buildContainer(profile: _selectedProfile('HK-00'));

      await actionOf(
        container,
      ).changeProxy(groupName: 'Proxy', proxyName: 'HK-01');

      expect(container.read(currentProfileProvider)?.selectedMap, {
        'Proxy': 'HK-00',
      });
    });

    test(
      'rolls back to the last selection the Core applied, not the last tap',
      () async {
        when(
          () => mocks.api.selectProxy(any(), any()),
        ).thenThrow(StateError('core down'));
        final container = buildContainer(profile: _selectedProfile('HK-00'));
        final action = actionOf(container);

        action.changeProxyDebounce('Proxy', 'HK-01');
        action.changeProxyDebounce('Proxy', 'HK-02');
        expect(container.read(currentProfileProvider)?.selectedMap, {
          'Proxy': 'HK-02',
        });

        await action.changeProxy(groupName: 'Proxy', proxyName: 'HK-02');

        expect(container.read(currentProfileProvider)?.selectedMap, {
          'Proxy': 'HK-00',
        });
        debouncer.cancel((FunctionTag.changeProxy, 'Proxy'));
      },
    );
  });

  group('proxyDelayTest', () {
    test('marks the node pending while it runs, then records it', () async {
      late ProviderContainer container;
      final observed = <bool>[];
      when(() => _delayCall(mocks.api, 'HK-01', _testUrl)).thenAnswer((
        _,
      ) async {
        observed.add(
          container.read(pendingDelayTestsProvider).containsKey(_delayKey),
        );
        return const DelayResult(name: 'HK-01', url: _testUrl, value: 128);
      });
      container = _delayContainer(buildContainer);

      await actionOf(container).proxyDelayTest(_proxy);

      expect(observed, [true]);
      expect(container.read(delayDataSourceProvider)[_testUrl]?['HK-01'], 128);
      expect(container.read(pendingDelayTestsProvider), isEmpty);
    });

    test('keeps the last measurement when the Core does not answer', () async {
      when(
        () => _delayCall(mocks.api, 'HK-01', _testUrl),
      ).thenThrow(TimeoutException('no answer'));
      final container = _delayContainer(buildContainer);
      container
          .read(delayDataSourceProvider.notifier)
          .setDelay(const Delay(name: 'HK-01', url: _testUrl, value: 42));

      await actionOf(container).proxyDelayTest(_proxy);

      expect(container.read(delayDataSourceProvider)[_testUrl]?['HK-01'], 42);
      expect(container.read(pendingDelayTestsProvider), isEmpty);
    });

    test('falls back to untested when a throwing call had no value', () async {
      when(
        () => _delayCall(mocks.api, 'HK-01', _testUrl),
      ).thenThrow(StateError('channel is gone'));
      final container = _delayContainer(buildContainer);

      await actionOf(container).proxyDelayTest(_proxy);

      expect(container.read(delayDataSourceProvider)[_testUrl]?['HK-01'], null);
      expect(container.read(pendingDelayTestsProvider), isEmpty);
    });

    test('does nothing when the resolved proxy name is empty', () async {
      final container = buildContainer();

      await actionOf(container).proxyDelayTest(const Proxy(name: '', type: ''));

      expect(container.read(delayDataSourceProvider), isEmpty);
      expect(container.read(pendingDelayTestsProvider), isEmpty);
      verifyNever(() => _delayCall(mocks.api));
    });
  });

  group('delayTest', () {
    DelayTestPhase? phaseOf(
      ProviderContainer container,
      String name, [
      String url = _testUrl,
    ]) => container.read(pendingDelayTestsProvider)[delayTestKey(url, name)];

    test('measures every proxy and bumps the sort counter', () async {
      _stubProbes(mocks.api, (probe) => probe.answer(10));
      final container = _delayContainer(buildContainer);
      final before = container.read(sortNumProvider);

      await actionOf(
        container,
      ).delayTest(const [_proxy, Proxy(name: 'HK-02', type: 'ss')]);

      expect(container.read(delayDataSourceProvider)[_testUrl], {
        'HK-01': 10,
        'HK-02': 10,
      });
      expect(container.read(sortNumProvider), before + 1);
      expect(container.read(pendingDelayTestsProvider), isEmpty);
    });

    test('shows each result as it arrives, on no timer', () async {
      final probes = _stubProbes(mocks.api);
      final container = _delayContainer(buildContainer);
      final run = actionOf(
        container,
      ).delayTest(_nodes('HK', maxConcurrentDelayTests + 1));
      await pumpEventQueue();
      expect(phaseOf(container, 'HK-0'), DelayTestPhase.running);
      expect(
        phaseOf(container, 'HK-$maxConcurrentDelayTests'),
        DelayTestPhase.queued,
      );

      probes.first.answer(10);
      await pumpEventQueue();

      expect(container.read(delayDataSourceProvider)[_testUrl], {'HK-0': 10});
      expect(phaseOf(container, 'HK-0'), isNull);
      expect(
        phaseOf(container, 'HK-$maxConcurrentDelayTests'),
        DelayTestPhase.running,
      );

      for (final probe in probes.where((probe) => probe.inFlight).toList()) {
        probe.answer(10);
      }
      await run;
      expect(container.read(pendingDelayTestsProvider), isEmpty);
    });

    test(
      'every group and later request shares one window, refilled one by one',
      () async {
        const otherUrl = 'http://other.test';
        final probes = _stubProbes(mocks.api);
        final container = _delayContainer(buildContainer);
        final action = actionOf(container);
        int inFlight() => probes.where((probe) => probe.inFlight).length;

        final first = action.delayTestGroups([
          _group('A', _nodes('A', 20)),
          Group(
            type: GroupType.URLTest,
            name: 'B',
            testUrl: otherUrl,
            all: _nodes('B', 20),
          ),
        ]);
        await pumpEventQueue();
        expect(inFlight(), maxConcurrentDelayTests);
        expect(probes.where((probe) => probe.url == otherUrl), isNotEmpty);

        final second = action.delayTest(_nodes('C', 10));
        await pumpEventQueue();
        expect(probes, hasLength(maxConcurrentDelayTests));

        probes.first.answer(10);
        await pumpEventQueue();
        expect(probes, hasLength(maxConcurrentDelayTests + 1));
        expect(probes.last.name, 'B-12');

        while (probes.any((probe) => probe.inFlight)) {
          expect(inFlight(), lessThanOrEqualTo(maxConcurrentDelayTests));
          probes.firstWhere((probe) => probe.inFlight).answer(10);
          await pumpEventQueue();
        }
        await (first, second).wait;
        expect(probes, hasLength(50));
      },
    );

    test('a target queued or in flight is not sent again', () async {
      final probes = _stubProbes(mocks.api);
      final container = _delayContainer(buildContainer);
      final action = actionOf(container);
      final nodes = _nodes('HK', maxConcurrentDelayTests + 1);
      final before = container.read(sortNumProvider);

      final first = action.delayTest(nodes);
      var secondDone = false;
      final second = action
          .delayTest([nodes.first, nodes.last])
          .then((_) => secondDone = true);
      await pumpEventQueue();
      expect(probes, hasLength(maxConcurrentDelayTests));

      probes.first.answer(10);
      await pumpEventQueue();
      expect(probes, hasLength(nodes.length));
      expect(secondDone, isFalse);
      expect(container.read(sortNumProvider), before);

      probes.last.answer(10);
      await second;
      expect(container.read(sortNumProvider), before + 1);

      for (final probe in probes.where((probe) => probe.inFlight).toList()) {
        probe.answer(10);
      }
      await first;
      expect(container.read(pendingDelayTestsProvider), isEmpty);

      final again = action.delayTest([nodes.first]);
      await pumpEventQueue();
      expect(probes, hasLength(nodes.length + 1));
      probes.last.answer(10);
      await again;
    });

    test('a tap on one node does not wait for the window', () async {
      final probes = _stubProbes(mocks.api);
      final container = _delayContainer(buildContainer);
      final action = actionOf(container);
      final run = action.delayTest(_nodes('HK', maxConcurrentDelayTests + 1));

      final tap = action.proxyDelayTest(_proxy);
      final queuedTap = action.proxyDelayTest(
        const Proxy(name: 'HK-$maxConcurrentDelayTests', type: 'ss'),
      );
      await pumpEventQueue();

      expect(probes, hasLength(maxConcurrentDelayTests + 1));
      expect(probes.last.name, 'HK-01');
      while (probes.any((probe) => probe.inFlight)) {
        probes.firstWhere((probe) => probe.inFlight).answer(10);
        await pumpEventQueue();
      }
      await (run, tap, queuedTap).wait;
      expect(probes, hasLength(maxConcurrentDelayTests + 2));
    });

    test('asks for the address and the timeout the settings give', () async {
      final probes = _stubProbes(mocks.api, (probe) => probe.answer(10));
      final container = _delayContainer(buildContainer);
      container
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(delayTestTimeout: 2000));

      await actionOf(container).delayTest(const [_proxy]);

      expect(probes.single.url, _testUrl);
      expect(probes.single.timeout, 2000);
    });

    test('probes a node that appears twice only once', () async {
      final probes = _stubProbes(mocks.api, (probe) => probe.answer(10));
      final container = _delayContainer(buildContainer);

      await actionOf(container).delayTest(const [_proxy, _proxy]);

      expect(probes, hasLength(1));
    });

    test('testing groups runs a shared node once per test URL', () async {
      const otherUrl = 'http://other.test';
      final probes = _stubProbes(mocks.api, (probe) => probe.answer(10));
      final container = _delayContainer(buildContainer);
      final before = container.read(sortNumProvider);

      await actionOf(container).delayTestGroups([
        _group('A', const [_proxy]),
        _group('B', const [_proxy, Proxy(name: 'HK-02', type: 'ss')]),
        const Group(
          type: GroupType.URLTest,
          name: 'C',
          testUrl: otherUrl,
          all: [_proxy],
        ),
      ]);

      expect(
        [for (final probe in probes) '${probe.url} ${probe.name}'],
        ['$_testUrl HK-01', '$_testUrl HK-02', '$otherUrl HK-01'],
      );
      expect(container.read(sortNumProvider), before + 1);
    });

    test(
      'testing a page group probes the nodes the timeout filter hides',
      () async {
        final probes = _stubProbes(mocks.api, (probe) => probe.answer(10));
        final container = _delayContainer(buildContainer);
        container
            .read(groupsProvider.notifier)
            .update(
              (_) => [
                _group('Proxy', const [
                  _proxy,
                  Proxy(name: 'HK-02', type: 'ss'),
                  Proxy(name: 'JP-01', type: 'ss'),
                ]),
              ],
            );
        container
            .read(delayDataSourceProvider.notifier)
            .setDelay(const Delay(url: _testUrl, name: 'HK-02', value: -1));
        container
            .read(proxiesStyleSettingProvider.notifier)
            .update((state) => state.copyWith(hideTimeoutProxies: true));
        container.read(queryProvider(QueryTag.proxies).notifier).value = 'HK';

        await actionOf(container).delayTestPageGroup('Proxy');

        expect([for (final probe in probes) probe.name], ['HK-01', 'HK-02']);
      },
    );

    test(
      'a group tested away from the proxies page ignores its search',
      () async {
        final probes = _stubProbes(mocks.api, (probe) => probe.answer(10));
        final container = _delayContainer(buildContainer);
        container
            .read(groupsProvider.notifier)
            .update(
              (_) => [
                _group('Proxy', const [
                  _proxy,
                  Proxy(name: 'JP-01', type: 'ss'),
                ]),
              ],
            );
        container.listen(queryProvider(QueryTag.proxies), (_, _) {});
        container.read(queryProvider(QueryTag.proxies).notifier).value = 'HK';

        await actionOf(
          container,
        ).delayTestPageGroup('Proxy', matchSearch: false);

        expect([for (final probe in probes) probe.name], ['HK-01', 'JP-01']);
      },
    );

    test('a page group holds its testing mark until the run settles', () async {
      final probes = _stubProbes(mocks.api);
      final container = _delayContainer(buildContainer);
      container
          .read(groupsProvider.notifier)
          .update(
            (_) => [
              _group('Proxy', const [_proxy]),
            ],
          );

      final run = actionOf(container).delayTestPageGroup('Proxy');
      await actionOf(container).delayTestPageGroup('Proxy');

      expect(container.read(delayTestingGroupsProvider), {'Proxy'});
      probes.single.fail(
        const CoreMethodException(code: 'internal_error', message: 'boom'),
      );
      await run;

      expect(probes, hasLength(1));
      expect(container.read(delayTestingGroupsProvider), isEmpty);
    });

    test('drops the whole window once the transport is gone', () async {
      final probes = _stubProbes(mocks.api);
      final container = _delayContainer(buildContainer);
      final run = actionOf(
        container,
      ).delayTest(_nodes('HK', maxConcurrentDelayTests * 3));
      await pumpEventQueue();

      probes.first.fail(
        const CoreMethodException(
          code: 'transport_disconnected',
          message: 'the Core is gone',
        ),
      );
      await run;

      expect(probes, hasLength(maxConcurrentDelayTests));
      expect(probes.skip(1).every((probe) => probe.aborted), isTrue);
      expect(container.read(delayDataSourceProvider), isEmpty);
      expect(container.read(pendingDelayTestsProvider), isEmpty);
    });

    test('a call past its guard drops only its own node', () async {
      final probes = _stubProbes(mocks.api);
      final container = _delayContainer(buildContainer);
      final nodes = _nodes('HK', maxConcurrentDelayTests + 1);
      final run = actionOf(container).delayTest(nodes);
      await pumpEventQueue();

      probes.first.fail(TimeoutException('no answer'));
      await pumpEventQueue();

      expect(probes, hasLength(nodes.length));
      expect(probes.any((probe) => probe.aborted), isFalse);
      expect(phaseOf(container, 'HK-0'), isNull);
      for (final probe in probes.skip(1)) {
        probe.answer(10);
      }
      await run;

      expect(
        container.read(delayDataSourceProvider)[_testUrl]?.keys,
        nodes.skip(1).map((node) => node.name),
      );
      expect(container.read(pendingDelayTestsProvider), isEmpty);
    });

    test('a node the Core refuses leaves the others running', () async {
      _stubProbes(mocks.api, (probe) {
        if (probe.name == 'HK-1') {
          probe.fail(
            const CoreMethodException(code: 'internal', message: 'boom'),
          );
        } else {
          probe.answer(10);
        }
      });
      final container = _delayContainer(buildContainer);

      await actionOf(container).delayTest(_nodes('HK', 3));

      final delays = container.read(delayDataSourceProvider)[_testUrl];
      expect(delays, {'HK-0': 10, 'HK-2': 10});
      expect(container.read(pendingDelayTestsProvider), isEmpty);
    });

    test(
      'a failure the Core reports for a node is stored as its delay',
      () async {
        _stubProbes(
          mocks.api,
          (probe) => probe.answer(probe.name == 'HK-01' ? -2 : -1),
        );
        final container = _delayContainer(buildContainer);

        await actionOf(
          container,
        ).delayTest(const [_proxy, Proxy(name: 'HK-02', type: 'ss')]);

        final delays = container.read(delayDataSourceProvider)[_testUrl];
        expect(delays, {'HK-01': -2, 'HK-02': -1});
      },
    );

    test('cancelling aborts what is in flight and frees the window', () async {
      final probes = _stubProbes(mocks.api);
      final container = _delayContainer(buildContainer);
      final action = actionOf(container);
      final run = action.delayTest(_nodes('HK', maxConcurrentDelayTests + 8));
      await pumpEventQueue();

      probes.first.answer(10);
      action.cancelDelayTests();
      await run;

      expect(probes, hasLength(maxConcurrentDelayTests));
      expect(probes.skip(1).every((probe) => probe.aborted), isTrue);
      expect(container.read(pendingDelayTestsProvider), isEmpty);
      expect(container.read(delayDataSourceProvider), isEmpty);

      final next = action.delayTest(_nodes('HK', maxConcurrentDelayTests));
      await pumpEventQueue();
      expect(probes, hasLength(maxConcurrentDelayTests * 2));
      action.cancelDelayTests();
      await next;
    });

    test('drops every spinner when the Core goes away mid-run', () async {
      final probes = _stubProbes(mocks.api);
      final container = _delayContainer(buildContainer);
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;

      final run = actionOf(
        container,
      ).delayTest(const [_proxy, Proxy(name: 'HK-02', type: 'ss')]);
      await pumpEventQueue();
      expect(container.read(pendingDelayTestsProvider), isNotEmpty);

      container.read(coreStatusProvider.notifier).value =
          CoreStatus.disconnected;
      expect(container.read(pendingDelayTestsProvider), isEmpty);
      await run;

      expect(probes.every((probe) => probe.aborted), isTrue);
      expect(container.read(delayDataSourceProvider), isEmpty);
    });
  });

  group('updateProvider', () {
    test(
      'stores the refreshed provider and clears the updating flag',
      () async {
        final refreshedInfo = _providerInfo('geo', count: 5);
        final refreshed = providerOf(refreshedInfo);
        final release = Completer<void>();
        when(
          () => mocks.api.updateProvider('geo'),
        ).thenAnswer((_) => release.future);
        when(
          () => mocks.api.provider('geo'),
        ).thenAnswer((_) async => refreshedInfo);
        final container = buildContainer();
        container.read(providersProvider.notifier).value = [_provider('geo')];

        final update = actionOf(
          container,
        ).updateProvider(_provider('geo'), showLoading: true);

        expect(container.read(isUpdatingProvider('provider_geo')), isTrue);

        release.complete();
        await update;

        expect(container.read(providersProvider), [refreshed]);
        expect(container.read(isUpdatingProvider('provider_geo')), isFalse);
      },
    );

    testWidgets('the stale sweep does not interrupt the provider update', (
      tester,
    ) async {
      final refreshedInfo = _providerInfo('geo', count: 8);
      final refreshed = providerOf(refreshedInfo);
      final release = Completer<void>();
      when(
        () => mocks.api.updateProvider('geo'),
      ).thenAnswer((_) => release.future);
      when(
        () => mocks.api.provider('geo'),
      ).thenAnswer((_) async => refreshedInfo);
      final container = buildContainer();
      container.read(updatingActionProvider.notifier);
      container.read(providersProvider.notifier).value = [_provider('geo')];

      final update = actionOf(
        container,
      ).updateProvider(_provider('geo'), showLoading: true);

      await tester.pump(updatingStaleTimeout + updatingSweepInterval);

      expect(container.read(isUpdatingProvider('provider_geo')), isFalse);

      release.complete();

      await update;
      expect(container.read(providersProvider), [refreshed]);

      await tester.pump(Duration.zero);
    });

    testWidgets('a core disconnect clears the provider updating state', (
      tester,
    ) async {
      final release = Completer<void>();
      when(
        () => mocks.api.updateProvider('geo'),
      ).thenAnswer((_) => release.future);
      when(
        () => mocks.api.provider('geo'),
      ).thenAnswer((_) async => _providerInfo('geo'));
      final container = buildContainer();
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;

      final update = actionOf(
        container,
      ).updateProvider(_provider('geo'), showLoading: true);

      expect(container.read(isUpdatingProvider('provider_geo')), isTrue);

      container.read(coreStatusProvider.notifier).value =
          CoreStatus.disconnected;
      await tester.pump();

      expect(container.read(isUpdatingProvider('provider_geo')), isFalse);

      release.complete();
      await update;
      await tester.pump(Duration.zero);
    });

    test('surfaces the core error without storing a provider', () async {
      when(() => mocks.api.updateProvider('geo')).thenThrow(
        const CoreMethodException(code: 'rejected', message: 'update failed'),
      );
      final container = buildContainer();

      await expectLater(
        actionOf(container).updateProvider(_provider('geo'), showLoading: true),
        throwsA(isA<CoreMethodException>()),
      );

      expect(container.read(providersProvider), isEmpty);
      expect(container.read(isUpdatingProvider('provider_geo')), isFalse);
      verifyNever(() => mocks.api.provider(any()));
    });

    test('clears the updating flag when core throws', () async {
      when(() => mocks.api.updateProvider('geo')).thenThrow(StateError('boom'));
      final container = buildContainer();

      await expectLater(
        actionOf(container).updateProvider(_provider('geo'), showLoading: true),
        throwsStateError,
      );

      expect(container.read(isUpdatingProvider('provider_geo')), isFalse);
    });
  });

  group('sideLoadExternalProvider', () {
    test('stores the provider after a successful side load', () async {
      final refreshedInfo = _providerInfo('rules', count: 3);
      final refreshed = providerOf(refreshedInfo);
      final release = Completer<void>();
      when(
        () => mocks.api.sideLoadProvider('rules', 'payload'),
      ).thenAnswer((_) => release.future);
      when(
        () => mocks.api.provider('rules'),
      ).thenAnswer((_) async => refreshedInfo);
      final container = buildContainer();
      container.read(providersProvider.notifier).value = [_provider('rules')];

      final sideLoad = actionOf(container).sideLoadExternalProvider(
        _provider('rules'),
        'payload',
        showLoading: true,
      );

      expect(container.read(isUpdatingProvider('provider_rules')), isTrue);

      release.complete();
      await sideLoad;

      expect(container.read(providersProvider), [refreshed]);
      expect(container.read(isUpdatingProvider('provider_rules')), isFalse);
    });

    test('surfaces the core error and skips the refresh', () async {
      when(() => mocks.api.sideLoadProvider('rules', 'bad')).thenThrow(
        const CoreMethodException(code: 'rejected', message: 'invalid payload'),
      );
      final container = buildContainer();

      await expectLater(
        actionOf(container).sideLoadExternalProvider(_provider('rules'), 'bad'),
        throwsA(isA<CoreMethodException>()),
      );
      verifyNever(() => mocks.api.provider(any()));
    });
  });

  group('addToLocalProxies', () {
    const hongKong = CustomProxy(
      id: 5,
      definition: {'name': 'HK', 'type': 'ss', 'server': 'hk.example.com'},
    );

    late db.Database testDatabase;

    setUp(() async {
      testDatabase = useTestDatabase();
      await testDatabase.customProxies.put(hongKong.toCompanion('a0'));
    });

    test(
      'adds the running proxy after the app proxies, without its dialer',
      () async {
        when(() => mocks.api.proxyDefinition('SG')).thenAnswer(
          (_) async => {
            'name': 'SG',
            'type': 'ss',
            'server': 'sg.example.com',
            'dialer-proxy': 'Relay',
          },
        );

        await actionOf(buildContainer()).addToLocalProxies('SG');

        final proxies = await testDatabase.customProxiesDao.query().get();
        expect([for (final proxy in proxies) proxy.name], ['HK', 'SG']);
        expect(proxies.last.definition, {
          'name': 'SG',
          'type': 'ss',
          'server': 'sg.example.com',
        });
      },
    );

    test('adds nothing for a proxy an app proxy already holds', () async {
      when(
        () => mocks.api.proxyDefinition('Hong Kong'),
      ).thenAnswer((_) async => {...hongKong.definition, 'name': 'Hong Kong'});

      await actionOf(buildContainer()).addToLocalProxies('Hong Kong');

      expect(await testDatabase.customProxiesDao.query().get(), [
        hongKong.copyWith(order: 'a0'),
      ]);
    });

    test('names a proxy the running config does not define', () async {
      when(
        () => mocks.api.proxyDefinition('Gone'),
      ).thenAnswer((_) async => null);

      await expectLater(
        actionOf(buildContainer()).addToLocalProxies('Gone'),
        throwsA(
          isA<MessageException>().having(
            (error) => error.message,
            'message',
            currentAppLocalizations.customIssueMissingProxies('Gone'),
          ),
        ),
      );
    });
  });

  group('current profile mutations', () {
    test('updateCurrentGroupName writes the new group onto the profile', () {
      final profile = Profile.normal(label: 'p');
      final container = buildContainer(profile: profile);

      actionOf(container).updateCurrentGroupName('Proxy');

      expect(container.read(profilesProvider).single.currentGroupName, 'Proxy');
    });

    test('updateCurrentGroupName is a no-op for the same group', () {
      final profile = Profile.normal(
        label: 'p',
      ).copyWith(currentGroupName: 'Proxy');
      final container = buildContainer(profile: profile);

      actionOf(container).updateCurrentGroupName('Proxy');

      expect(container.read(profilesProvider).single, same(profile));
    });

    test('updateCurrentUnfoldSet is a no-op without a current profile', () {
      final container = buildContainer();

      expect(
        () => actionOf(container).updateCurrentUnfoldSet({'Proxy'}),
        returnsNormally,
      );
      expect(container.read(profilesProvider), isEmpty);
    });

    test('updateCurrentUnfoldSet stores the set on the current profile', () {
      final profile = Profile.normal(label: 'p');
      final container = buildContainer(profile: profile);

      actionOf(container).updateCurrentUnfoldSet({'Proxy', 'Auto'});

      expect(container.read(profilesProvider).single.unfoldSet, {
        'Proxy',
        'Auto',
      });
    });
  });
}
