import 'dart:async';

import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/models/models.dart'
    show
        Tailscale,
        TailscaleInbound,
        Profile,
        ProfileOverrides,
        SetupState,
        CoreOptions,
        TunDisabled;
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/ui/scaffold/scaffold.dart';
import 'package:mocktail/mocktail.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/config/tailscale.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../helpers/core_mocks.dart';
import '../helpers/test_profiles.dart';
import '../helpers/test_app.dart';
import '../helpers/applied.dart';

void _apply(ProviderContainer scoped, Tailscale active) {
  globalState.appliedConfig = AppliedRunning(appliedKey, (
    counts: (groups: 0, proxies: 0, rules: 0),
    inputs: (
      const SetupState(
        profileId: null,
        profileLastUpdateDate: null,
        profileType: ProfileType.file,
        rules: [],
        proxyGroups: [],
        addedRules: [],
        script: null,
        overrides: ProfileOverrides(),
      ),
      scoped.read(configInputsProvider).copyWith(tailscale: active),
      const CoreOptions(testUrl: 'https://example.org'),
    ),
  ));
}

class _ExitSelection extends TailnetExit {
  final selected = <String?>[];

  @override
  Future<void> select(MeshPeer? peer) async => selected.add(peer?.id);
}

void main() {
  late CoreMocks core;
  setUp(() {
    core = coreMocks();
    final old = globalState.appliedConfig;
    addTearDown(() => globalState.appliedConfig = old);
  });

  TestWidgetsFlutterBinding.ensureInitialized();

  Future<ProviderContainer> pumpView(
    WidgetTester tester, {
    List<Override> overrides = const [],
    Widget view = const TailscaleView(isAndroid: true),
  }) async {
    tester.view.physicalSize = const Size(800, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final container = ProviderContainer(
      overrides: [
        tailnetDefaultHostnameProvider.overrideWith((_) async => 'mi-11'),
        coreHandlerProvider.overrideWithValue(core.controller),
        ...overrides,
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    container
        .read(viewSizeProvider.notifier)
        .update((_) => const Size(800, 1600));

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(locale: const Locale('en'), child: view),
      ),
    );
    await tester.pumpAndSettle();
    return container;
  }

  String? hintOfDialog(WidgetTester tester) =>
      tester.widget<InputDialog>(find.byType(InputDialog)).hintText;

  testWidgets('the TUN off note follows the saved TUN option', (tester) async {
    final container = await pumpView(
      tester,
      view: const TailscaleView(isAndroid: false),
    );
    final note = find.text(
      tester
          .element(find.byType(TailscaleView))
          .appLocalizations
          .meshTunOffNote,
    );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith.tun(enable: true));
    await tester.pumpAndSettle();
    expect(note, findsNothing);

    container.read(tunAuthorizationStateProvider.notifier).value =
        const TunDisabled();
    await tester.pumpAndSettle();
    expect(note, findsNothing);
  });

  testWidgets('inbound ports are checked, deduplicated and saved', (
    tester,
  ) async {
    final container = await pumpView(
      tester,
      overrides: [
        tailscaleSettingProvider.overrideWithBuild(
          (_, _) => const Tailscale(
            enable: true,
            inbound: TailscaleInbound(tcp: [22]),
          ),
        ),
        tailnetStatusProvider.overrideWith(
          (_) => Stream.value(const MeshStatus(state: MeshState.running)),
        ),
      ],
    );
    TailscaleInbound saved() =>
        container.read(tailscaleSettingProvider).inbound;
    final l = tester.element(find.byType(TailscaleView)).appLocalizations;
    expect(find.text(l.tailnetInboundPortsNote), findsOneWidget);
    expect(find.text('22'), findsOneWidget);
    expect(find.text(l.none), findsOneWidget);

    Future<void> submit(String row, String text) async {
      await tester.tap(find.text(row));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextFormField), text);
      await tester.tap(find.byType(TextButton).last);
      await tester.pumpAndSettle();
    }

    for (final (text, message) in [
      ('0', l.tailnetInboundPortInvalid),
      ('65536', l.tailnetInboundPortInvalid),
      ('22-80', l.tailnetInboundPortInvalid),
      ('22, 1', l.tailnetInboundTcpReserved),
    ]) {
      await submit('TCP', text);
      expect(find.text(message), findsWidgets, reason: text);
      expect(find.byType(TextFormField), findsOneWidget, reason: text);
      expect(saved(), const TailscaleInbound(tcp: [22]));
      await tester.tap(find.byType(TextButton).first);
      await tester.pumpAndSettle();
    }

    await submit('TCP', '22, 3389，22 65535,');
    expect(find.byType(TextFormField), findsNothing);
    expect(saved(), const TailscaleInbound(tcp: [22, 3389, 65535]));
    expect(find.text('22, 3389, 65535'), findsOneWidget);
    expect(find.text(l.tailnetChange), findsNothing);

    await submit('UDP', '1、53, 53');
    expect(
      saved(),
      const TailscaleInbound(tcp: [22, 3389, 65535], udp: [1, 53]),
    );
    expect(find.text('1, 53'), findsOneWidget);

    await submit('TCP', '');
    await submit('UDP', '');
    expect(saved(), const TailscaleInbound());
    expect(find.text(l.none), findsNWidgets(2));
  });

  testWidgets('Tailscale upstream is disabled without a profile', (
    tester,
  ) async {
    await pumpView(tester);
    expect(find.text('Select a profile to set a proxy.'), findsOneWidget);
    await tester.tap(find.text('Upstream proxy'));
    await tester.pumpAndSettle();
    expect(find.text('Upstream proxy'), findsOneWidget);
  });

  testWidgets(
    'Tailscale upstream honours cancellation, A-B-A, missing and clear',
    (tester) async {
      const a = Profile(
        id: 1,
        autoUpdateDuration: Duration.zero,
        label: 'same',
        overrides: ProfileOverrides(tailscaleDialerProxy: 'Lost'),
      );
      final b = a.copyWith(id: 2, overrides: const ProfileOverrides());
      final c = await pumpView(
        tester,
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([a, b])),
          currentProfileIdProvider.overrideWithBuild((_, _) => 1),
          tailnetTargetsProvider.overrideWith(
            (_, _) async =>
                (groups: {'Group': 'select'}, nodes: {'Node': 'ss'}),
          ),
          initProvider.overrideWithBuild((_, _) => true),
        ],
      );
      final text = tester.widget<Text>(find.text('Lost'));
      expect(
        text.style!.color,
        tester.element(find.text('Lost')).colorScheme.error,
      );
      Future<void> tap(String label) async {
        await tester.tap(find.text(label).last);
        await tester.pumpAndSettle();
      }

      String? saved(int id) =>
          c.read(profileProvider(id))?.overrides.tailscaleDialerProxy;
      await tap('Upstream proxy');
      expect(find.text('select'), findsOneWidget);
      expect(find.text('ss'), findsOneWidget);
      final current = c.read(currentProfileIdProvider.notifier);
      current.value = 2;
      current.value = 1;
      await tap('Node');
      expect(saved(1), 'Lost');
      await tap('Upstream proxy');
      await tap('Group');
      expect(saved(1), 'Group');
      expect(saved(2), isNull);
      await tap('Upstream proxy');
      await tap('Direct');
      expect(saved(1), isNull);
    },
  );

  testWidgets('an upstream GLOBAL the subscription dropped shows red', (
    tester,
  ) async {
    const profile = Profile(
      id: 1,
      autoUpdateDuration: Duration.zero,
      label: 'only',
      overrides: ProfileOverrides(tailscaleDialerProxy: 'GLOBAL'),
    );
    await pumpView(
      tester,
      overrides: [
        profilesProvider.overrideWith(() => TestProfiles([profile])),
        currentProfileIdProvider.overrideWithBuild((_, _) => 1),
        tailnetTargetsProvider.overrideWith(
          (_, _) async =>
              (groups: {'Group': 'select'}, nodes: <String, String>{}),
        ),
        initProvider.overrideWithBuild((_, _) => true),
      ],
    );
    expect(
      tester.widget<Text>(find.text('GLOBAL')).style!.color,
      tester.element(find.text('GLOBAL')).colorScheme.error,
    );
  });

  testWidgets('an empty field says what leaving it empty means', (
    tester,
  ) async {
    final container = await pumpView(tester);
    const controlServer = 'Optional, empty uses official Tailscale';
    const authKey = 'Sign in with a browser';

    for (final (title, text, hint) in [
      ('Device name', 'mi-11', 'Optional, empty uses mi-11'),
      ('Control server', 'Tailscale', controlServer),
      ('Auth key', authKey, 'Optional'),
    ]) {
      expect(find.text(text), findsOneWidget);
      await tester.tap(find.text(title));
      await tester.pumpAndSettle();
      expect(hintOfDialog(tester), hint);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
    }

    container
        .read(tailscaleSettingProvider.notifier)
        .update(
          (state) => state.copyWith(
            hostname: 'laptop',
            controlUrl: 'https://hs.example.com',
            authKey: 'secret',
          ),
        );
    await tester.pumpAndSettle();

    expect(find.text('laptop'), findsOneWidget);
    expect(find.text('https://hs.example.com'), findsOneWidget);
    expect(find.text('••••••••'), findsOneWidget);
    expect(find.textContaining('empty uses'), findsNothing);
    expect(find.text(authKey), findsNothing);
  });

  testWidgets(
    'only a running persistent node with its own key warns about retirement',
    (tester) async {
      final container = await pumpView(
        tester,
        overrides: [
          tailscaleSettingProvider.overrideWithBuild(
            (_, _) => const Tailscale(enable: true),
          ),
          tailnetStatusProvider.overrideWith(
            (_) => Stream.value(const MeshStatus(state: MeshState.running)),
          ),
        ],
      );
      for (final (authKey, ephemeral, told) in [
        ('', false, false),
        ('active', false, true),
        ('active', true, false),
      ]) {
        container
            .read(tailscaleSettingProvider.notifier)
            .update(
              (s) => s.copyWith(authKey: told ? '' : 'saved', ephemeral: told),
            );
        _apply(
          container,
          Tailscale(enable: true, authKey: authKey, ephemeral: ephemeral),
        );
        await tester.pumpAndSettle();
        await tester.tap(find.text('Sign out'));
        await tester.pumpAndSettle();
        expect(
          find.textContaining('leaves the tailnet', findRichText: true),
          findsOneWidget,
        );
        expect(
          find.textContaining('auth key won’t be used', findRichText: true),
          told ? findsOneWidget : findsNothing,
        );
        await tester.tap(find.text('Cancel'));
        await tester.pumpAndSettle();
      }
    },
  );

  for (final menu in [false, true]) {
    testWidgets(
      '${menu ? 'exit menu' : 'sign out'} follows the local registration through peer updates',
      (tester) async {
        const active = Tailscale(enable: true, authKey: 'active');
        final events = StreamController<MeshStatus>.broadcast();
        addTearDown(events.close);
        final exit = _ExitSelection();
        when(() => core.api.logoutTailnet()).thenAnswer((_) async {});
        when(
          () => core.api.tailnetStatus(),
        ).thenAnswer((_) async => const MeshStatus(state: MeshState.running));
        final scoped = await pumpView(
          tester,
          view: menu
              ? const TailnetView()
              : const TailscaleView(isAndroid: true),
          overrides: [
            tailscaleSettingProvider.overrideWithBuild((_, _) => active),
            tailnetStatusProvider.overrideWith((_) => events.stream),
            isStartProvider.overrideWithValue(true),
            tailnetExitProvider.overrideWith(() => exit),
          ],
        );
        _apply(scoped, active);
        Future<void> report(String node, String network, bool online) async {
          events.add(
            MeshStatus(
              state: MeshState.running,
              name: network,
              own: MeshPeer(id: node, name: 'local'),
              peers: [
                const MeshPeer(
                  id: 'r',
                  name: 'router',
                  exitOption: true,
                  online: true,
                  addrs: ['100.64.0.2'],
                ),
                MeshPeer(id: 'p', name: 'other', online: online),
              ],
            ),
          );
          await tester.pumpAndSettle();
        }

        for (final (node, network, allowed) in [
          ('new', 'work', false),
          ('me', 'home', false),
          ('me', 'work', false),
          ('me', 'work', true),
        ]) {
          await report('me', 'work', false);
          await tester.tap(find.text(menu ? 'Exit node' : 'Sign out'));
          await tester.pumpAndSettle();
          if (!allowed && node == 'me' && network == 'work') {
            events.add(const MeshStatus(state: MeshState.stopped));
            await tester.pumpAndSettle();
          }
          await report(node, network, true);
          await tester.tap(
            find.text(menu ? 'router' : 'Sign out').hitTestable().last,
          );
          await tester.pumpAndSettle();
          if (menu) {
            expect(exit.selected, allowed ? ['r'] : isEmpty);
          } else if (allowed) {
            verify(() => core.api.logoutTailnet()).called(1);
          } else {
            verifyNever(() => core.api.logoutTailnet());
          }
        }
      },
    );
  }

  testWidgets('a changed registration revokes sign out confirmation', (
    tester,
  ) async {
    const active = Tailscale(enable: true, authKey: 'active');
    final container = await pumpView(
      tester,
      overrides: [
        tailscaleSettingProvider.overrideWithBuild((_, _) => active),
        tailnetStatusProvider.overrideWith(
          (_) => Stream.value(const MeshStatus(state: MeshState.running)),
        ),
      ],
    );
    _apply(container, active);
    await tester.tap(find.text('Sign out'));
    await tester.pumpAndSettle();
    _apply(container, active.copyWith(ephemeral: true));
    await tester.tap(find.text('Sign out').last);
    await tester.pumpAndSettle();
    verifyNever(() => core.api.logoutTailnet());
  });

  testWidgets(
    'tap and drag both wait for approval without rebuilding the settings page',
    (tester) async {
      const active = Tailscale(enable: true, hostname: 'desk');
      final events = StreamController<MeshStatus>.broadcast();
      addTearDown(events.close);
      final scoped = await pumpView(
        tester,
        overrides: [
          tailscaleSettingProvider.overrideWithBuild((_, _) => active),
          tailnetStatusProvider.overrideWith((_) => events.stream),
        ],
      );
      _apply(scoped, active);
      events.add(const MeshStatus(state: MeshState.running));
      await tester.pumpAndSettle();
      final title = find.text('Accept subnet routes');
      await tester.tap(title);
      await tester.pumpAndSettle();
      expect(find.text('Change and reconnect'), findsOneWidget);
      expect(scoped.read(tailscaleSettingProvider), active);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(scoped.read(tailscaleSettingProvider), active);
      await tester.drag(find.byType(Switch).at(2), const Offset(60, 0));
      await tester.pumpAndSettle();
      expect(find.text('Change and reconnect'), findsOneWidget);
      await tester.tap(find.text('Change and reconnect'));
      await tester.pumpAndSettle();
      expect(
        scoped.read(tailscaleSettingProvider),
        active.copyWith(acceptRoutes: true),
      );
      expect(
        find.textContaining('192.168.0.0/16', findRichText: true),
        findsNothing,
      );
      final root = tester.element(find.byType(TailscaleView));
      final scaffold = tester.element(find.byType(Scaffold).last);
      final rebuilt = <Element>[];
      debugOnRebuildDirtyWidget = (element, _) => rebuilt.add(element);
      addTearDown(() => debugOnRebuildDirtyWidget = null);
      scoped
          .read(tailscaleSettingProvider.notifier)
          .update((s) => s.copyWith(acceptRoutes: false));
      await tester.pumpAndSettle();
      events.add(
        const MeshStatus(
          state: MeshState.running,
          peers: [MeshPeer(id: 'p', name: 'desk', rx: 555)],
        ),
      );
      await tester.pumpAndSettle();
      expect(rebuilt, isNot(contains(root)));
      expect(rebuilt, isNot(contains(scaffold)));
    },
  );

  testWidgets('an auth key stays masked and only changes after approval', (
    tester,
  ) async {
    const saved = Tailscale(enable: true, hostname: 'desk', authKey: 'old');
    final scoped = await pumpView(
      tester,
      overrides: [
        tailscaleSettingProvider.overrideWithBuild((_, _) => saved),
        tailnetStatusProvider.overrideWith(
          (_) => Stream.value(const MeshStatus(state: MeshState.running)),
        ),
      ],
    );
    _apply(scoped, saved);
    await tester.tap(find.text('Auth key'));
    await tester.pumpAndSettle();
    expect(
      tester.widget<EditableText>(find.byType(EditableText)).obscureText,
      isTrue,
    );
    await tester.enterText(find.byType(EditableText), '  replacement  ');
    await tester.tap(find.text('Submit'));
    await tester.pumpAndSettle();
    expect(scoped.read(tailscaleSettingProvider), saved);
    expect(
      find.textContaining('replacement', findRichText: true),
      findsNothing,
    );
    await tester.tap(find.text('Change and reconnect'));
    await tester.pumpAndSettle();
    expect(
      scoped.read(tailscaleSettingProvider),
      saved.copyWith(authKey: 'replacement'),
    );
    expect(find.text('••••••••'), findsOneWidget);
  });

  testWidgets(
    'offline clear edits only the saved exit without sending an RPC',
    (tester) async {
      const saved = Tailscale(hostname: 'desk', exitNode: '100.64.0.2');
      final scoped = await pumpView(
        tester,
        view: const TailnetView(),
        overrides: [
          tailscaleSettingProvider.overrideWithBuild((_, _) => saved),
        ],
      );
      await tester.tap(find.text('Clear'));
      await tester.pumpAndSettle();
      expect(
        scoped.read(tailscaleSettingProvider),
        saved.copyWith(exitNode: ''),
      );
    },
  );
}
