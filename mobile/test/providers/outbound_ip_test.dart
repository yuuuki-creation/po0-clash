import 'dart:async';

import 'package:fl_clash/core/service_probe.dart';
import 'package:fl_clash/models/models.dart' show RouteSnapshot;
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/outbound_ip.dart';
import 'package:fl_clash/providers/route_state.dart';
import 'package:fl_clash/providers/routed_probe.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:riverpod/riverpod.dart';

import '../helpers/core_mocks.dart';
import '../helpers/probe_dtos.dart';

final _answer = outboundIpOf(
  url: 'https://www.cloudflare.com/cdn-cgi/trace',
  body: 'ip=2.2.2.2\nloc=US\n',
  chains: const ['HK-01'],
);

void main() {
  late CoreMocks mocks;

  setUp(() => mocks = coreMocks());

  ProviderContainer build({bool proxied = true}) {
    final container = ProviderContainer(
      overrides: [
        routeTrackerProvider.overrideWithBuild(
          (_, _) => RouteState(
            coreEpoch: 1,
            routeVersion: 1,
            hostEpoch: 1,
            proxied: proxied,
            synced: true,
            live: true,
          ),
        ),
        coreHandlerProvider.overrideWithValue(mocks.controller),
      ],
    );
    addTearDown(container.dispose);
    container.listen(outboundIpProbeProvider, (_, _) {});
    return container;
  }

  late List<OutboundAsk> asks;

  setUp(() => asks = []);

  void answer(OutboundIp result) => stubOutboundIp(mocks.api, (ask) async {
    asks.add(ask);
    return result;
  });

  Future<OutboundAsk> asked() async {
    await pumpEventQueue();
    return asks.single;
  }

  group('a new route version', () {
    late ProviderContainer container;
    late List<OutboundIp> answers;

    OutboundIp found({String? route = 'token', int version = 1}) =>
        outboundIpOf(
          url: _answer.url,
          body: _answer.body,
          chains: _answer.chains,
          route: route,
          version: version,
        );

    void start(WidgetTester tester, List<OutboundIp> script) {
      answers = script;
      stubOutboundIp(mocks.api, (ask) async {
        asks.add(ask);
        return answers.removeAt(0);
      });
      container = build();
      container.read(outboundIpProbeProvider.notifier).watch(routedOutbound);
    }

    Future<void> settle(WidgetTester tester) async {
      await tester.pump();
      await tester.pump(const Duration(seconds: 6));
    }

    Future<void> move(WidgetTester tester, int version) async {
      container
          .read(routeTrackerProvider.notifier)
          .applySnapshot(
            RouteSnapshot(coreEpoch: 1, routeVersion: version, running: true),
          );
      await settle(tester);
    }

    testWidgets('shows the kept address when the Core says it stands', (
      tester,
    ) async {
      start(tester, [
        found(),
        outboundIpOf(route: 'token', reused: true, version: 2),
        outboundIpOf(route: 'token', reused: true, version: 3),
      ]);
      await settle(tester);

      await move(tester, 2);
      await move(tester, 3);

      expect(asks.map((ask) => ask.reuse), [null, 'token', 'token']);
      final entry = container
          .read(outboundIpProbeProvider)
          .entryOf(routedOutbound);
      expect(entry.phase, ProbePhase.fresh);
      expect(entry.value?.ip, '2.2.2.2');
      expect(entry.stamp?.routeVersion, 3);
    });

    testWidgets('asks in full when the answer came without a route', (
      tester,
    ) async {
      start(tester, [found(route: null), found(route: null, version: 2)]);
      await settle(tester);

      await move(tester, 2);

      expect(asks.map((ask) => ask.reuse), [null, null]);
    });

    testWidgets('a refresh and a new network ask in full', (tester) async {
      start(tester, [found(), found(), found()]);
      await settle(tester);

      container.read(outboundIpProbeProvider.notifier).refresh([
        routedOutbound,
      ]);
      await settle(tester);
      container.read(routeTrackerProvider.notifier).bumpHostEpoch();
      await settle(tester);

      expect(asks.map((ask) => ask.reuse), [null, null, null]);
    });

    testWidgets('a route from before a new network is not sent back', (
      tester,
    ) async {
      final slow = Completer<OutboundIp>();
      stubOutboundIp(mocks.api, (ask) async {
        asks.add(ask);
        return switch (asks.length) {
          1 => slow.future,
          2 => found(route: null),
          _ => found(route: null, version: 2),
        };
      });
      container = build();
      container.read(outboundIpProbeProvider.notifier).watch('HK-01');
      await tester.pump();
      container.read(routeTrackerProvider.notifier).bumpHostEpoch();
      await settle(tester);
      expect(asks, hasLength(2));
      slow.complete(found());
      await settle(tester);

      await move(tester, 2);

      expect(asks.map((ask) => ask.reuse), [null, null, null]);
    });

    OutboundIp at(String ip, {String? route, bool reused = false}) =>
        outboundIpOf(
          url: _answer.url,
          body: reused ? '' : 'ip=$ip\nloc=US\n',
          chains: reused ? const [] : _answer.chains,
          route: route,
          reused: reused,
          version: container.read(routeTrackerProvider).routeVersion,
        );

    testWidgets('an answer that lost to a newer one is not kept for reuse', (
      tester,
    ) async {
      final slow = Completer<OutboundIp>();
      stubOutboundIp(mocks.api, (ask) async {
        asks.add(ask);
        return asks.length == 1 ? slow.future : at('3.3.3.3');
      });
      container = build();
      final probe = container.read(outboundIpProbeProvider.notifier);
      probe.watch('HK-01');
      await tester.pump();
      probe.watch(routedOutbound);
      await settle(tester);
      expect(asks.map((ask) => ask.proxy), ['HK-01', '']);
      slow.complete(at('2.2.2.2', route: 'token'));
      await settle(tester);

      await move(tester, 2);

      final again = asks.skip(2).where((ask) => ask.proxy == 'HK-01');
      expect(again.map((ask) => ask.reuse), [null]);
    });

    testWidgets('a reused routed answer leaves the node its newer address', (
      tester,
    ) async {
      final standing = Completer<OutboundIp>();
      stubOutboundIp(mocks.api, (ask) async {
        asks.add(ask);
        if (asks.length == 1) return at('2.2.2.2', route: 'token');
        return ask.proxy == 'HK-01' ? at('3.3.3.3') : standing.future;
      });
      container = build();
      final probe = container.read(outboundIpProbeProvider.notifier);
      probe.watch(routedOutbound);
      await settle(tester);
      probe.watch('HK-01');
      await settle(tester);

      await move(tester, 2);
      standing.complete(at('', route: 'token', reused: true));
      await settle(tester);

      expect(asks.map((ask) => (ask.proxy, ask.reuse)), [
        ('', null),
        ('', 'token'),
        ('HK-01', null),
      ]);
      final state = container.read(outboundIpProbeProvider);
      expect(state.valueOf(routedOutbound)?.ip, '2.2.2.2');
      expect(state.valueOf('HK-01')?.ip, '3.3.3.3');
    });

    testWidgets('a node shown the routed answer drops its older one', (
      tester,
    ) async {
      stubOutboundIp(mocks.api, (ask) async {
        asks.add(ask);
        return found(
          route: ask.proxy == 'HK-01' && asks.length == 1 ? 'token' : null,
          version: container.read(routeTrackerProvider).routeVersion,
        );
      });
      container = build();
      final probe = container.read(outboundIpProbeProvider.notifier);
      probe.watch('HK-01');
      await settle(tester);
      probe.watch(routedOutbound);
      await settle(tester);
      expect(asks.map((ask) => ask.proxy), ['HK-01', '']);

      await move(tester, 2);

      final again = asks.skip(2).where((ask) => ask.proxy == 'HK-01');
      expect(again.map((ask) => ask.reuse), [null]);
    });
  });

  test(
    'asks the Core for the address the current route exits through',
    () async {
      answer(_answer);
      final container = build();

      container.read(outboundIpProbeProvider.notifier).watch(routedOutbound);

      final params = await asked();
      expect(params.proxy, isEmpty);
      expect(params.urls, ipInfoSources.keys.toList());
      final entry = container
          .read(outboundIpProbeProvider)
          .entryOf(routedOutbound);
      expect(entry.phase, ProbePhase.fresh);
      expect(entry.value?.ip, '2.2.2.2');
    },
  );

  test('pins the direct outbound while the proxy is off', () async {
    answer(_answer);
    final container = build(proxied: false);

    container.read(outboundIpProbeProvider.notifier).watch(routedOutbound);

    expect((await asked()).proxy, directOutbound);
  });

  test('looks a node up through itself', () async {
    answer(_answer);
    final container = build();

    container.read(outboundIpProbeProvider.notifier).watch('HK-01');

    expect((await asked()).proxy, 'HK-01');
    expect(
      container.read(outboundIpProbeProvider).valueOf('HK-01')?.countryCode,
      'US',
    );
  });

  test('the routed answer fills in the node it left through', () async {
    answer(
      outboundIpOf(
        url: 'https://www.cloudflare.com/cdn-cgi/trace',
        body: 'ip=2.2.2.2\nloc=US\n',
        chains: const ['HK-01', 'Balance', 'Proxy'],
      ),
    );
    final container = build();
    final probe = container.read(outboundIpProbeProvider.notifier);

    probe.watch(routedOutbound);
    await pumpEventQueue();
    probe.watch('HK-01');
    await pumpEventQueue();

    verifyOutboundIp(mocks.api).called(1);
    final entry = container.read(outboundIpProbeProvider).entryOf('HK-01');
    expect(entry.phase, ProbePhase.fresh);
    expect(entry.value?.ip, '2.2.2.2');
  });

  test('a Core error is a failure until it is refreshed', () async {
    answer(outboundIpOf(error: 'timeout'));
    final container = build();
    final probe = container.read(outboundIpProbeProvider.notifier);

    probe.watch(routedOutbound);
    await pumpEventQueue();

    expect(
      container.read(outboundIpProbeProvider).entryOf(routedOutbound).phase,
      ProbePhase.failed,
    );
    verifyOutboundIp(mocks.api).called(1);

    probe.refresh([routedOutbound]);
    await pumpEventQueue();

    verifyOutboundIp(mocks.api).called(1);
  });
}
