import 'dart:async';

import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/common/common.dart' show TailnetPhaseL10n;
import 'package:fl_clash/enum/enum.dart' show CoreStatus, TailnetPhase;
import 'package:fl_clash/models/models.dart' show Tailscale;
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/config/tailscale.dart';
import 'package:fl_clash/views/dashboard/widgets/tailnet_hero.dart';
import 'package:fl_clash/views/dashboard/widgets/tailnet_status.dart';
import 'package:fl_clash/widgets/widgets.dart'
    show Card, FigureCard, pushNestedPage;
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:prism_ui/prism_ui.dart' show ItemPosition, ItemPositionProvider;

import '../helpers/core_mocks.dart';
import '../helpers/test_app.dart';

const _router = MeshPeer(
  id: 'a',
  name: 'router',
  online: true,
  exitOption: true,
  addrs: ['100.64.0.2'],
  rx: 2048,
  tx: 1024,
);
const _connected = MeshStatus(
  state: MeshState.running,
  name: 'example.net',
  own: MeshPeer(id: 'me', name: 'desk', addrs: ['100.64.0.1', 'fd00::1']),
  peers: [
    _router,
    MeshPeer(id: 'b', name: 'offline', exitOption: true),
  ],
);

void main() {
  late CoreMocks core;
  late StreamController<MeshStatus> snapshots;

  Future<void> pump(
    WidgetTester tester,
    Size size,
    MeshStatus status, {
    Widget view = const TailnetView(),
    bool paused = false,
  }) async {
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    core = coreMocks();
    snapshots = StreamController.broadcast();
    addTearDown(snapshots.close);
    when(() => core.api.tailnetStatus()).thenAnswer((_) async => status);
    final scoped = ProviderContainer(
      overrides: [
        coreHandlerProvider.overrideWithValue(core.controller),
        tailnetDefaultHostnameProvider.overrideWith((_) async => 'desk'),
        isStartProvider.overrideWithValue(true),
        servicePausedProvider.overrideWithValue(paused),
        coreStatusProvider.overrideWithBuild((_, _) => CoreStatus.connected),
        tailscaleSettingProvider.overrideWithBuild(
          (_, _) => const Tailscale(enable: true),
        ),
        tailnetStatusProvider.overrideWith((_) => snapshots.stream),
      ],
    );
    globalState.container = scoped;
    addTearDown(scoped.dispose);
    scoped.read(viewSizeProvider.notifier).update((_) => size);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: scoped,
        child: TestApp(locale: const Locale('en'), child: view),
      ),
    );
    snapshots.add(status);
    await tester.pumpAndSettle();
  }

  for (final wide in [true, false]) {
    testWidgets(
      'the activity page and its settings stay in the ${wide ? "side sheet" : "phone page"}',
      (tester) async {
        final size = wide ? const Size(1080, 800) : const Size(390, 844);
        await pump(
          tester,
          size,
          _connected,
          view: Consumer(
            builder: (context, ref, _) => GestureDetector(
              onTap: () => openTailnet(context),
              child: Text('open ${ref.watch(tailnetPhaseProvider).name}'),
            ),
          ),
        );
        await tester.tap(find.textContaining('open'));
        await tester.pumpAndSettle();
        final width = tester.getSize(find.byType(TailnetView)).width;
        expect(width, wide ? lessThan(size.width) : equals(size.width));
        final connection = find.widgetWithText(Card, 'example.net');
        final totals = find.byType(FigureCard);
        expect(totals, findsNWidgets(2));
        expect(
          find.descendant(of: connection, matching: totals),
          findsNWidgets(2),
        );
        snapshots.add(const MeshStatus(state: MeshState.needsLogin));
        await tester.pumpAndSettle();
        expect(totals, findsNothing);
        expect(find.text('router'), findsNothing);
        expect(find.text('Sign in').hitTestable(), findsOneWidget);
        final scene = find.byType(TailnetScene);
        expect(scene, findsOneWidget);
        expect(
          find.ancestor(of: scene, matching: find.byType(Card)),
          findsNothing,
        );
        expect(find.byTooltip('Tailscale settings'), findsNothing);
        snapshots.add(const MeshStatus(state: MeshState.failed, error: 'x'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Open settings'));
        await tester.pumpAndSettle();
        expect(tester.getSize(find.byType(TailscaleView)).width, width);
      },
    );
  }

  for (final state in [MeshState.starting, MeshState.stopped]) {
    testWidgets('a suspended service is not shown as ${state.name}', (
      tester,
    ) async {
      await pump(
        tester,
        const Size(390, 844),
        MeshStatus(state: state),
        paused: true,
      );
      expect(find.text('Suspended…'), findsOneWidget);
      expect(
        find.text(
          'Tailscale will connect automatically when FlClash is no longer suspended.',
        ),
        findsOneWidget,
      );
      expect(find.text('Connecting…'), findsNothing);
      expect(find.text('Retry'), findsNothing);
      snapshots.add(_connected);
      await tester.pumpAndSettle();
      expect(find.text('Connected'), findsOneWidget);
      expect(find.text('Suspended…'), findsNothing);
    });
  }

  testWidgets('the settings status row shows a suspended service', (
    tester,
  ) async {
    await pump(
      tester,
      const Size(390, 844),
      const MeshStatus(state: MeshState.starting),
      paused: true,
      view: const TailscaleView(isAndroid: true),
    );
    expect(find.text('Suspended…'), findsOneWidget);
    expect(find.text('Connecting…'), findsNothing);
  });

  for (final paused in [false, true]) {
    testWidgets(
      'the dashboard ${paused ? 'drops' : 'keeps'} a connecting Tailscale '
      '${paused ? 'while suspended' : 'while running'}',
      (tester) async {
        await pump(
          tester,
          const Size(390, 844),
          const MeshStatus(state: MeshState.starting),
          paused: paused,
          view: Consumer(
            builder: (_, ref, _) =>
                Text('live ${watchTailnetStatuses(ref).length}'),
          ),
        );
        expect(find.text('live ${paused ? 0 : 1}'), findsOneWidget);
      },
    );
  }

  testWidgets('the settings entry opens the settings page', (tester) async {
    await pump(
      tester,
      const Size(390, 844),
      _connected,
      view: const Align(
        alignment: Alignment.topCenter,
        child: TailscaleEntry(),
      ),
    );
    for (final phase in TailnetPhase.values) {
      expect(find.text(phase.label), findsNothing);
    }
    await tester.tap(find.text('Tailscale'));
    await tester.pumpAndSettle();
    expect(find.byType(TailscaleView), findsOneWidget);
    expect(find.byType(TailnetView), findsNothing);
    await tester.tap(find.text('Status'));
    await tester.pumpAndSettle();
    expect(find.byType(TailnetView), findsOneWidget);
    expect(find.byTooltip('Tailscale settings'), findsNothing);
    snapshots.add(const MeshStatus(state: MeshState.failed, error: 'x'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Open settings'));
    await tester.pumpAndSettle();
    expect(find.byType(TailnetView), findsNothing);
    expect(find.byType(TailscaleView), findsOneWidget);
    expect(find.text('Error'), findsOneWidget);
  });

  testWidgets('the status row hides while Tailscale is off', (tester) async {
    await pump(
      tester,
      const Size(390, 844),
      _connected,
      view: const TailscaleView(isAndroid: true),
    );
    ItemPosition toggle() => tester
        .widget<ItemPositionProvider>(
          find
              .ancestor(
                of: find.text('Enable Tailscale'),
                matching: find.byType(ItemPositionProvider),
              )
              .first,
        )
        .position;
    expect(find.text('Status'), findsOneWidget);
    expect(toggle(), ItemPosition.start);
    globalState.container
        .read(tailscaleSettingProvider.notifier)
        .update((s) => s.copyWith(enable: false));
    await tester.pumpAndSettle();
    expect(find.text('Status'), findsNothing);
    expect(toggle(), ItemPosition.startAndEnd);
  });

  testWidgets('peer totals sit side by side and stop sampling when hidden', (
    tester,
  ) async {
    await pump(tester, const Size(1080, 800), _connected);
    final figures = tester.widgetList<FigureCard>(find.byType(FigureCard));
    expect(figures.map((card) => (card.label, card.figure)), [
      ('Received', '2 KB'),
      ('Sent', '1 KB'),
    ]);
    expect(figures.first.dot, isNotNull);
    expect(figures.last.dot, isNot(figures.first.dot));
    expect(find.text('fd00::1'), findsOneWidget);
    expect(
      tester.getTopLeft(find.text('1 KB')).dy,
      tester.getTopLeft(find.text('2 KB')).dy,
    );
    expect(find.textContaining('/s', findRichText: true), findsNothing);
    verify(() => core.api.tailnetStatus()).called(1);
    for (final value in ['1 KB', '2 KB']) {
      expect(find.text(value, findRichText: true), findsOneWidget);
    }
    when(
      () => core.api.tailnetStatus(),
    ).thenAnswer((_) async => throw TimeoutException('lost'));
    final peer = tester.element(find.text('router'));
    final rebuilt = <Element>[];
    debugOnRebuildDirtyWidget = (element, _) => rebuilt.add(element);
    addTearDown(() => debugOnRebuildDirtyWidget = null);
    await tester.pump(const Duration(seconds: 2));
    await tester.pump();
    expect(rebuilt, isNot(contains(peer)));
    expect(find.textContaining('—', findRichText: true), findsNWidgets(2));
    verify(() => core.api.tailnetStatus()).called(1);
    unawaited(
      pushNestedPage<void>(
        tester.element(find.byType(TailnetView)),
        const TailscaleView(),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byType(TailscaleView), findsOneWidget);
    clearInteractions(core.api);
    await tester.pump(const Duration(seconds: 4));
    verifyNever(() => core.api.tailnetStatus());
  });

  testWidgets('a failed first sample on resume cannot retain the old figures', (
    tester,
  ) async {
    await pump(tester, const Size(1080, 800), _connected);
    expect(find.text('2 KB', findRichText: true), findsOneWidget);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pump();
    when(
      () => core.api.tailnetStatus(),
    ).thenAnswer((_) async => throw TimeoutException('lost'));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    await tester.pump();
    expect(find.textContaining('—', findRichText: true), findsNWidgets(2));
  });

  testWidgets('the device sheet loses Ping when the peer leaves', (
    tester,
  ) async {
    await pump(tester, const Size(390, 844), _connected);
    await tester.ensureVisible(find.text('router'));
    await tester.tap(find.text('router'));
    await tester.pumpAndSettle();
    expect(find.text('Ping'), findsOneWidget);
    snapshots.add(const MeshStatus(state: MeshState.running));
    await tester.pumpAndSettle();
    expect(find.text('Ping'), findsNothing);
    expect(find.text('This device is no longer available.'), findsOneWidget);
  });

  testWidgets('devices go by their MagicDNS name, not the OS hostname', (
    tester,
  ) async {
    const status = MeshStatus(
      state: MeshState.running,
      name: 'example.net',
      exitNode: 'r',
      own: MeshPeer(
        id: 'me',
        name: 'DESKTOP-OWN',
        dnsName: 'study.tail.example',
        addrs: ['100.64.0.1'],
      ),
      peers: [
        MeshPeer(
          id: 'r',
          name: 'OpenWrt',
          dnsName: 'attic.tail.example.',
          online: true,
          exitOption: true,
          addrs: ['100.64.0.2'],
        ),
        MeshPeer(
          id: 's',
          name: 'box',
          dnsName: 'box.other.example',
          online: true,
        ),
        MeshPeer(id: 'n', name: 'unnamed', online: true),
      ],
    );
    await pump(tester, const Size(390, 2000), status);
    expect(find.text('study'), findsOneWidget);
    expect(find.text('DESKTOP-OWN'), findsNothing);
    expect(find.text('box.other.example'), findsOneWidget);
    expect(find.text('unnamed'), findsOneWidget);
    expect(find.text('OpenWrt'), findsNothing);
    expect(find.text('attic'), findsNWidgets(2), reason: 'exit node and row');
    expect(
      tester.getTopLeft(find.text('attic').last).dy,
      lessThan(tester.getTopLeft(find.text('box.other.example')).dy),
    );
    await tester.tap(find.text('attic').last);
    await tester.pumpAndSettle();
    expect(find.text('Device name'), findsWidgets);
    expect(find.text('OpenWrt'), findsNothing);
  });

  group('a device name', () {
    String named(String dnsName, {String? own = 'study.tail.example'}) =>
        MeshStatus(
          state: MeshState.running,
          own: own == null
              ? null
              : MeshPeer(id: 'me', name: 'DESKTOP-OWN', dnsName: own),
        ).nameOf(MeshPeer(id: 'r', name: 'OpenWrt.local', dnsName: dnsName));

    test('drops the suffix of this tailnet', () {
      expect(named('attic.tail.example.'), 'attic');
      expect(named('attic.tail.example', own: 'study.tail.example.'), 'attic');
    });

    test('keeps the suffix of another tailnet', () {
      expect(named('box.other.example.'), 'box.other.example');
    });

    test('stays whole when the suffix differs in case', () {
      expect(named('attic.Tail.Example.'), 'attic.Tail.Example');
    });

    test('stays whole without this device in the status', () {
      expect(named('box.other.example.', own: null), 'box.other.example');
    });

    test('stays whole when this device has no DNS name', () {
      expect(named('box.other.example.', own: ''), 'box.other.example');
    });

    test('takes a single-label DNS name of this device as the suffix', () {
      expect(named('box.study.', own: 'study'), 'box');
      expect(named('box.other.example.', own: 'study'), 'box.other.example');
    });

    test('drops a suffix only on a label boundary', () {
      expect(named('box.notstudy.', own: 'study'), 'box.notstudy');
    });

    test('is the hostname only without a DNS name', () {
      expect(named(''), 'OpenWrt.local');
      expect(named('.'), 'OpenWrt.local');
    });
  });

  testWidgets(
    'an empty network does not poll, and a large one builds only visible rows',
    (tester) async {
      await pump(
        tester,
        const Size(390, 844),
        const MeshStatus(state: MeshState.running),
      );
      await tester.pump(const Duration(seconds: 4));
      verifyNever(() => core.api.tailnetStatus());
      expect(find.text('No other devices'), findsOneWidget);
      snapshots.add(
        MeshStatus(
          state: MeshState.running,
          peers: List.generate(
            1000,
            (i) => MeshPeer(id: '$i', name: 'laptop-$i', online: true),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find.textContaining('laptop-').evaluate().length,
        inInclusiveRange(1, 30),
      );
    },
  );
}
