import 'dart:async';
import 'dart:io';

import 'package:drift/native.dart';
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/database/usage.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/manager/core_manager.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/ui.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../helpers/module_reads.dart';
import '../helpers/app_paths.dart';
import '../helpers/core_mocks.dart';
import '../helpers/preferences.dart';
import '../helpers/test_database_providers.dart';
import '../helpers/test_profiles.dart';
import '../helpers/test_app.dart';

const _nullProfileSetupState = SetupState(
  profileId: null,
  profileLastUpdateDate: null,
  profileType: ProfileType.file,
  rules: [],
  proxyGroups: [],
  addedRules: [],
  script: null,
  overrides: ProfileOverrides(),
);

class _ThrowingProxyGroupsDto extends ProxyGroupsDto {
  const _ThrowingProxyGroupsDto();

  @override
  List<GroupInfo> get groups => throw const FormatException('bad groups dto');
}

ProxyGroupsDto _proxyListing(String name) => ProxyGroupsDto(
  order: [name],
  groups: [
    GroupInfo(
      name: name,
      type: 'Selector',
      now: 'node',
      all: const ['node'],
      testUrl: '',
      hidden: false,
      icon: '',
      emptyFallback: '',
    ),
  ],
  nodes: const [NodeInfo(name: 'node', type: 'ss')],
);

class _ApplyRecordingSetupAction extends SetupAction {
  int updates = 0;
  int applies = 0;
  int globalRulesApplies = 0;

  @override
  void applyIfGlobalRulesUsed() => globalRulesApplies++;

  @override
  Future<void> updateConfigDebounce() async {
    updates++;
  }

  @override
  void applyProfileDebounce({bool silence = false, bool force = false}) {
    applies++;
  }
}

class _RecordingProxiesAction extends ProxiesAction {
  final delays = <Delay>[];
  int groupUpdates = 0;

  @override
  void setDelays(Iterable<Delay> values) => delays.addAll(values);

  @override
  Future<void> updateGroups() async => groupUpdates++;
}

class _LostRecordingSetupAction extends SetupAction {
  int lostCount = 0;

  @override
  void onCoreLost() => lostCount++;
}

class _Feeds {
  final crashes = StreamController<String>.broadcast();
  final dns =
      StreamController<({List<DnsEntry> entries, int dropped})>.broadcast();
  final events = StreamController<List<CoreEventDto>>.broadcast();
  final connections = StreamController<ConnectionUpdate>.broadcast();
  final proxies = StreamController<ProxyUpdate>.broadcast();
  final logs = StreamController<List<LogEntry>>.broadcast();
  final engine = StreamController<EngineStatus>.broadcast();

  Future<void> close() => Future.wait([
    crashes.close(),
    dns.close(),
    events.close(),
    connections.close(),
    proxies.close(),
    logs.close(),
    engine.close(),
  ]);
}

typedef _Harness = ({CoreMocks mocks, _Feeds feeds});

_Harness _harness() {
  final mocks = coreMocks();
  final feeds = _Feeds();
  addTearDown(feeds.close);
  stubSilentFeeds(mocks.api);
  when(() => mocks.backend.crashes).thenAnswer((_) => feeds.crashes.stream);
  when(() => mocks.api.watchDns()).thenAnswer((_) => feeds.dns.stream);
  when(
    () => mocks.api.watchEvents(delays: true, state: true),
  ).thenAnswer((_) => feeds.events.stream);
  when(
    () => mocks.api.watchConnections(
      maxBatchMs: 250,
      counters: any(named: 'counters'),
    ),
  ).thenAnswer((_) => feeds.connections.stream);
  when(() => mocks.api.watchProxies()).thenAnswer((_) => feeds.proxies.stream);
  when(() => mocks.api.watchLogs()).thenAnswer((_) => feeds.logs.stream);
  when(
    () => mocks.api.watchEngineStatus(),
  ).thenAnswer((_) => feeds.engine.stream);
  when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
  when(() => mocks.api.providers()).thenAnswer((_) async => const []);
  when(
    () => mocks.api.previewProfile(any(), document: any(named: 'document')),
  ).thenAnswer((_) async => const ProfilePreview());
  return (mocks: mocks, feeds: feeds);
}

/// An apply waits for the watch to list the groups or to end.
void _endProxyWatch(_Harness harness) => when(
  () => harness.mocks.api.watchProxies(),
).thenAnswer((_) => const Stream.empty());

ConnectionInfo _connection(
  int id, {
  int upload = 0,
  int download = 0,
  String? host,
}) => ConnectionInfo(
  id: id,
  start: 1,
  network: 'tcp',
  sourceIp: '10.0.0.1',
  sourcePort: 5000 + id,
  destinationPort: 443,
  host: host ?? 'host$id.test',
  inboundType: 'http',
  chains: const ['DIRECT'],
  rule: 'MATCH',
  upload: upload,
  download: download,
);

Future<ProviderContainer> _pumpCoreManager(
  WidgetTester tester,
  CoreController core, {
  List<Override> overrides = const [],
}) async {
  final container = ProviderContainer(
    overrides: [coreHandlerProvider.overrideWithValue(core), ...overrides],
  );
  addTearDown(container.dispose);
  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: HostApp(
        navigatorKey: globalState.navigatorKey,
        builder: (context, child) {
          globalState.measure = Measure.of(context, 1);
          return BannerHost(stacked: false, topInset: 0, child: child!);
        },
        home: const CoreManager(child: SizedBox()),
      ),
    ),
  );
  return container;
}

class _CoreLedger {
  _CoreLedger(MockCoreApi api) {
    when(() => api.readySession).thenAnswer((_) => session);
    when(() => api.takeUsage()).thenAnswer((_) {
      order.add('take');
      recording = true;
      final held = this.held;
      if (held != null) {
        this.held = null;
        return held.future;
      }
      return Future.value(
        pending == 0
            ? const UsageBatch()
            : UsageBatch(
                id: 100 + acks,
                entries: [
                  UsageEntry(
                    slot: DateTime(2026, 3, 1, 12).millisecondsSinceEpoch,
                    app: 'browser',
                    domain: 'example.com',
                    host: 'a.example.com',
                    node: 'HK',
                    direct: false,
                    up: pending,
                    down: 0,
                  ),
                ],
              ),
      );
    });
    when(() => api.ackUsage(any())).thenAnswer((_) async {
      acks++;
      pending = 0;
    });
    when(() => api.stopUsage()).thenAnswer((_) async {
      order.add('stop');
      recording = false;
      pending = 0;
    });
  }

  int? session = 1;
  final order = <String>[];
  var recording = false;
  var pending = 0;
  var acks = 0;
  Completer<UsageBatch>? held;
}

Future<ProviderContainer> _pumpConnected(
  WidgetTester tester,
  _Harness harness, {
  List<Override> overrides = const [],
}) async {
  final container = await _pumpCoreManager(
    tester,
    harness.mocks.controller,
    overrides: overrides,
  );
  container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
  await tester.pump();
  return container;
}

// Loading.stop leaves a minDuration timer (up to 1000ms) pending after
// setupConfig resolves. Polling on the actual outcome instead of a fixed
// pump budget avoids racing it, and draining past it here keeps its
// callback from firing on a disposed container.
Future<void> _waitForSetupToSettle(
  WidgetTester tester,
  bool Function() condition,
) async {
  await tester.runAsync(() async {
    final deadline = DateTime.now().add(const Duration(seconds: 10));
    while (!condition() && DateTime.now().isBefore(deadline)) {
      await tester.pump();
      await Future<void>.delayed(const Duration(milliseconds: 5));
    }
    final drainDeadline = DateTime.now().add(
      const Duration(milliseconds: 1100),
    );
    while (DateTime.now().isBefore(drainDeadline)) {
      await tester.pump();
      await Future<void>.delayed(const Duration(milliseconds: 20));
    }
  });
}

Future<ConfigApplyResult> _applied(MockCoreApi api) => api.applyConfig(
  profile: any(named: 'profile'),
  selection: any(named: 'selection'),
  options: any(named: 'options'),
  host: any(named: 'host'),
  tailscaleInbound: any(named: 'tailscaleInbound'),
);

void main() {
  late Directory profileSwitchTempDir;

  setUpAll(() async {
    registerFallbackValue(const CoreOptionsArg(testUrl: ''));
    registerFallbackValue(const ComposeProfile(Recipe(source: '/')));
    registerFallbackValue(const Recipe(source: '/'));
    registerFallbackValue(const ConfigPatch());
    registerFallbackValue(LogLevel.info);
    registerFallbackValue(
      const HostSettings(
        externalController: '',
        secret: '',
        externalControllerCors: ControllerCorsArg(
          allowOrigins: [],
          allowPrivateNetwork: false,
        ),
        hostCredential: '',
      ),
    );
    loadAppLocalizations(const Locale('en'));
    await mockPreferences();
    profileSwitchTempDir = Directory.systemTemp.createTempSync(
      'core_manager_test',
    );
    await useAppPaths(profileSwitchTempDir);
  });

  tearDownAll(() {
    try {
      profileSwitchTempDir.deleteSync(recursive: true);
    } catch (_) {}
  });

  testWidgets('usage is collected on connect and every minute until the '
      'switch ends the recording', (tester) async {
    final harness = _harness();
    final api = harness.mocks.api;
    when(() => api.takeUsage()).thenAnswer((_) async => const UsageBatch());
    when(() => api.stopUsage()).thenAnswer((_) async {});

    final container = await _pumpConnected(tester, harness);
    verify(() => api.takeUsage()).called(1);

    await tester.pump(const Duration(minutes: 1));
    verify(() => api.takeUsage()).called(1);

    container.read(appVisibleProvider.notifier).shown = false;
    await tester.pump();
    verifyNever(() => api.takeUsage());
    container.read(appVisibleProvider.notifier).shown = true;
    await tester.pump();
    verify(() => api.takeUsage()).called(1);

    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(trafficStatistics: false));
    await tester.pump();
    verify(() => api.stopUsage()).called(1);
    clearInteractions(api);

    await tester.pump(const Duration(minutes: 2));
    verifyNever(() => api.takeUsage());

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('on Android the app asks for usage only as it comes to the '
      'screen, and leaves the minutes to the service', (tester) async {
    var collects = 0;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      Service().methodChannel,
      (call) async {
        if (call.method == 'collectUsage') collects++;
        return null;
      },
    );
    final container = await _pumpConnected(
      tester,
      _harness(),
      overrides: [separateCoreProvider.overrideWithValue(false)],
    );
    expect(collects, 1);
    await tester.pump(const Duration(minutes: 5));
    expect(collects, 1);

    container.read(appVisibleProvider.notifier).shown = false;
    await tester.pump(const Duration(minutes: 20));
    expect(collects, 1);
    container.read(coreStatusProvider.notifier).value = CoreStatus.connecting;
    await tester.pump();
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump(const Duration(minutes: 2));
    expect(collects, 1);

    container.read(appVisibleProvider.notifier).shown = true;
    await tester.pump();
    expect(collects, 2);
    await tester.pump(const Duration(minutes: 5));
    expect(collects, 2);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a Core still recording after a reconnect is stopped when the '
      'switch was closed meanwhile', (tester) async {
    final harness = _harness();
    final api = harness.mocks.api;
    var recording = false;
    when(() => api.takeUsage()).thenAnswer((_) async {
      recording = true;
      return const UsageBatch();
    });
    when(() => api.stopUsage()).thenAnswer((_) async => recording = false);
    final container = await _pumpConnected(tester, harness);
    expect(recording, isTrue);

    container.read(coreStatusProvider.notifier).value = CoreStatus.connecting;
    await tester.pump();
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(trafficStatistics: false));
    await tester.pump();
    verifyNever(() => api.stopUsage());
    expect(recording, isTrue, reason: 'the Core knows nothing of the switch');

    clearInteractions(api);
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump();

    verify(() => api.stopUsage()).called(1);
    verifyNever(() => api.takeUsage());
    expect(recording, isFalse);
    await tester.pump(const Duration(seconds: 2));
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a close made while disconnected counts nothing from the time '
      'it was closed, though a step still holds the queue', (tester) async {
    usageDatabase = UsageDatabase(NativeDatabase.memory());
    addTearDown(() => usageDatabase.close());
    final harness = _harness();
    final ledger = _CoreLedger(harness.mocks.api);
    final container = await _pumpConnected(tester, harness);
    final held = Completer<UsageBatch>();
    ledger.held = held;
    unawaited(container.read(usageActionProvider.notifier).collect());
    await tester.pump();

    container.read(coreStatusProvider.notifier).value = CoreStatus.connecting;
    ledger.session = null;
    await tester.pump();
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(trafficStatistics: false));
    await tester.pump();
    ledger.pending = 40;
    ledger.session = 1;
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump();
    held.complete(const UsageBatch());
    await tester.pump();
    await tester.pump(const Duration(seconds: 2));

    expect(ledger.pending, 0);
    expect(ledger.recording, isFalse);
    expect(ledger.acks, 0);
    expect(
      await tester.runAsync(
        () => usageDatabase.nameCount(UsageDimension.app, 0, 99999999),
      ),
      0,
    );
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a close made and undone while disconnected is delivered to the '
      'Core before it is taken from again', (tester) async {
    usageDatabase = UsageDatabase(NativeDatabase.memory());
    addTearDown(() => usageDatabase.close());
    final harness = _harness();
    final ledger = _CoreLedger(harness.mocks.api);
    final container = await _pumpConnected(tester, harness);
    ledger.order.clear();

    container.read(coreStatusProvider.notifier).value = CoreStatus.connecting;
    ledger.session = null;
    await tester.pump();
    void setSwitch(bool on) => container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(trafficStatistics: on));
    setSwitch(false);
    await tester.pump();
    setSwitch(true);
    await tester.pump();
    ledger.pending = 40;
    ledger.session = 1;
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump();
    await tester.pump(const Duration(seconds: 2));

    expect(ledger.order.first, 'stop');
    expect(ledger.order, contains('take'));
    expect(ledger.acks, 0);
    expect(
      await tester.runAsync(
        () => usageDatabase.nameCount(UsageDimension.app, 0, 99999999),
      ),
      0,
    );
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a close made while connected takes what was counted, then '
      'stops', (tester) async {
    usageDatabase = UsageDatabase(NativeDatabase.memory());
    addTearDown(() => usageDatabase.close());
    final harness = _harness();
    final ledger = _CoreLedger(harness.mocks.api);
    final container = await _pumpConnected(tester, harness);
    ledger.pending = 40;

    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(trafficStatistics: false));
    await tester.pump();
    await tester.pump(const Duration(seconds: 2));

    expect(ledger.acks, 1);
    expect(ledger.recording, isFalse);
    expect(
      await tester.runAsync(
        () => usageDatabase.nameCount(UsageDimension.app, 0, 99999999),
      ),
      1,
    );
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('duplicate crash reports disconnect the core only once', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpCoreManager(tester, harness.mocks.controller);
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump();
    final transitions = <CoreStatus>[];
    final subscription = container.listen<CoreStatus>(
      coreStatusProvider,
      (_, next) => transitions.add(next),
    );
    addTearDown(subscription.close);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);

    harness.feeds.crashes
      ..add('boom')
      ..add('boom');
    await tester.pump();

    expect(container.read(coreStatusProvider), CoreStatus.disconnected);
    expect(transitions, [CoreStatus.disconnected]);

    await tester.pumpWidget(const SizedBox());
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
  });

  testWidgets('a crash while the app is visible surfaces the message', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpCoreManager(tester, harness.mocks.controller);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump();

    harness.feeds.crashes.add('boom');
    await tester.pump();
    await tester.pump();

    expect(container.read(coreStatusProvider), CoreStatus.disconnected);
    expect(find.text('boom'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a crash ends the run here without telling the Core to stop', (
    tester,
  ) async {
    final harness = _harness();
    final setup = _LostRecordingSetupAction();
    final container = await _pumpConnected(
      tester,
      harness,
      overrides: [setupActionProvider.overrideWith(() => setup)],
    );
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);

    harness.feeds.crashes.add('boom');
    await tester.pump();

    expect(container.read(coreStatusProvider), CoreStatus.disconnected);
    expect(setup.lostCount, 1);
    verifyNever(() => harness.mocks.api.stopEngine());

    await tester.pumpWidget(const SizedBox());
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
  });

  testWidgets('disconnect releases the open book and keeps closed history', (
    tester,
  ) async {
    final harness = _harness();
    when(
      () => harness.mocks.api.takeUsage(),
    ).thenAnswer((_) async => const UsageBatch());
    final container = await _pumpConnected(tester, harness);
    const count = 20000;
    harness.feeds.connections.add(
      ConnectionsReset(
        ConnectionSnapshot([
          for (var id = 1; id <= count; id++) _connection(id, download: id),
        ]),
      ),
    );
    await tester.pump();
    final book = container.read(connectionBookProvider);
    expect(book.count, count);
    expect(container.read(requestsProvider).activeCount, count);
    book.demand.acquire();

    container.read(coreStatusProvider.notifier).value = CoreStatus.disconnected;
    await tester.pump();

    final log = container.read(requestsProvider);
    expect(log.activeCount, 0);
    expect(log.length, maxRequestsLength);
    expect(log[count]!.closedAt, isNotNull);
    expect(log[count]!.download, count);
    expect(container.read(requestCountProvider), count);
    expect(book.count, 0);
    expect(container.read(connectionBookProvider).demand.wanted, isTrue);
    book.demand.release();

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a Core connected again starts the requests and DNS queries '
      'over, so the ids it numbers from 1 again meet no earlier ones', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    DnsEntry query(String domain) => DnsEntry(
      domain: domain,
      type: 'A',
      initiator: 'user',
      upstream: '',
      cached: false,
      answers: const ['1.1.1.1'],
      rcode: '',
      error: '',
      delay: 3,
      time: 1,
    );
    harness.feeds.connections.add(
      ConnectionsReset(ConnectionSnapshot([_connection(1), _connection(2)])),
    );
    harness.feeds.dns.add((entries: [query('before.test')], dropped: 0));
    await tester.pump();
    final status = container.read(coreStatusProvider.notifier);
    status.value = CoreStatus.disconnected;
    await tester.pump();
    expect(container.read(requestsProvider)[1]!.isActive, isFalse);

    status.value = CoreStatus.connected;
    await tester.pump();
    harness.feeds.connections.add(
      ConnectionsChanged(
        ConnectionDelta(opened: [_connection(1, host: 'after.test')]),
      ),
    );
    harness.feeds.dns.add((entries: [query('after.test')], dropped: 0));
    await tester.pump();

    final log = container.read(requestsProvider);
    expect(log.list.map((request) => request.metadata.host), ['after.test']);
    expect(log[1]!.isActive, isTrue);
    expect(
      container.read(dnsQueriesProvider).list.map((query) => query.domain),
      ['after.test'],
    );

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a crash is ignored when the core is not connected', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpCoreManager(tester, harness.mocks.controller);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    container.read(coreStatusProvider.notifier).value = CoreStatus.connecting;
    final transitions = <CoreStatus>[];
    final subscription = container.listen<CoreStatus>(
      coreStatusProvider,
      (_, next) => transitions.add(next),
    );
    addTearDown(subscription.close);

    harness.feeds.crashes.add('boom');
    await tester.pump();

    expect(container.read(coreStatusProvider), CoreStatus.connecting);
    expect(transitions, isEmpty);
    expect(find.text('boom'), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('the streams open on connect and close when it is lost', (
    tester,
  ) async {
    final harness = _harness();
    final feeds = harness.feeds;
    final container = await _pumpCoreManager(tester, harness.mocks.controller);
    await tester.pump();

    expect(feeds.dns.hasListener, isFalse);
    expect(feeds.events.hasListener, isFalse);
    expect(feeds.connections.hasListener, isFalse);
    expect(feeds.proxies.hasListener, isFalse);

    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump();

    expect(feeds.dns.hasListener, isTrue);
    expect(feeds.events.hasListener, isTrue);
    expect(feeds.connections.hasListener, isTrue);
    expect(feeds.proxies.hasListener, isTrue);

    container.read(coreStatusProvider.notifier).value = CoreStatus.disconnected;
    await tester.pump();

    expect(feeds.dns.hasListener, isFalse);
    expect(feeds.events.hasListener, isFalse);
    expect(feeds.connections.hasListener, isFalse);
    expect(feeds.proxies.hasListener, isFalse);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('the log stream follows the openLogs setting', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);

    expect(harness.feeds.logs.hasListener, isFalse);
    verifyNever(() => harness.mocks.api.watchLogs());

    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(openLogs: true));
    await tester.pump();

    expect(harness.feeds.logs.hasListener, isTrue);
    verify(() => harness.mocks.api.watchLogs()).called(1);

    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(openLogs: false));
    await tester.pump();

    expect(harness.feeds.logs.hasListener, isFalse);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('the log stream waits for the core and is restored on '
      'every connection', (tester) async {
    final harness = _harness();
    final container = await _pumpCoreManager(tester, harness.mocks.controller);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(openLogs: true));
    await tester.pump();

    verifyNever(() => harness.mocks.api.watchLogs());

    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump();

    verify(() => harness.mocks.api.watchLogs()).called(1);
    expect(harness.feeds.logs.hasListener, isTrue);

    container.read(coreStatusProvider.notifier).value = CoreStatus.disconnected;
    await tester.pump();
    container.read(coreStatusProvider.notifier).value = CoreStatus.connecting;
    await tester.pump();

    verifyNever(() => harness.mocks.api.watchLogs());
    expect(harness.feeds.logs.hasListener, isFalse);

    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await tester.pump();

    verify(() => harness.mocks.api.watchLogs()).called(1);
    expect(harness.feeds.logs.hasListener, isTrue);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a setting the Core patches live is not re-applied', (
    tester,
  ) async {
    final setupAction = _ApplyRecordingSetupAction();
    final container = await _pumpCoreManager(
      tester,
      _harness().mocks.controller,
      overrides: [setupActionProvider.overrideWith(() => setupAction)],
    );

    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.global, mixedPort: 8899));
    await tester.pump();

    expect(setupAction.updates, 1);
    expect(setupAction.applies, 0);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a setting only a setup carries re-applies the profile', (
    tester,
  ) async {
    final setupAction = _ApplyRecordingSetupAction();
    final container = await _pumpCoreManager(
      tester,
      _harness().mocks.controller,
      overrides: [setupActionProvider.overrideWith(() => setupAction)],
    );

    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(hosts: const {'a.test': '1.1.1.1'}));
    await tester.pump();
    container
        .read(networkSettingProvider.notifier)
        .update(
          (state) => state.copyWith(appendSystemDns: !state.appendSystemDns),
        );
    await tester.pump();

    expect(setupAction.applies, 2);
    expect(setupAction.updates, 0);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a test URL change reaches the Core as an update, without an '
      'apply', (tester) async {
    final setupAction = _ApplyRecordingSetupAction();
    final container = await _pumpCoreManager(
      tester,
      _harness().mocks.controller,
      overrides: [setupActionProvider.overrideWith(() => setupAction)],
    );

    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(testUrl: 'https://probe.test/204'));
    await tester.pump();

    expect(setupAction.updates, 1);
    expect(setupAction.applies, 0);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a change to the global added rules, not their first load, '
      'asks for an apply', (tester) async {
    final setupAction = _ApplyRecordingSetupAction();
    final container = await _pumpCoreManager(
      tester,
      _harness().mocks.controller,
      overrides: [
        setupActionProvider.overrideWith(() => setupAction),
        globalRulesProvider.overrideWith(() => TestGlobalRules()),
      ],
    );
    await tester.pump();
    expect(setupAction.globalRulesApplies, 0);

    container.read(globalRulesProvider.notifier).value = [
      const Rule(id: 1, content: 'a.test', ruleTarget: 'DIRECT'),
    ];
    await tester.pump();

    expect(setupAction.globalRulesApplies, 1);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('core logs are recorded for the logs view', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(openLogs: true));
    await tester.pump();

    harness.feeds.logs.add(const [
      LogEntry(level: 'info', time: 1, text: 'hello'),
    ]);
    await tester.pump();

    expect(
      container.read(logsProvider).list.map((log) => log.payload),
      contains('hello'),
    );

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('one log batch publishes its capped tail once', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(openLogs: true));
    await tester.pump();
    container.read(logsProvider.notifier).value = FixedList(3);
    final batches = <List<String>>[];
    container.listen(logsProvider, (_, logs) {
      batches.add([for (final log in logs.list) log.payload]);
    });

    harness.feeds.logs
      ..add(const [])
      ..add([
        for (var i = 1; i <= 5; i++)
          LogEntry(level: 'info', time: i, text: 'line $i'),
      ]);
    await tester.pump();

    expect(batches, [
      ['line 3', 'line 4', 'line 5'],
    ]);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('core dns queries are recorded and counted', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);

    harness.feeds.dns.add((
      entries: [
        for (final domain in ['alpha.test', 'beta.test'])
          DnsEntry(
            domain: domain,
            type: 'A',
            initiator: 'user',
            upstream: '',
            cached: false,
            answers: const ['1.1.1.1'],
            rcode: '',
            error: '',
            delay: 3,
            time: 1,
          ),
      ],
      dropped: 0,
    ));
    await tester.pump();

    expect(
      container.read(dnsQueriesProvider).list.map((query) => query.domain),
      ['alpha.test', 'beta.test'],
    );
    expect(container.read(dnsQueryCountProvider), 2);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a connection names the DNS queries that gave its address', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);

    harness.feeds.dns.add((
      entries: [
        DnsEntry.fromJson({
          'id': 7,
          'domain': 'host1.test',
          'type': 'A',
          'initiator': 'rule',
          'answers': ['1.1.1.1'],
          'delay': 3,
          'time': 1,
        }),
      ],
      dropped: 0,
    ));
    harness.feeds.connections.add(
      ConnectionsChanged(
        ConnectionDelta(
          opened: [
            ConnectionInfo.fromJson({
              'id': 1,
              'start': 1,
              'network': 'tcp',
              'sourceIp': '10.0.0.1',
              'sourcePort': 5001,
              'destinationPort': 443,
              'host': 'host1.test',
              'inboundType': 'http',
              'chains': ['DIRECT'],
              'rule': 'MATCH',
              'upload': 0,
              'download': 0,
              'dnsQueries': [7],
            }),
          ],
        ),
      ),
    );
    await tester.pump();

    expect(container.read(dnsQueriesProvider).list.single.id, 7);
    expect(container.read(requestsProvider)[1]!.dnsQueries, [7]);
    expect(container.read(requestsProvider).resolvedBy(7), [1]);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a closed connection keeps why and when the core says it '
      'ended', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    harness.feeds.connections.add(
      ConnectionsReset(ConnectionSnapshot([_connection(1), _connection(2)])),
    );
    await tester.pump();

    harness.feeds.connections.add(
      ConnectionsChanged(
        ConnectionDelta.fromJson({
          'closed': [1, 2],
          'ended': [
            {'id': 1, 'reason': 'remote', 'endedAt': 5000},
            {
              'id': 2,
              'reason': 'timeout',
              'endedAt': 6000,
              'message': 'read timed out',
            },
          ],
        }),
      ),
    );
    await tester.pump();

    final log = container.read(requestsProvider);
    expect(log[1]!.isActive, isFalse);
    expect(log[1]!.end!.reason, ConnectionEndReason.remote);
    expect(log[1]!.endedAt, DateTime.fromMillisecondsSinceEpoch(5000));
    expect(log[2]!.end!.reason, ConnectionEndReason.timeout);
    expect(log[2]!.end!.message, 'read timed out');

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('connection updates are recorded, counted, kept up to date '
      'and closed', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);

    harness.feeds.connections.add(
      ConnectionsReset(ConnectionSnapshot([_connection(1), _connection(2)])),
    );
    await tester.pump();

    expect(container.read(requestsProvider).list.map((request) => request.id), [
      1,
      2,
    ]);
    expect(container.read(requestCountProvider), 2);

    final before = container.read(requestsProvider).revision;
    final revisions = <int>[];
    container.listen(requestsProvider, (_, log) => revisions.add(log.revision));
    harness.feeds.connections.add(
      ConnectionsChanged(
        ConnectionDelta(
          opened: [_connection(3)],
          counters: const [ConnectionCounter(id: 1, upload: 7, download: 9)],
          closed: const [2],
        ),
      ),
    );
    await tester.pump();

    final requests = container.read(requestsProvider).list;
    final log = container.read(requestsProvider);
    expect(revisions, [log.revision]);
    expect(log.changesSince(before), [
      (kind: ConnectionChangeKind.opened, id: 3),
      (kind: ConnectionChangeKind.closed, id: 2),
    ]);
    expect(requests.map((request) => request.id), [1, 2, 3]);
    expect(container.read(requestCountProvider), 3);
    expect(requests.first.upload, 7);
    expect(requests.first.download, 9);
    expect(requests.map((request) => request.isActive), [true, false, true]);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a connection whose dial failed is recorded closed, with why', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    JsonMap failed(int id, String kind) => {
      'id': id,
      'start': 1,
      'network': 'tcp',
      'sourceIp': '10.0.0.1',
      'sourcePort': 5000,
      'destinationPort': 443,
      'host': 'host$id.test',
      'inboundType': 'http',
      'chains': ['Proxy'],
      'rule': 'MATCH',
      'upload': 0,
      'download': 0,
      'failure': {'kind': kind, 'message': 'i/o timeout'},
    };

    harness.feeds.connections.add(
      ConnectionsChanged(
        ConnectionDelta.fromJson({
          'opened': [failed(1, 'timeout'), failed(2, 'a kind yet to come')],
          'closed': [1, 2],
          'counters': [
            {'id': 1, 'upload': 0, 'download': 0},
            {'id': 2, 'upload': 0, 'download': 0},
          ],
        }),
      ),
    );
    await tester.pump();

    final log = container.read(requestsProvider);
    expect(log[1]!.isActive, isFalse);
    expect(
      log[1]!.failure,
      const ConnectionFailure(
        kind: ConnectionFailureKind.timeout,
        message: 'i/o timeout',
      ),
    );
    expect(log[2]!.failure?.kind, ConnectionFailureKind.other);
    expect(container.read(requestCountProvider), 2);
    expect(container.read(connectionBookProvider).count, 0);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  ({
    StreamController<ConnectionUpdate> lifecycle,
    StreamController<ConnectionUpdate> counting,
  })
  splitConnectionWatches(_Harness harness) {
    final lifecycle = StreamController<ConnectionUpdate>.broadcast();
    final counting = StreamController<ConnectionUpdate>.broadcast();
    addTearDown(lifecycle.close);
    addTearDown(counting.close);
    when(
      () => harness.mocks.api.watchConnections(
        maxBatchMs: 250,
        counters: any(named: 'counters'),
      ),
    ).thenAnswer(
      (invocation) => invocation.namedArguments[#counters] == true
          ? counting.stream
          : lifecycle.stream,
    );
    return (lifecycle: lifecycle, counting: counting);
  }

  testWidgets(
    'connection counters are asked for only while a view shows them',
    (tester) async {
      final harness = _harness();
      final watches = splitConnectionWatches(harness);
      final container = await _pumpConnected(tester, harness);
      expect(watches.lifecycle.hasListener, isTrue);
      expect(watches.counting.hasListener, isFalse);

      final demand = container.read(connectionBookProvider).demand..acquire();
      await tester.pump();
      demand.acquire();
      await tester.pump();
      expect(watches.counting.hasListener, isTrue);

      watches.lifecycle.add(
        ConnectionsReset(ConnectionSnapshot([_connection(1)])),
      );
      watches.counting.add(
        const ConnectionsChanged(
          ConnectionDelta(
            counters: [
              ConnectionCounter(id: 1, upload: 5, download: 6),
              ConnectionCounter(id: 9, upload: 1, download: 1),
            ],
          ),
        ),
      );
      await tester.pump();
      expect(container.read(requestsProvider)[1]!.download, 6);
      expect(container.read(requestsProvider)[9], isNull);

      demand
        ..release()
        ..release();
      await tester.pump();
      expect(watches.counting.hasListener, isFalse);
      expect(watches.lifecycle.hasListener, isTrue);

      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets('a connection that opens and closes as counters are turned on '
      'is recorded with its totals', (tester) async {
    final harness = _harness();
    final watches = splitConnectionWatches(harness);
    final container = await _pumpConnected(tester, harness);

    container.read(connectionBookProvider).demand.acquire();
    await tester.pump();
    watches.lifecycle.add(
      ConnectionsChanged(
        ConnectionDelta(
          opened: [_connection(1)],
          closed: const [1],
          counters: const [ConnectionCounter(id: 1, upload: 3, download: 4)],
        ),
      ),
    );
    await tester.pump();

    final request = container.read(requestsProvider)[1];
    expect(request?.isActive, isFalse);
    expect(request?.download, 4);
    expect(container.read(requestCountProvider), 1);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('the connection feed is not read while the app is out of '
      'sight and catches up on return', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);

    container.read(appVisibleProvider.notifier).value = false;
    harness.feeds.connections.add(
      ConnectionsReset(ConnectionSnapshot([_connection(1)])),
    );
    await tester.pump();
    expect(container.read(requestCountProvider), 0);

    container.read(appVisibleProvider.notifier).value = true;
    await tester.pump();
    expect(container.read(requestCountProvider), 1);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  group('DNS and logs while the app is out of sight', () {
    DnsEntry query(int id) => DnsEntry(
      id: id,
      domain: 'q$id.test',
      type: 'A',
      initiator: 'user',
      upstream: '',
      cached: false,
      answers: const [],
      rcode: '',
      error: '',
      delay: 1,
      time: 1,
    );

    Future<List<String>> run(WidgetTester tester, {required bool hide}) async {
      final harness = _harness();
      final container = await _pumpConnected(tester, harness);
      container
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(openLogs: true));
      await tester.pump();
      if (hide) {
        container.read(appVisibleProvider.notifier).value = false;
      }
      for (var i = 0; i < 3; i++) {
        harness.feeds.dns.add((
          entries: [query(i * 2), query(i * 2 + 1)],
          dropped: 0,
        ));
        harness.feeds.logs.add([
          LogEntry(level: 'info', time: 1, text: 'line $i'),
        ]);
      }
      await tester.pump();
      if (hide) {
        expect(container.read(dnsQueriesProvider).list, isEmpty);
        expect(container.read(logsProvider).list, isEmpty);
        container.read(appVisibleProvider.notifier).value = true;
        await tester.pump();
      }
      final shown = [
        ...container.read(dnsQueriesProvider).list.map((query) => query.domain),
        ...container.read(logsProvider).list.map((log) => log.payload),
        '${container.read(dnsQueryCountProvider)}',
      ];
      await tester.pumpWidget(const SizedBox.shrink());
      return shown;
    }

    testWidgets('what arrives meanwhile is listed on return as if never '
        'paused', (tester) async {
      final unpaused = await run(tester, hide: false);
      expect(await run(tester, hide: true), unpaused);
      expect(unpaused.last, '6');
    });

    testWidgets('the queries the Core dropped count in the total', (
      tester,
    ) async {
      final harness = _harness();
      final container = await _pumpConnected(tester, harness);

      harness.feeds.dns.add((entries: [query(9)], dropped: 5));
      await tester.pump();

      expect(container.read(dnsQueryCountProvider), 6);
      expect(container.read(dnsQueriesProvider).list, hasLength(1));
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('an error logged while hidden is listed without a banner, and '
        'a new one still has its banner', (tester) async {
      final harness = _harness();
      final container = await _pumpConnected(tester, harness);
      container
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(openLogs: true));
      await tester.pump();

      container.read(appVisibleProvider.notifier).value = false;
      final hiddenAt = DateTime.now().millisecondsSinceEpoch;
      harness.feeds.logs.add([
        LogEntry(level: 'error', time: hiddenAt - 1, text: 'while hidden'),
      ]);
      await tester.pump();
      container.read(appVisibleProvider.notifier).value = true;
      await tester.pump();
      await tester.pump();

      expect(container.read(logsProvider).list.map((log) => log.payload), [
        'while hidden',
      ]);
      expect(find.text('while hidden'), findsNothing);

      final shownAt = DateTime.now().millisecondsSinceEpoch;
      harness.feeds.logs.add([
        LogEntry(level: 'error', time: hiddenAt - 1, text: 'also hidden'),
        LogEntry(level: 'error', time: shownAt, text: 'after return'),
        LogEntry(level: 'error', time: shownAt, text: 'later error'),
      ]);
      await tester.pump();
      await tester.pump();
      expect(find.text('after return'), findsOneWidget);
      expect(find.text('also hidden'), findsNothing);
      expect(find.text('later error'), findsNothing);
      expect(container.read(logsProvider).list.last.payload, 'later error');

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump(const Duration(seconds: 3));
    });
  });

  testWidgets('a paused watch finishing cancellation cannot change the '
      'reconnected book', (tester) async {
    final harness = _harness();
    when(
      () => harness.mocks.api.takeUsage(),
    ).thenAnswer((_) async => const UsageBatch());
    final cancelled = Completer<void>();
    final old = StreamController<ConnectionUpdate>(
      onCancel: () => cancelled.future,
    );
    addTearDown(old.close);
    var feed = old.stream;
    when(
      () =>
          harness.mocks.api.watchConnections(maxBatchMs: 250, counters: false),
    ).thenAnswer((_) => feed);
    final container = await _pumpConnected(tester, harness);
    final book = container.read(connectionBookProvider);
    old.add(ConnectionsReset(ConnectionSnapshot([_connection(1)])));
    await tester.pump();

    final visible = container.read(appVisibleProvider.notifier);
    visible.shown = false;
    old.add(ConnectionsReset(ConnectionSnapshot([_connection(2)])));
    await tester.pump();
    expect(book.read().trackers.single.id, 1);

    final status = container.read(coreStatusProvider.notifier);
    status.value = CoreStatus.connecting;
    expect(old.hasListener, isFalse);
    expect(book.count, 0);
    feed = harness.feeds.connections.stream;
    status.value = CoreStatus.connected;
    expect(book.count, 0);
    visible.shown = true;
    harness.feeds.connections.add(
      ConnectionsReset(ConnectionSnapshot([_connection(1, host: 'new.test')])),
    );
    await tester.pump();
    expect(book.read().trackers.single.metadata.host, 'new.test');
    cancelled.complete();
    await tester.pump();

    expect(book.read().trackers.single.metadata.host, 'new.test');
    expect(
      container.read(requestsProvider).list.single.metadata.host,
      'new.test',
    );

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a non-delay event separates two delay batches', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    const url = 'https://probe.test';
    const other = 'https://other.test';
    DelayEvent delay(String name, int value, [String target = url]) =>
        DelayEvent(DelayResult(name: name, url: target, value: value));
    final snapshots = <(int?, int?, int?)>[];
    container.listen(delayDataSourceProvider, (_, delays) {
      snapshots.add((
        delays[url]?['a'],
        delays[url]?['b'],
        delays[other]?['a'],
      ));
    });

    harness.feeds.events
      ..add([
        delay('a', 1),
        delay('b', 2),
        delay('a', 3),
        delay('a', 7, other),
        const UnknownCoreEvent(),
        delay('a', -1),
        delay('b', 4),
      ])
      ..add([delay('a', -1), delay('b', 4)]);
    await tester.pump();

    expect(snapshots, [(3, 2, 7), (-1, 4, 7)]);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('delay events and proxy changes reach the proxies action', (
    tester,
  ) async {
    final harness = _harness();
    final proxies = _RecordingProxiesAction();
    final container = await _pumpConnected(
      tester,
      harness,
      overrides: [proxiesActionProvider.overrideWith(() => proxies)],
    );

    harness.feeds.events.add(const [
      DelayEvent(
        DelayResult(name: 'node', url: 'https://probe.test', value: 42),
      ),
    ]);
    harness.feeds.proxies
      ..add(
        const DecodedProxiesReset(
          ProxyGroupsDto(
            order: ['Old'],
            groups: [
              GroupInfo(
                name: 'Old',
                type: 'Selector',
                testUrl: '',
                hidden: false,
                icon: '',
                emptyFallback: '',
              ),
            ],
          ),
        ),
      )
      ..add(
        const ProxiesChanged(
          ProxyDelta(
            order: ['New'],
            groups: [
              GroupInfo(
                name: 'New',
                type: 'Selector',
                testUrl: '',
                hidden: false,
                icon: '',
                emptyFallback: '',
              ),
            ],
          ),
        ),
      );
    await tester.pump();

    final groups = await tester.runAsync(
      () => container
          .read(proxyWorkerProvider)
          .build(
            sortType: ProxiesSortType.none,
            delayMap: const {},
            selectedMap: const {},
            defaultTestUrl: '',
          ),
    );
    expect(groups?.map((group) => group.name), ['New']);
    expect(proxies.delays, hasLength(1));
    expect(proxies.delays.single.name, 'node');
    expect(proxies.delays.single.url, 'https://probe.test');
    expect(proxies.delays.single.value, 42);
    expect(proxies.groupUpdates, 2);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets(
    'reopens proxy.watch to recover groups when the proxy worker fails',
    (tester) async {
      final harness = _harness();
      var watchCalls = 0;
      final firstFeed = StreamController<ProxyUpdate>.broadcast();
      final secondFeed = StreamController<ProxyUpdate>.broadcast();
      addTearDown(firstFeed.close);
      addTearDown(secondFeed.close);
      when(() => harness.mocks.api.watchProxies()).thenAnswer((_) {
        watchCalls++;
        return watchCalls == 1 ? firstFeed.stream : secondFeed.stream;
      });
      final container = await _pumpConnected(
        tester,
        harness,
        overrides: [profilesProvider.overrideWith(TestProfiles.new)],
      );
      Future<void> waitUntil(bool Function() condition) async {
        await tester.runAsync(() async {
          final deadline = DateTime.now().add(const Duration(seconds: 3));
          while (!condition() && DateTime.now().isBefore(deadline)) {
            await tester.pump();
            await Future<void>.delayed(const Duration(milliseconds: 5));
          }
        });
        await tester.pump();
      }

      List<String> groupNames() => [
        for (final group in container.read(groupsProvider)) group.name,
      ];

      firstFeed.add(DecodedProxiesReset(_proxyListing('Initial')));
      await waitUntil(() => groupNames().length == 1);
      expect(groupNames(), ['Initial']);

      firstFeed.add(const DecodedProxiesReset(_ThrowingProxyGroupsDto()));
      await waitUntil(() => watchCalls == 2);
      expect(watchCalls, 2);
      expect(firstFeed.hasListener, isFalse);
      expect(container.read(coreStatusProvider), CoreStatus.connected);

      secondFeed.add(DecodedProxiesReset(_proxyListing('Recovered')));
      await waitUntil(() => groupNames().firstOrNull == 'Recovered');
      expect(groupNames(), ['Recovered']);

      secondFeed.add(
        const ProxiesChanged(
          ProxyDelta(
            order: ['Updated'],
            groups: [
              GroupInfo(
                name: 'Updated',
                type: 'Selector',
                now: 'node',
                all: ['node'],
                testUrl: '',
                hidden: false,
                icon: '',
                emptyFallback: '',
              ),
            ],
          ),
        ),
      );
      await waitUntil(() => groupNames().firstOrNull == 'Updated');
      expect(groupNames(), ['Updated']);
      expect(watchCalls, 2);

      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets(
    'a proxy worker that fails before building groups after a reopen is not reopened again',
    (tester) async {
      final harness = _harness();
      var watchCalls = 0;
      final feeds = <StreamController<ProxyUpdate>>[];
      when(() => harness.mocks.api.watchProxies()).thenAnswer((_) {
        watchCalls++;
        final controller = StreamController<ProxyUpdate>.broadcast();
        feeds.add(controller);
        addTearDown(controller.close);
        return controller.stream;
      });

      final container = await _pumpConnected(
        tester,
        harness,
        overrides: [profilesProvider.overrideWith(TestProfiles.new)],
      );
      Future<void> waitUntil(bool Function() condition) async {
        await tester.runAsync(() async {
          final deadline = DateTime.now().add(const Duration(seconds: 3));
          while (!condition() && DateTime.now().isBefore(deadline)) {
            await tester.pump();
            await Future<void>.delayed(const Duration(milliseconds: 5));
          }
        });
        await tester.pump();
      }

      feeds[0].add(const DecodedProxiesReset(_ThrowingProxyGroupsDto()));
      await waitUntil(() => watchCalls == 2);
      expect(watchCalls, 2);

      feeds[1].add(const DecodedProxiesReset(_ThrowingProxyGroupsDto()));
      var settled = false;
      unawaited(
        container
            .read(proxiesActionProvider.notifier)
            .updateGroups()
            .whenComplete(() => settled = true),
      );
      await waitUntil(() => settled);
      await tester.runAsync(() async {
        await tester.pump();
        await Future<void>.delayed(const Duration(milliseconds: 50));
      });
      await tester.pump();
      expect(settled, isTrue);
      expect(watchCalls, 2);

      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets(
    'a proxy worker that built groups after a reopen is reopened again when it fails',
    (tester) async {
      final harness = _harness();
      var watchCalls = 0;
      final feeds = <StreamController<ProxyUpdate>>[];
      when(() => harness.mocks.api.watchProxies()).thenAnswer((_) {
        watchCalls++;
        final controller = StreamController<ProxyUpdate>.broadcast();
        feeds.add(controller);
        addTearDown(controller.close);
        return controller.stream;
      });

      final container = await _pumpConnected(
        tester,
        harness,
        overrides: [profilesProvider.overrideWith(TestProfiles.new)],
      );
      Future<void> waitUntil(bool Function() condition) async {
        await tester.runAsync(() async {
          final deadline = DateTime.now().add(const Duration(seconds: 3));
          while (!condition() && DateTime.now().isBefore(deadline)) {
            await tester.pump();
            await Future<void>.delayed(const Duration(milliseconds: 5));
          }
        });
        await tester.pump();
      }

      feeds[0].add(const DecodedProxiesReset(_ThrowingProxyGroupsDto()));
      await waitUntil(() => watchCalls == 2);
      expect(watchCalls, 2);

      feeds[1].add(DecodedProxiesReset(_proxyListing('Recovered')));
      await waitUntil(
        () => container.read(groupsProvider).firstOrNull?.name == 'Recovered',
      );
      expect(watchCalls, 2);

      feeds[1].add(const DecodedProxiesReset(_ThrowingProxyGroupsDto()));
      await waitUntil(() => watchCalls == 3);
      expect(watchCalls, 3);

      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets(
    'a synchronous error when reopening proxy.watch is logged without retrying',
    (tester) async {
      final harness = _harness();
      var watchCalls = 0;
      final firstFeed = StreamController<ProxyUpdate>.broadcast();
      addTearDown(firstFeed.close);
      when(() => harness.mocks.api.watchProxies()).thenAnswer((_) {
        watchCalls++;
        if (watchCalls == 1) {
          return firstFeed.stream;
        }
        throw StateError('reopen threw');
      });

      await _pumpConnected(
        tester,
        harness,
        overrides: [profilesProvider.overrideWith(TestProfiles.new)],
      );

      final logs = <String>[];
      final previousPrint = debugPrint;
      debugPrint = (message, {wrapWidth}) => logs.add(message ?? '');
      addTearDown(() => debugPrint = previousPrint);

      firstFeed.add(const DecodedProxiesReset(_ThrowingProxyGroupsDto()));
      await tester.runAsync(() async {
        final deadline = DateTime.now().add(const Duration(seconds: 3));
        while (watchCalls < 2 && DateTime.now().isBefore(deadline)) {
          await tester.pump();
          await Future<void>.delayed(const Duration(milliseconds: 5));
        }
        await tester.pump();
        await Future<void>.delayed(const Duration(milliseconds: 50));
      });
      await tester.pump();
      expect(watchCalls, 2);
      expect(tester.takeException(), isNull);
      expect(
        logs,
        contains(
          contains('proxies feed reopen failed: Bad state: reopen threw'),
        ),
      );

      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  group('config warnings', () {
    ResourceUpdateEvent event(
      String name, {
      ResourceKind kind = ResourceKind.proxyProvider,
      ResourcePhase phase = ResourcePhase.updated,
    }) => ResourceUpdateEvent(kind: kind, name: name, phase: phase);

    Future<(_Harness, ProviderContainer)> connected(WidgetTester tester) async {
      final harness = _harness();
      final container = await _pumpConnected(tester, harness);
      when(() => harness.mocks.api.provider(any())).thenAnswer(
        (_) async => const ProviderInfo(
          name: 'sub',
          type: ProviderKindDto.proxy,
          vehicleType: 'HTTP',
          count: 1,
          path: '',
          updatedAt: 0,
        ),
      );
      when(() => harness.mocks.api.lastWarnings()).thenAnswer(
        (_) async => const [
          WarningInfo(
            level: 'warning',
            path: 'proxy-providers.sub[0]',
            message: 'x',
          ),
        ],
      );
      clearInteractions(harness.mocks.api);
      return (harness, container);
    }

    testWidgets('are read again once after the proxy providers that loaded '
        'together', (tester) async {
      final (harness, container) = await connected(tester);

      for (final name in ['sub', 'other']) {
        harness.feeds.events.add([event(name)]);
        await tester.pump(const Duration(milliseconds: 100));
      }
      await tester.pump(const Duration(seconds: 1));

      verify(() => harness.mocks.api.lastWarnings()).called(1);
      expect(
        container.read(configWarningsStateProvider).single.path,
        'proxy-providers.sub[0]',
      );

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('are not read for an event that changed no proxy node', (
      tester,
    ) async {
      final (harness, _) = await connected(tester);

      harness.feeds.events.add([
        event('sub', phase: ResourcePhase.updating),
        event('sub', phase: ResourcePhase.unchanged),
        event('sub', phase: ResourcePhase.failed),
        event('rules', kind: ResourceKind.ruleProvider),
      ]);
      await tester.pump();
      await tester.pump(const Duration(seconds: 1));

      verifyNever(() => harness.mocks.api.lastWarnings());

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('are read again when events were lost', (tester) async {
      final (harness, container) = await connected(tester);

      harness.feeds.events.add(const [EventsResynced()]);
      await tester.pump();
      await tester.pump(const Duration(seconds: 1));

      verify(() => harness.mocks.api.lastWarnings()).called(1);
      expect(container.read(configWarningsStateProvider), isNotEmpty);

      await tester.pumpWidget(const SizedBox.shrink());
    });
  });

  testWidgets('a loaded provider event refreshes that provider', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    ExternalProvider provider(int count) => ExternalProvider(
      name: 'sub',
      type: 'Proxy',
      count: count,
      vehicleType: 'HTTP',
      updateAt: DateTime.fromMillisecondsSinceEpoch(0),
    );
    container.read(providersProvider.notifier).value = [provider(1)];
    when(() => harness.mocks.api.provider('sub')).thenAnswer(
      (_) async => const ProviderInfo(
        name: 'sub',
        type: ProviderKindDto.proxy,
        vehicleType: 'HTTP',
        count: 5,
        path: '',
        updatedAt: 0,
      ),
    );

    harness.feeds.events.add(const [
      ResourceUpdateEvent(
        kind: ResourceKind.proxyProvider,
        name: 'sub',
        phase: ResourcePhase.updated,
      ),
    ]);
    await tester.pump();
    await tester.pump();

    expect(container.read(providersProvider).single.count, 5);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a dashboard pick and mode reach the app, and the host\'s '
      'own changes are not applied twice', (tester) async {
    final harness = _harness();
    final setupAction = _ApplyRecordingSetupAction();
    final profile = Profile.normal(
      label: 'p',
    ).copyWith(selectedMap: const {'G': 'A', 'F': 'dead'});
    when(
      () => harness.mocks.api.general(),
    ).thenAnswer((_) async => generalState(1, selections: {'G': 'A'}));
    final container = await _pumpConnected(
      tester,
      harness,
      overrides: [
        setupActionProvider.overrideWith(() => setupAction),
        profilesProvider.overrideWith(() => TestProfiles([profile])),
        currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
      ],
    );
    await tester.pump();

    harness.feeds.events.add([
      const StateChangedEvent(
        seq: 2,
        origin: ChangeOrigin.controller,
        change: SelectedChange(group: 'G', proxy: 'B'),
      ),
      const StateChangedEvent(
        seq: 3,
        origin: ChangeOrigin.core,
        change: SelectedChange(group: 'F', proxy: ''),
      ),
      StateChangedEvent(
        seq: 4,
        origin: ChangeOrigin.controller,
        change: generalState(4, general: generalSettings(mode: 'global')),
      ),
      const StateChangedEvent(
        seq: 5,
        origin: ChangeOrigin.host,
        change: SelectedChange(group: 'G', proxy: 'C'),
      ),
    ]);
    await tester.pump();

    expect(container.read(currentProfileProvider)?.selectedMap, {'G': 'B'});
    expect(container.read(patchClashConfigProvider).mode, Mode.global);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  group('general settings a dashboard changes', () {
    late _Harness harness;
    late List<ConfigPatch> patches;

    Future<ProviderContainer> connected(WidgetTester tester) async {
      globalState.packageInfo = PackageInfo(
        appName: 'FlClash',
        packageName: 'com.follow.clash',
        version: '0.0.0',
        buildNumber: '1',
      );
      harness = _harness();
      patches = [];
      registerFallbackValue(const ConfigPatch());
      when(() => harness.mocks.api.general()).thenAnswer(
        (_) async => generalState(1, general: generalSettings(mixedPort: 7890)),
      );
      when(() => harness.mocks.api.patchConfig(any())).thenAnswer((call) async {
        patches.add(call.positionalArguments.single as ConfigPatch);
        return 9;
      });
      final container = await _pumpConnected(
        tester,
        harness,
        overrides: [initProvider.overrideWithBuild((_, _) => true)],
      );
      globalState.container = container;
      await tester.pump();
      addTearDown(() => debouncer.cancel(FunctionTag.updateConfig));
      return container;
    }

    void dashboard(int seq, GeneralSettings general) =>
        harness.feeds.events.add([
          StateChangedEvent(
            seq: seq,
            origin: ChangeOrigin.controller,
            change: generalState(seq, general: general),
          ),
        ]);

    Future<void> pastDebounce(WidgetTester tester) async {
      await tester.pump(const Duration(milliseconds: 700));
      await tester.runAsync(() => Future<void>.delayed(Duration.zero));
      await tester.pump();
    }

    testWidgets('two in a row are both kept and none is sent back', (
      tester,
    ) async {
      final container = await connected(tester);

      dashboard(2, generalSettings(mode: 'global'));
      await tester.pump(const Duration(milliseconds: 200));
      expect(container.read(patchClashConfigProvider).mode, Mode.global);
      dashboard(3, generalSettings(mode: 'global', logLevel: 'info'));
      await pastDebounce(tester);

      final kept = container.read(patchClashConfigProvider);
      expect((kept.mode, kept.logLevel), (Mode.global, LogLevel.info));
      expect(patches, isEmpty);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('an edit made here after one is still sent', (tester) async {
      final container = await connected(tester);

      dashboard(2, generalSettings(mode: 'global'));
      await tester.pump();
      container
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith(allowLan: true));
      await pastDebounce(tester);

      expect(patches.map((patch) => (patch.mode, patch.allowLan)), [
        ('global', true),
      ]);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('an edit made here in the same frame as one is still sent', (
      tester,
    ) async {
      final container = await connected(tester);

      container
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith(geoUpdateInterval: 12));
      dashboard(2, generalSettings(mode: 'global'));
      await pastDebounce(tester);

      expect(patches.map((patch) => (patch.mode, patch.geoUpdateInterval)), [
        ('global', 12),
      ]);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('a mixed port of 0 is still set back in the Core', (
      tester,
    ) async {
      final container = await connected(tester);

      dashboard(2, generalSettings(mode: 'global', mixedPort: 0));
      await pastDebounce(tester);

      expect(container.read(patchClashConfigProvider).mode, Mode.global);
      expect(patches.map((patch) => (patch.mode, patch.mixedPort)), [
        ('global', 7890),
      ]);

      await tester.pumpWidget(const SizedBox.shrink());
    });
  });

  testWidgets('a resynced event reads the providers again', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    when(() => harness.mocks.api.providers()).thenAnswer(
      (_) async => const [
        ProviderInfo(
          name: 'rules',
          type: ProviderKindDto.rule,
          vehicleType: 'File',
          count: 3,
          path: '',
        ),
      ],
    );

    harness.feeds.events.add(const [EventsResynced()]);
    await tester.pump();
    await tester.pump();

    expect(container.read(providersProvider).map((item) => item.name), [
      'rules',
    ]);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a dialer loop event surfaces the proxy name', (tester) async {
    final harness = _harness();
    await _pumpConnected(tester, harness);

    harness.feeds.events.add(const [DialerLoopEvent('loop-node')]);
    await tester.pump();
    await tester.pump();

    expect(
      find.text(currentAppLocalizations.dialerProxyLoopStopped('loop-node')),
      findsOneWidget,
    );

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 3));
  });

  testWidgets('services that did not start are kept until they start', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    const fault = ServiceFault(
      service: FaultService.mixed,
      address: '127.0.0.1:7890',
      reason: FaultReason.addressInUse,
      message: 'address in use',
    );

    harness.feeds.engine.add(
      const EngineStatus(state: EngineState.running, faults: [fault]),
    );
    await tester.pump();
    expect(container.read(serviceFaultsProvider), [fault]);

    harness.feeds.engine.add(const EngineStatus(state: EngineState.running));
    await tester.pump();
    expect(container.read(serviceFaultsProvider), isEmpty);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a TUN that does not start stays off for the run, reported '
      'once, and keeps the tun setting', (tester) async {
    final harness = _harness();
    final setupAction = _ApplyRecordingSetupAction();
    final container = await _pumpConnected(
      tester,
      harness,
      overrides: [setupActionProvider.overrideWith(() => setupAction)],
    );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith.tun(enable: true));
    await tester.pump();
    final updatesBefore = setupAction.updates;
    const failed = EngineStatus(
      state: EngineState.running,
      faults: [
        ServiceFault(
          service: FaultService.tun,
          reason: FaultReason.other,
          message: 'Start TUN listening error: no device',
        ),
      ],
    );
    final banner = find.text(
      '${currentAppLocalizations.tunStartFailed}\n'
      'Start TUN listening error: no device',
    );

    harness.feeds.engine
      ..add(failed)
      ..add(failed)
      ..add(const EngineStatus(state: EngineState.running))
      ..add(failed);
    await tester.pump();
    await tester.pump();

    expect(container.read(patchClashConfigProvider).tun.enable, isTrue);
    expect(container.read(tunAuthorizationStateProvider), isA<TunDisabled>());
    expect(container.read(updateParamsProvider).tun?.enable, isFalse);
    expect(setupAction.updates, updatesBefore + 1);
    expect(container.read(serviceFaultsProvider), failed.faults);
    expect(banner, findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 10));
  });

  test('a script notification links only to a web address', () {
    expect(httpUri('https://a.test/x'), Uri.parse('https://a.test/x'));
    expect(httpUri(''), isNull);
    expect(httpUri('file:///etc/hosts'), isNull);
    expect(httpUri('clash://install-config?url=x'), isNull);
    expect(httpUri('http://[::1'), isNull);
    expect(httpUri('https:///no-host'), isNull);
  });

  testWidgets('a burst of script notifications shows its first alone', (
    tester,
  ) async {
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    final harness = _harness();
    await _pumpConnected(tester, harness);
    String shown(String title) =>
        currentAppLocalizations.scriptNotification('sign', title);

    harness.feeds.events.add(const [
      ScriptNotificationEvent(script: 'sign', title: 'one'),
      ScriptNotificationEvent(script: 'sign', title: 'two'),
    ]);
    await tester.pump();
    await tester.pump();

    expect(find.text(shown('one')), findsOneWidget);

    await tester.pump(const Duration(seconds: 4));
    await tester.pump(const Duration(seconds: 1));
    expect(find.text(shown('two')), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 10));
  });

  testWidgets('geo events are forwarded to the geo resource action', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    final key = GeoResource.MMDB.updatingKey;
    final subscription = container.listen<bool>(
      isUpdatingProvider(key),
      (_, _) {},
    );
    addTearDown(subscription.close);

    harness.feeds.events.add(const [
      ResourceUpdateEvent(
        kind: ResourceKind.geo,
        name: 'MMDB',
        phase: ResourcePhase.updating,
      ),
    ]);
    await tester.pump();

    expect(container.read(isUpdatingProvider(key)), isTrue);

    harness.feeds.events.add(const [
      ResourceUpdateEvent(
        kind: ResourceKind.geo,
        name: 'MMDB',
        phase: ResourcePhase.failed,
        error: 'background failure',
      ),
    ]);
    await tester.pump();

    expect(container.read(isUpdatingProvider(key)), isFalse);
    expect(find.text('background failure'), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  for (final asks in [false, true]) {
    testWidgets('a module read after a failure re-applies unless it now asks '
        'for consent, asks: $asks', (tester) async {
      final setup = _ApplyRecordingSetupAction();
      var fails = true;
      final container = await _pumpConnected(
        tester,
        _harness(),
        overrides: [
          setupActionProvider.overrideWith(() => setup),
          mitmModulesProvider.overrideWithBuild(
            (_, _) => Stream.value([
              MitmModule(id: 7, name: 'M', lastUpdateTime: DateTime(2026)),
            ]),
          ),
          mitmModuleContentProvider(7).overrideWithBuild((ref, _) async {
            if (fails) throw StateError('busy');
            return moduleDetails('', moduleRead(asksConsent: asks));
          }),
        ],
      );
      container.read(patchClashConfigProvider.notifier).value =
          const PatchClashConfig(mitm: Mitm(enable: true));
      await tester.pumpAndSettle();
      expect(await container.read(enabledMitmModulesProvider.future), isEmpty);
      final before = setup.applies;

      fails = false;
      container.invalidate(mitmModuleContentProvider(7));
      await tester.pumpAndSettle();

      expect(setup.applies - before, asks ? 0 : 1);

      await tester.pumpWidget(const SizedBox.shrink());
    });
  }

  testWidgets('a module is read again once the Core stores its files', (
    tester,
  ) async {
    final harness = _harness();
    var reads = 0;
    final container = await _pumpConnected(
      tester,
      harness,
      overrides: [
        mitmModuleContentProvider(7).overrideWithBuild((ref, _) async {
          reads++;
          return null;
        }),
      ],
    );
    final subscription = container.listen(
      mitmModuleContentProvider(7),
      (_, _) {},
    );
    addTearDown(subscription.close);
    await tester.pump();
    expect(reads, 1);

    for (final phase in [ResourcePhase.updating, ResourcePhase.unchanged]) {
      harness.feeds.events.add([
        ResourceUpdateEvent(
          kind: ResourceKind.mitmModule,
          name: '7',
          phase: phase,
        ),
      ]);
      await tester.pump();
      await tester.pump();
    }
    expect(reads, 1);

    harness.feeds.events.add(const [
      ResourceUpdateEvent(
        kind: ResourceKind.mitmModule,
        name: '7',
        phase: ResourcePhase.updated,
      ),
    ]);
    await tester.pump();
    await tester.pump();
    expect(reads, 2);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a geo update whose end the events lost stops showing as '
      'updating', (tester) async {
    final harness = _harness();
    final container = await _pumpConnected(
      tester,
      harness,
      overrides: [
        proxiesActionProvider.overrideWith(_RecordingProxiesAction.new),
      ],
    );
    final key = GeoResource.MMDB.updatingKey;
    final subscription = container.listen<bool>(
      isUpdatingProvider(key),
      (_, _) {},
    );
    addTearDown(subscription.close);
    when(() => harness.mocks.api.providers()).thenAnswer((_) async => const []);

    harness.feeds.events.add(const [
      ResourceUpdateEvent(
        kind: ResourceKind.geo,
        name: 'MMDB',
        phase: ResourcePhase.updating,
      ),
    ]);
    await tester.pump();
    expect(container.read(isUpdatingProvider(key)), isTrue);

    harness.feeds.events.add(const [EventsResynced()]);
    await tester.pump();
    await tester.pump();

    expect(container.read(isUpdatingProvider(key)), isFalse);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('non-geo Core errors retain global notifications', (
    tester,
  ) async {
    final harness = _harness();
    final container = await _pumpConnected(tester, harness);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(openLogs: true));
    await tester.pump();

    harness.feeds.logs.add(const [
      LogEntry(level: 'error', time: 1, text: 'core failure'),
    ]);
    await tester.pump();
    await tester.pump();

    expect(find.text('core failure'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 3));
  });

  testWidgets(
    'applying the first batch import logs the active profile label once setup starts',
    (tester) async {
      globalState.packageInfo = PackageInfo(
        appName: 'FlClash',
        packageName: 'com.follow.clash',
        version: '0.0.0',
        buildNumber: '1',
      );
      const links = ['vless://id@a.test:443', 'trojan://pass@b.test:443'];
      const name = 'https://user:pass@a.test/sub?token=private-value';
      final harness = _harness();
      _endProxyWatch(harness);
      final api = harness.mocks.api;
      when(() => api.decodeLinks(links)).thenAnswer(
        (_) async => [
          [
            {'name': name, 'type': 'vless', 'server': 'a.test'},
          ],
          [
            {'name': 'B', 'type': 'trojan', 'server': 'b.test'},
          ],
        ],
      );
      when(
        () => api.checkFile(),
      ).thenAnswer((_) async => const ProfilePreview());
      when(
        () => api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer(
        (_) async => const ProfilePreview(
          proxies: [
            OutboundRef(name: name, type: 'vless'),
            OutboundRef(name: 'B', type: 'trojan'),
          ],
          digest: 'imported',
        ),
      );
      var setupCalls = 0;
      when(() => _applied(api)).thenAnswer((_) async {
        setupCalls++;
        return const ConfigApplyResult();
      });
      final container = await _pumpCoreManager(
        tester,
        harness.mocks.controller,
        overrides: [
          initProvider.overrideWithBuild((_, _) => true),
          profilesProvider.overrideWith(TestProfiles.new),
          currentProfileIdProvider.overrideWithBuild((_, _) => null),
          setupStateProvider.overrideWith(
            (_, id) => _nullProfileSetupState.copyWith(profileId: id),
          ),
        ],
      );
      final previous = debugPrint;
      final attached = globalState.isAttach;
      addTearDown(() {
        debugPrint = previous;
        globalState.isAttach = attached;
      });
      final logs = <String>[];
      debugPrint = (message, {wrapWidth}) => logs.add(message ?? '');
      globalState.container = container;
      globalState.isAttach = true;
      logPort = globalState.addLog;
      addTearDown(() => logPort = null);
      await tester.runAsync(
        () => container
            .read(profilesActionProvider.notifier)
            .addProfilesFromLinks(links),
      );
      await _waitForSetupToSettle(tester, () => setupCalls > 0);

      final profile = container.read(profilesProvider).single;
      expect(profile.realLabel, contains(name));
      expect(container.read(currentProfileIdProvider), profile.id);
      expect(setupCalls, 1);
      logs.addAll(container.read(logsProvider).list.map((log) => log.payload));
      expect(logs, contains('[APP] setup ===> ${profile.realLabel}'));
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  group('profile switch failure', () {
    // A dashboard's `mixed-port: 0` over the settings these tests keep.
    final portZero = generalSettings(
      mixedPort: 0,
      mode: 'global',
      allowLan: true,
    );
    late Profile previous;
    late Profile next;
    List<Override> profileOverrides() => [
      initProvider.overrideWithBuild((_, _) => true),
      profilesProvider.overrideWith(() => TestProfiles([previous, next])),
      currentProfileIdProvider.overrideWithBuild((_, _) => previous.id),
      setupStateProvider.overrideWith((_, _) => _nullProfileSetupState),
    ];

    setUp(() {
      previous = Profile.normal(label: 'previous');
      next = Profile.normal(label: 'next');
    });

    testWidgets('keeps the selected profile when Core rejects it', (
      tester,
    ) async {
      final harness = _harness();
      var setupCalls = 0;
      when(() => _applied(harness.mocks.api)).thenAnswer((_) async {
        setupCalls++;
        throw CoreMethodException.fromError({
          'message': 'rejected',
          'data': {
            'kind': 'rejected',
            'issues': [
              {'message': 'rejected'},
            ],
            'fellBack': true,
          },
        });
      });
      final container = await _pumpCoreManager(
        tester,
        harness.mocks.controller,
        overrides: profileOverrides(),
      );
      globalState.container = container;

      container.read(currentProfileIdProvider.notifier).value = next.id;
      await _waitForSetupToSettle(tester, () => setupCalls >= 1);

      expect(container.read(currentProfileIdProvider), next.id);
      expect(setupCalls, 1);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('rapid A -> B -> C settles on C even when both are rejected', (
      tester,
    ) async {
      final harness = _harness();
      var setupCalls = 0;
      when(() => _applied(harness.mocks.api)).thenAnswer((_) async {
        setupCalls++;
        throw CoreMethodException.fromError({
          'message': 'rejected',
          'data': {
            'kind': 'rejected',
            'issues': [
              {'message': 'rejected'},
            ],
            'fellBack': true,
          },
        });
      });
      final a = Profile.normal(label: 'a');
      final b = Profile.normal(label: 'b');
      final c = Profile.normal(label: 'c');
      final container = await _pumpCoreManager(
        tester,
        harness.mocks.controller,
        overrides: [
          initProvider.overrideWithBuild((_, _) => true),
          profilesProvider.overrideWith(() => TestProfiles([a, b, c])),
          currentProfileIdProvider.overrideWithBuild((_, _) => a.id),
          setupStateProvider.overrideWith((_, _) => _nullProfileSetupState),
        ],
      );
      globalState.container = container;

      container.read(currentProfileIdProvider.notifier).value = b.id;
      container.read(currentProfileIdProvider.notifier).value = c.id;
      await _waitForSetupToSettle(tester, () => setupCalls >= 2);

      expect(container.read(currentProfileIdProvider), c.id);
      expect(setupCalls, 2);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets(
      'a missing profile id recovers to a fallback without looping when '
      'the fallback is also rejected',
      (tester) async {
        final harness = _harness();
        var setupCalls = 0;
        when(() => _applied(harness.mocks.api)).thenAnswer((_) async {
          setupCalls++;
          throw CoreMethodException.fromError({
            'message': 'rejected',
            'data': {
              'kind': 'rejected',
              'issues': [
                {'message': 'rejected'},
              ],
              'fellBack': true,
            },
          });
        });
        const missingId = -1;
        final container = await _pumpCoreManager(
          tester,
          harness.mocks.controller,
          overrides: [
            initProvider.overrideWithBuild((_, _) => true),
            profilesProvider.overrideWith(() => TestProfiles([previous])),
            currentProfileIdProvider.overrideWithBuild((_, _) => null),
            setupStateProvider.overrideWith((_, _) => _nullProfileSetupState),
          ],
        );
        globalState.container = container;

        container.read(currentProfileIdProvider.notifier).value = missingId;
        await _waitForSetupToSettle(
          tester,
          () => container.read(currentProfileIdProvider) == previous.id,
        );

        expect(setupCalls, lessThanOrEqualTo(3));
        expect(container.read(currentProfileIdProvider), previous.id);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'a rejected apply takes neither the fallback\'s general state nor a '
      'change of it, and a controller 0 warns once a profile applies',
      (tester) async {
        globalState.packageInfo = PackageInfo(
          appName: 'FlClash',
          packageName: 'com.follow.clash',
          version: '0.0.0',
          buildNumber: '1',
        );
        final harness = _harness();
        _endProxyWatch(harness);
        var rejecting = true;
        var generalCalls = 0;
        var initialSync = true;
        when(() => harness.mocks.api.general()).thenAnswer((_) async {
          generalCalls++;
          if (initialSync) {
            initialSync = false;
            return generalState(
              1,
              general: generalSettings(
                mixedPort: 7890,
                mode: 'global',
                allowLan: true,
              ),
            );
          }
          return rejecting
              ? generalState(
                  2,
                  general: generalSettings(
                    mixedPort: 0,
                    mode: 'rule',
                    allowLan: false,
                  ),
                )
              : generalState(
                  3,
                  general: generalSettings(
                    mixedPort: 7890,
                    mode: 'global',
                    allowLan: true,
                  ),
                );
        });
        when(() => _applied(harness.mocks.api)).thenAnswer((_) async {
          if (rejecting) {
            throw CoreMethodException.fromError({
              'message': 'rules[0] error: proxy [Missing] not found',
              'data': {
                'kind': 'rejected',
                'issues': [
                  {'message': 'rules[0] error: proxy [Missing] not found'},
                ],
                'fellBack': true,
              },
            });
          }
          return const ConfigApplyResult();
        });
        when(
          () => harness.mocks.api.lastWarnings(),
        ).thenAnswer((_) async => const []);
        when(
          () => harness.mocks.api.providers(),
        ).thenAnswer((_) async => const []);
        when(
          () => harness.mocks.api.patchConfig(any()),
        ).thenAnswer((_) async => 4);
        final container = await _pumpConnected(
          tester,
          harness,
          overrides: [
            ...profileOverrides(),
            patchClashConfigProvider.overrideWithBuild(
              (_, _) => const PatchClashConfig(
                mixedPort: 7890,
                mode: Mode.global,
                allowLan: true,
              ),
            ),
          ],
        );
        globalState.container = container;
        await tester.pump();
        generalCalls = 0;

        final banners = <String>[];
        final print = debugPrint;
        debugPrint = (message, {wrapWidth}) => banners.add(message ?? '');
        addTearDown(() => debugPrint = print);

        expect(
          await tester.runAsync(
            () => container
                .read(setupActionProvider.notifier)
                .applyProfile(force: true, silence: true),
          ),
          isFalse,
        );
        await tester.pump();

        expect(generalCalls, 0);
        expect(
          banners,
          contains('[APP] banner: rules[0] error: proxy [Missing] not found'),
        );
        expect(
          banners.where((line) => line.contains('mixed port cannot be 0')),
          isEmpty,
        );
        final kept = container.read(patchClashConfigProvider);
        expect(kept.mixedPort, 7890);
        expect(kept.mode, Mode.global);
        expect(kept.allowLan, isTrue);

        harness.feeds.events.add(const [EventsResynced()]);
        await tester.pump();
        expect(generalCalls, 0);

        harness.feeds.events.add([
          StateChangedEvent(
            seq: 2,
            origin: ChangeOrigin.controller,
            change: generalState(2, general: portZero),
          ),
        ]);
        await tester.pump();
        expect(
          banners.where((line) => line.contains('mixed port cannot be 0')),
          isEmpty,
        );
        expect(container.read(patchClashConfigProvider).mixedPort, 7890);

        banners.clear();
        rejecting = false;
        expect(
          await tester.runAsync(
            () => container
                .read(setupActionProvider.notifier)
                .applyProfile(force: true, silence: true),
          ),
          isTrue,
        );
        await tester.pump();
        expect(generalCalls, 1);

        harness.feeds.events.add([
          StateChangedEvent(
            seq: 4,
            origin: ChangeOrigin.controller,
            change: generalState(4, general: portZero),
          ),
        ]);
        await tester.pump();
        expect(
          banners,
          contains(
            '[APP] banner: The mixed port cannot be 0, so it was set back to 7890',
          ),
        );
        debouncer.cancel(FunctionTag.updateConfig);
        debouncer.cancel(FunctionTag.updateGroups);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'reconnecting to a Core running a rejected fallback skips fallback '
      'general state and mixed port 0 warning',
      (tester) async {
        final harness = _harness();
        var generalCalls = 0;
        when(() => harness.mocks.api.general()).thenAnswer((_) async {
          generalCalls++;
          return generalState(
            5,
            general: generalSettings(
              mixedPort: 0,
              mode: 'rule',
              allowLan: false,
            ),
            fellBack: true,
          );
        });
        when(
          () => harness.mocks.api.providers(),
        ).thenAnswer((_) async => const []);
        when(
          () => harness.mocks.api.patchConfig(any()),
        ).thenAnswer((_) async => 7);

        final banners = <String>[];
        final print = debugPrint;
        debugPrint = (message, {wrapWidth}) => banners.add(message ?? '');
        addTearDown(() => debugPrint = print);

        final container = await _pumpConnected(
          tester,
          harness,
          overrides: [
            ...profileOverrides(),
            patchClashConfigProvider.overrideWithBuild(
              (_, _) => const PatchClashConfig(
                mixedPort: 7890,
                mode: Mode.global,
                allowLan: true,
              ),
            ),
          ],
        );
        globalState.container = container;
        await tester.pump();

        expect(generalCalls, 1);
        expect(container.read(coreStateSyncProvider).rejected, isTrue);
        expect(
          banners.where((line) => line.contains('mixed port cannot be 0')),
          isEmpty,
        );
        final kept = container.read(patchClashConfigProvider);
        expect(kept.mixedPort, 7890);
        expect(kept.mode, Mode.global);
        expect(kept.allowLan, isTrue);

        harness.feeds.events.add(const [EventsResynced()]);
        await tester.pump();
        expect(generalCalls, 1);

        harness.feeds.events.add([
          StateChangedEvent(
            seq: 6,
            origin: ChangeOrigin.controller,
            change: generalState(6, general: portZero),
          ),
        ]);
        await tester.pump();
        expect(
          banners.where((line) => line.contains('mixed port cannot be 0')),
          isEmpty,
        );
        expect(container.read(patchClashConfigProvider).mixedPort, 7890);
        debouncer.cancel(FunctionTag.updateConfig);
        debouncer.cancel(FunctionTag.updateGroups);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'reconnecting to a Core running an empty config after a profile build '
      'failure skips fallback general state and mixed port 0 warning',
      (tester) async {
        globalState.packageInfo = PackageInfo(
          appName: 'FlClash',
          packageName: 'com.follow.clash',
          version: '0.0.0',
          buildNumber: '1',
        );
        await tester.runAsync(() => mockPreferences());
        addTearDown(() => mockPreferences());

        final broken = Profile.normal(label: 'broken');
        final firstHarness = _harness();
        _endProxyWatch(firstHarness);
        when(
          () => firstHarness.mocks.api.previewProfile(
            any(),
            document: any(named: 'document'),
          ),
        ).thenThrow(Exception('script threw'));
        when(
          () => _applied(firstHarness.mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult());
        final firstContainer = await _pumpConnected(
          tester,
          firstHarness,
          overrides: [
            initProvider.overrideWithBuild((_, _) => true),
            profilesProvider.overrideWith(() => TestProfiles([broken])),
            currentProfileIdProvider.overrideWithBuild((_, _) => broken.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  _nullProfileSetupState.copyWith(profileId: profileId),
            ),
            patchClashConfigProvider.overrideWithBuild(
              (_, _) => const PatchClashConfig(
                mixedPort: 7890,
                mode: Mode.global,
                allowLan: true,
              ),
            ),
          ],
        );
        globalState.container = firstContainer;
        await tester.pump();

        expect(
          await tester.runAsync(
            () => firstContainer
                .read(setupActionProvider.notifier)
                .applyProfile(force: true, silence: true),
          ),
          isFalse,
        );
        await tester.pump();
        await tester.pumpWidget(const SizedBox.shrink());

        final secondHarness = _harness();
        _endProxyWatch(secondHarness);
        var generalCalls = 0;
        when(() => secondHarness.mocks.api.general()).thenAnswer((_) async {
          generalCalls++;
          return generalState(
            5,
            general: generalSettings(
              mixedPort: 0,
              mode: 'rule',
              allowLan: false,
            ),
            fellBack: true,
          );
        });
        when(
          () => secondHarness.mocks.api.patchConfig(any()),
        ).thenAnswer((_) async => 7);

        final banners = <String>[];
        final print = debugPrint;
        debugPrint = (message, {wrapWidth}) => banners.add(message ?? '');
        addTearDown(() => debugPrint = print);

        final secondContainer = await _pumpConnected(
          tester,
          secondHarness,
          overrides: [
            initProvider.overrideWithBuild((_, _) => true),
            profilesProvider.overrideWith(() => TestProfiles([broken])),
            currentProfileIdProvider.overrideWithBuild((_, _) => broken.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  _nullProfileSetupState.copyWith(profileId: profileId),
            ),
            patchClashConfigProvider.overrideWithBuild(
              (_, _) => const PatchClashConfig(
                mixedPort: 7890,
                mode: Mode.global,
                allowLan: true,
              ),
            ),
          ],
        );
        globalState.container = secondContainer;
        await tester.pump();

        expect(generalCalls, 1);
        expect(secondContainer.read(coreStateSyncProvider).rejected, isTrue);
        expect(
          banners.where((line) => line.contains('mixed port cannot be 0')),
          isEmpty,
        );
        final kept = secondContainer.read(patchClashConfigProvider);
        expect(kept.mixedPort, 7890);
        expect(kept.mode, Mode.global);
        expect(kept.allowLan, isTrue);

        secondHarness.feeds.events.add(const [EventsResynced()]);
        await tester.pump();
        expect(generalCalls, 1);

        secondHarness.feeds.events.add([
          StateChangedEvent(
            seq: 6,
            origin: ChangeOrigin.controller,
            change: generalState(6, general: portZero),
          ),
        ]);
        await tester.pump();
        expect(
          banners.where((line) => line.contains('mixed port cannot be 0')),
          isEmpty,
        );

        when(
          () => secondHarness.mocks.api.previewProfile(
            any(),
            document: any(named: 'document'),
          ),
        ).thenAnswer((_) async => const ProfilePreview(digest: 'fixed'));
        when(
          () => _applied(secondHarness.mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult());
        when(() => secondHarness.mocks.api.general()).thenAnswer((_) async {
          generalCalls++;
          return generalState(
            8,
            general: generalSettings(
              mixedPort: 7890,
              mode: 'rule',
              allowLan: false,
            ),
          );
        });
        expect(
          await tester.runAsync(
            () => secondContainer
                .read(setupActionProvider.notifier)
                .applyProfile(force: true, silence: true),
          ),
          isTrue,
        );
        await tester.pump();
        expect(generalCalls, 2);
        expect(secondContainer.read(coreStateSyncProvider).rejected, isFalse);
        debouncer.cancel(FunctionTag.updateConfig);
        debouncer.cancel(FunctionTag.updateGroups);
        await tester.pumpWidget(const SizedBox.shrink());

        final thirdHarness = _harness();
        when(() => thirdHarness.mocks.api.general()).thenAnswer(
          (_) async => generalState(
            9,
            general: generalSettings(
              mixedPort: 7890,
              mode: 'rule',
              allowLan: false,
            ),
          ),
        );
        final thirdContainer = await _pumpConnected(
          tester,
          thirdHarness,
          overrides: [
            patchClashConfigProvider.overrideWithBuild(
              (_, _) => const PatchClashConfig(
                mixedPort: 7890,
                mode: Mode.global,
                allowLan: true,
              ),
            ),
          ],
        );
        globalState.container = thirdContainer;
        await tester.pump();

        expect(thirdContainer.read(coreStateSyncProvider).rejected, isFalse);
        expect(thirdContainer.read(patchClashConfigProvider).mode, Mode.rule);
        expect(thirdContainer.read(patchClashConfigProvider).allowLan, isFalse);
        debouncer.cancel(FunctionTag.updateConfig);
        debouncer.cancel(FunctionTag.updateGroups);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );
  });
}
