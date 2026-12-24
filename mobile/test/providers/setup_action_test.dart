import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/api/channels/ffi_channel.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/database/database.dart' as db;
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/manager/android_manager.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/http.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:fl_clash/providers/tailnet.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart'
    show UncontrolledProviderScope;
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:path/path.dart' show join;
import 'package:riverpod/misc.dart' show Override, ProviderException;
import 'package:riverpod/riverpod.dart';
import 'package:yaml/yaml.dart';

import '../core/api/fake_concord_library.dart';
import '../core/desktop/fakes.dart' show FakeProcessLease;
import '../helpers/app_paths.dart';
import '../helpers/core_compose.dart';
import '../helpers/core_mocks.dart';
import '../helpers/custom_profile_fakes.dart';
import '../helpers/database.dart';
import '../helpers/preferences.dart';
import '../helpers/test_database_providers.dart';
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';

// restoreFile checks the file system before it refreshes, so its
// failure tests need appPath to resolve to a real, writable directory.
class _Groups extends ProxyGroups {
  _Groups(this.groups);
  final List<ProxyGroup> groups;

  @override
  Stream<List<ProxyGroup>> build(int profileId) => Stream.value(groups);
}

class _ListenerHandoffFailureSetupAction extends SetupAction {
  final List<bool> coreRunningCalls = [];

  @override
  Future<void> setListening(bool running) async {
    coreRunningCalls.add(running);
    if (running) {
      throw StateError('listener handoff failed');
    }
  }
}

class _ListeningSetupAction extends SetupAction {
  final List<bool> listening = [];
  StateError? handoffFailure;

  @override
  Future<void> setListening(bool running) async {
    listening.add(running);
    if (handoffFailure case final failure? when running) throw failure;
  }
}

class _MessageFailureSetupAction extends SetupAction {
  final List<bool> coreRunningCalls = [];

  @override
  Future<void> setListening(bool running) async {
    coreRunningCalls.add(running);
  }
}

class _UnflooredDebounceSetupAction extends SetupAction {
  @override
  Duration get minApplyDebounce => Duration.zero;
}

class _CappedDebounceSetupAction extends _UnflooredDebounceSetupAction {
  @override
  Duration get maxApplyDebounce => const Duration(milliseconds: 300);
}

class TestCommonAction extends CommonAction {
  var trafficFeed = TrafficFeed.off;

  @override
  void setTrafficFeed(TrafficFeed feed) {
    trafficFeed = feed;
  }
}

class TestSetupAction extends SetupAction {
  final List<bool> coreRunningCalls = [];

  final List<Completer<void>> pendingCoreCalls = [];
  int trafficResets = 0;
  int applyProfileCalls = 0;
  final List<bool> appliedForce = [];
  Completer<void>? profileGate;
  Completer<void>? afterPreload;
  bool blockCoreCalls = false;
  Error? coreRunningError;
  Exception? coreRunningException;
  Error? applyError;
  final Set<bool> unansweredCoreCalls = {};
  int authorizeCalls = 0;
  AuthorizeCode authorizeResult = AuthorizeCode.none;
  bool desktop = true;
  DateTime? serviceStart;
  Completer<DateTime?>? serviceRead;

  @override
  bool get tunNeedsAuthorization => desktop;

  @override
  Future<int?> restoreService(bool autoRun) async {
    return (await (serviceRead?.future ?? Future.value(serviceStart)))
            ?.millisecondsSinceEpoch ??
        (autoRun ? 0 : null);
  }

  @override
  Duration get minApplyDebounce => const Duration(milliseconds: 100);

  @override
  Future<AuthorizeCode> authorizeCore() async {
    authorizeCalls++;
    return authorizeResult;
  }

  @override
  Future<void> setListening(bool running) async {
    coreRunningCalls.add(running);
    if (blockCoreCalls) {
      final gate = Completer<void>();
      pendingCoreCalls.add(gate);
      await gate.future;
    }
    final error = coreRunningError;
    if (error != null) {
      throw error;
    }
    final exception = coreRunningException;
    if (exception != null) {
      throw exception;
    }
    if (unansweredCoreCalls.contains(running)) {
      throw const CoreMethodException(code: 'core_unavailable', message: '');
    }
  }

  @override
  void resetCoreTraffic() => trafficResets++;

  @override
  Future<SetupResult> runSetup({
    bool silence = false,
    bool force = false,
    Future<void> Function()? preloadInvoke,
    CoreRestart? restart,
  }) async {
    applyProfileCalls++;
    appliedForce.add(force);
    if (profileGate case final gate?) {
      await gate.future;
    }
    if (applyError case final error?) {
      throw error;
    }
    await preloadInvoke?.call();
    if (afterPreload case final gate?) {
      afterPreload = null;
      await gate.future;
      return SetupResult.failed;
    }
    return SetupResult.applied;
  }
}

const defaultVpnOptions = VpnOptions(
  enable: true,
  port: 7890,
  ipv6: false,
  dnsHijacking: false,
  accessControlProps: AccessControlProps(),
  allowBypass: false,
  systemProxy: false,
  bypassDomain: [],
);

class _AdoptingListener with ServiceListener {
  final SetupAction setup;
  final List<bool> adoptions;

  _AdoptingListener(this.setup, this.adoptions);

  @override
  void onServiceStopped(int revision, [int? control]) {
    unawaited(
      setup.resetTrafficOnServiceStop(revision, control).then((adopted) {
        adoptions.add(adopted);
      }),
    );
  }
}

class _ScriptedGrantSetupAction extends SetupAction {
  final List<Future<AuthorizeCode> Function()> answers;
  int authorizeCalls = 0;
  bool helperGrants = false;

  _ScriptedGrantSetupAction(this.answers);

  @override
  bool get tunNeedsAuthorization => true;

  @override
  bool get helperGrantsTun => helperGrants;

  bool installed = false;
  DateTime? serviceStart;
  final coreRunningCalls = <bool>[];
  Exception? refusal;

  @override
  bool get helperInstalled => installed;

  @override
  Future<AuthorizeCode> authorizeCore() => answers[authorizeCalls++]();

  @override
  Future<int?> restoreService(bool autoRun) async =>
      serviceStart?.millisecondsSinceEpoch ?? (autoRun ? 0 : null);

  @override
  Future<void> setListening(bool running) async {
    coreRunningCalls.add(running);
    if (refusal case final refusal?) {
      throw refusal;
    }
    serviceStart = running ? DateTime.now() : null;
  }
}

class _StubLifecycleCoreAction extends CoreAction {
  int lifecycleRestarts = 0;
  Completer<void>? startGate;
  Completer<void>? restartGate;
  Completer<void>? initGate;
  CoreLifecycleOutcome outcome = CoreLifecycleOutcome.applied;
  Error? restartError;
  DesktopCoreSession? Function()? onRestart;
  int Function() submit = () => 1;

  @override
  Future<void> initCore() async => initGate?.future;

  @override
  Future<CoreLifecycleResult> startLifecycle() async {
    await startGate?.future;
    return CoreLifecycleResult(
      revision: 1,
      outcome: CoreLifecycleOutcome.applied,
      session: onRestart?.call(),
    );
  }

  @override
  Future<CoreLifecycleResult> restartLifecycle() async {
    lifecycleRestarts++;
    final issued = submit();
    final gate = restartGate;
    restartGate = null;
    await gate?.future;
    if (restartError case final error?) {
      throw error;
    }
    return CoreLifecycleResult(
      revision: issued,
      outcome: outcome,
      session: onRestart?.call(),
    );
  }
}

DesktopCoreSession _session(
  int launchEpoch, {
  CoreProcessOwner owner = CoreProcessOwner.direct,
  Object? helperDemand,
}) => DesktopCoreSession(
  sessionId: 'session-$launchEpoch',
  lease: FakeProcessLease(owner: owner, pid: launchEpoch),
  connectionGeneration: launchEpoch,
  launchEpoch: launchEpoch,
  helperDemand: helperDemand,
);

class _PortRepairSetupAction extends SetupAction {
  int repairs = 0;

  @override
  Future<void> updateConfigDebounce() async => repairs++;
}

ConfigInputs _inputs([
  PatchClashConfig patchConfig = const PatchClashConfig(),
]) => ConfigInputs(
  patchConfig: patchConfig,
  appendSystemDns: false,
  bypassPrivateRoute: true,
  authentication: const AuthenticationProps(),
  tailscale: const Tailscale(),
);

Future<ConfigApplyResult> _applied(MockCoreApi api) => api.applyConfig(
  profile: any(named: 'profile'),
  selection: any(named: 'selection'),
  options: any(named: 'options'),
  host: any(named: 'host'),
  tailscaleInbound: any(named: 'tailscaleInbound'),
  generation: any(named: 'generation'),
);

ProfilePreview _previewed({
  String? digest = 'd',
  List<String> matchRules = const [],
  int proxies = 0,
  int proxyGroups = 0,
  int rules = 0,
}) => ProfilePreview(
  proxies: [
    for (var i = 0; i < proxies; i++) OutboundRef(name: 'p$i', type: 'ss'),
  ],
  proxyGroups: [
    for (var i = 0; i < proxyGroups; i++)
      OutboundRef(name: 'g$i', type: 'select'),
  ],
  matchRules: matchRules,
  rules: rules,
  digest: digest,
);

/// What the patch an apply carried writes over the top-level [key], null where
/// it deletes the key or leaves it alone.
Object? _patchedOf(Invocation call, String key) =>
    (call.namedArguments[#profile] as ComposeProfile).recipe.patch
        .where((entry) => pointerOf(entry.path) == '/$key')
        .lastOrNull
        ?.value;

Map<String, dynamic> _sourceOf(Recipe recipe) =>
    json.decode(json.encode(loadYaml(File(recipe.source).readAsStringSync())))
        as Map<String, dynamic>;

Future<Map<String, dynamic>> _composedSource(Recipe recipe) => composedByCore(
  _sourceOf(recipe),
  recipe.patch,
  inbounds: recipe.inbounds,
  system: recipe.system,
  hostEffects: recipe.hostEffects,
);

/// The recipe the full preview of [setupState] hands the Core.
Future<Recipe> _previewedRecipe(
  ProviderContainer scoped,
  MockCoreApi api,
  SetupState setupState, [
  ConfigInputs? inputs,
]) async {
  final preview = ProviderContainer(
    parent: scoped,
    overrides: [
      setupActionProvider.overrideWith(SetupAction.new),
      setupStateProvider.overrideWith((_, _) => setupState),
      configInputsProvider.overrideWithValue(inputs ?? _inputs()),
    ],
  );
  addTearDown(preview.dispose);
  clearInteractions(api);
  await preview
      .read(setupActionProvider.notifier)
      .getProfileWithId(setupState.profileId ?? 0);
  return verify(
        () => api.previewProfile(captureAny(), document: true),
      ).captured.last
      as Recipe;
}

void _stubPreview(MockCoreApi api) => when(
  () => api.previewProfile(any(), document: any(named: 'document')),
).thenAnswer((_) async => _previewed());

ProxyGroupsDto _listing(String group) => ProxyGroupsDto(
  order: [group, 'GLOBAL'],
  groups: [
    _groupInfo(group, all: const ['HK-01']),
    _groupInfo('GLOBAL', hidden: true, all: [group]),
  ],
  nodes: const [NodeInfo(name: 'HK-01', type: 'ss')],
);

GroupInfo _groupInfo(
  String name, {
  String type = 'Selector',
  bool hidden = false,
  List<String> all = const [],
}) => GroupInfo(
  name: name,
  type: type,
  all: all,
  testUrl: '',
  hidden: hidden,
  icon: '',
  emptyFallback: '',
);

class _Observations {
  static const channel = MethodChannel('$packageName/service/observation');
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  final relistened = Completer<void>();
  int listener = 0;
  int seen = 0;
  int seq = 0;
  int? owner;
  int serial = 0;
  Object? actual;

  Future<void> attach(ProviderContainer scope) async {
    messenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method == 'listen') {
        if (listener != 0 && !relistened.isCompleted) relistened.complete();
        listener = call.arguments as int;
      }
      return null;
    });
    scope.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    scope.read(setupActionProvider.notifier).observeService();
    await emit();
  }

  Future<void> emit({
    bool? wanted,
    bool paused = false,
    bool settled = true,
    int? number,
    int? through,
    int? subscription,
    String? failure,
    String? failureMessage,
    int? failed,
  }) async {
    await messenger.handlePlatformMessage(
      channel.name,
      const StandardMethodCodec().encodeSuccessEnvelope({
        'listener': subscription ?? listener,
        'seen': through ?? seen,
        'snapshot': json.encode({
          'seq': number ?? ++seq,
          'intent': seen,
          'wanted': wanted ?? (actual != null || paused),
          'paused': paused,
          'settled': settled,
          'owner': owner,
          'failure': failure,
          'failureMessage': failureMessage,
          'failedOperation': failed,
          'run': actual == null ? null : {'generation': 44, 'serial': serial},
          'actual': actual,
        }),
      }),
      null,
    );
    await Future<void>.value();
  }

  Future<void> stopped(int revision) async {
    if (owner != revision && seen != revision) return;
    actual = null;
    owner = null;
    await emit();
  }

  Future<void> command(MethodCall call, [Object? result]) async {
    final revision = (call.arguments as Map)['revision'] as int;
    if (revision < seen) return;
    seen = revision;
    switch (call.method) {
      case 'claim' || 'take' || 'resume' || 'restore':
        owner = revision;
        await emit(wanted: true, settled: false);
      case 'stop' || 'rollback':
        await stopped(revision);
      case 'pause':
        actual = null;
        owner = revision;
        await emit(paused: true);
      case 'start' || 'restart' || 'cancel':
        if (result != null) {
          if (actual == null || call.method == 'restart') serial++;
          actual = result;
          await emit();
        } else if (call.method == 'cancel') {
          await stopped(revision);
        }
    }
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() {
    registerFallbackValue(const CoreOptionsArg(testUrl: ''));
    registerFallbackValue(const ConfigPatch());
    registerFallbackValue(const ComposeProfile(Recipe(source: '/')));
    registerFallbackValue(const Recipe(source: '/'));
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
  });

  late TestSetupAction action;
  late ProviderContainer container;

  VpnOptions? runningOptions() =>
      container.read(androidServiceViewProvider).last?.actual?.options;

  setUp(() {
    action = TestSetupAction();
    container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        setupActionProvider.overrideWith(() => action),
        commonActionProvider.overrideWith(TestCommonAction.new),
        coreHandlerProvider.overrideWithValue(coreMocks().controller),
      ],
    );
    globalState.container = container;
    container.read(setupActionProvider.notifier);
  });

  tearDown(() async {
    action.blockCoreCalls = false;
    action.coreRunningError = null;
    action.coreRunningException = null;
    action.unansweredCoreCalls.clear();
    for (final gate in action.pendingCoreCalls) {
      if (!gate.isCompleted) {
        gate.complete();
      }
    }
    await container.read(setupActionProvider.notifier).setRunning(false);
    container.dispose();
  });

  void markInitialized() {
    container.read(initProvider.notifier).value = true;
  }

  test(
    'Tailscale edits cannot treat a stop in flight as a confirmed stop',
    () async {
      markInitialized();
      container.listen(tailscaleSettingProvider, (_, _) {});
      container.read(tailscaleSettingProvider.notifier).value = const Tailscale(
        enable: true,
        hostname: 'desk',
      );
      action.blockCoreCalls = true;
      final stopped = action.setRunning(false);
      await container.pump();
      expect(action.pendingCoreCalls, hasLength(1));
      var prompts = 0;
      Future<void> edit() => action.updateTailnet(
        (s) => s.ephemeral,
        (s) => s.copyWith(ephemeral: true),
        confirm: (_, _, _) async {
          prompts++;
          return false;
        },
      );
      await edit();
      expect(prompts, 1);
      expect(container.read(tailscaleSettingProvider).ephemeral, isFalse);
      action.pendingCoreCalls.single.complete();
      await stopped;
      await edit();
      expect(prompts, 1);
      expect(container.read(tailscaleSettingProvider).ephemeral, isTrue);
    },
  );

  group('setRunning gating', () {
    test('ignores a start request before initialization completes', () async {
      await container.read(setupActionProvider.notifier).setRunning(true);

      expect(action.coreRunningCalls, isEmpty);
      expect(container.read(runTimeProvider), isNull);
    });

    test('an initialize request bypasses the init gate', () async {
      await container
          .read(setupActionProvider.notifier)
          .setRunning(true, initialize: true);

      expect(action.coreRunningCalls, [true]);
      expect(action.applyProfileCalls, 1);
    });

    test(
      'a Developer build runs the profile but never touches the listener',
      () async {
        final scopedAction = TestSetupAction();
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(TestProfiles.new),
            setupActionProvider.overrideWith(() => scopedAction),
            commonActionProvider.overrideWith(TestCommonAction.new),
            isDeveloperBuildProvider.overrideWithValue(true),
          ],
        );
        addTearDown(scoped.dispose);
        globalState.container = scoped;
        scoped.read(setupActionProvider.notifier);

        await scoped
            .read(setupActionProvider.notifier)
            .setRunning(true, initialize: true);

        expect(scopedAction.coreRunningCalls, isEmpty);
        expect(scopedAction.applyProfileCalls, 1);
        expect(scoped.read(isStartProvider), isTrue);

        await scoped.read(setupActionProvider.notifier).setRunning(false);

        expect(scopedAction.coreRunningCalls, isEmpty);
        expect(scoped.read(isStartProvider), isFalse);
      },
    );

    test('starts the core once initialization is done', () async {
      markInitialized();

      await container.read(setupActionProvider.notifier).setRunning(true);

      expect(action.coreRunningCalls, [true]);
      expect(container.read(runTimeProvider), isNotNull);
    });

    test('a stop request is never gated on initialization', () async {
      await container.read(setupActionProvider.notifier).setRunning(false);

      expect(action.coreRunningCalls, [false]);
    });
  });

  group('run failures', () {
    test('a start the core rejects stops reporting a run time', () async {
      markInitialized();
      action.coreRunningError = StateError('start failed');

      await expectLater(
        container.read(setupActionProvider.notifier).setRunning(true),
        throwsStateError,
      );

      expect(container.read(runTimeProvider), isNull);
    });

    test(
      'a stop the core rejects keeps the run time it started with',
      () async {
        markInitialized();
        await container.read(setupActionProvider.notifier).setRunning(true);
        action.coreRunningError = StateError('stop failed');

        await expectLater(
          container.read(setupActionProvider.notifier).setRunning(false),
          throwsStateError,
        );

        expect(container.read(runTimeProvider), isNotNull);
      },
    );

    final unanswered = isA<CoreMethodException>().having(
      (error) => error.code,
      'code',
      'core_unavailable',
    );

    test('a start the core leaves unanswered fails and is undone', () async {
      markInitialized();
      action.unansweredCoreCalls.add(true);

      await expectLater(
        container.read(setupActionProvider.notifier).setRunning(true),
        throwsA(unanswered),
      );

      expect(container.read(isStartProvider), isFalse);
      expect(container.read(runTimeProvider), isNull);
      expect(runningOptions(), isNull);
    });

    test('a stop the core leaves unanswered fails but stays stopped', () async {
      markInitialized();
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      action.unansweredCoreCalls.add(false);

      await expectLater(setup.setRunning(false), throwsA(unanswered));

      expect(container.read(isStartProvider), isFalse);
      expect(container.read(runTimeProvider), isNull);
      expect(runningOptions(), isNull);
      expect(action.trafficResets, 1);
    });

    test('a stop whose answer the transport drops stays stopped, and the '
        'lost session after it brings nothing back', () async {
      markInitialized();
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      action.coreRunningException = const CoreMethodException(
        code: 'transport_disconnected',
        message: 'Core transport disconnected',
      );

      await expectLater(
        setup.setRunning(false),
        throwsA(isA<CoreMethodException>()),
      );
      setup.onCoreLost();

      expect(container.read(isStartProvider), isFalse);
      expect(container.read(runTimeProvider), isNull);
      expect(setup.wantsRunning, isFalse);
    });

    test(
      'an initial start the core leaves unanswered is stopped again',
      () async {
        action.unansweredCoreCalls.add(true);

        final applied = await container
            .read(setupActionProvider.notifier)
            .setRunning(true, initialize: true);

        expect(applied, isFalse);
        expect(action.coreRunningCalls, [true, false]);
        expect(container.read(isStartProvider), isFalse);
        expect(runningOptions(), isNull);
      },
    );

    test('an initial start that fails says why as it turns back', () async {
      loadAppLocalizations(const Locale('en'));
      final banners = <String>[];
      final print = debugPrint;
      debugPrint = (message, {wrapWidth}) {
        const prefix = '[APP] banner: ';
        if (message != null && message.startsWith(prefix)) {
          banners.add(message.substring(prefix.length));
        }
      };
      addTearDown(() => debugPrint = print);
      action.applyError = StateError('authorization helper failed');

      final applied = await container
          .read(setupActionProvider.notifier)
          .setRunning(true, initialize: true);

      expect(applied, isFalse);
      expect(container.read(isStartProvider), isFalse);
      expect(banners, ['Bad state: authorization helper failed']);
    });
  });

  group('stop cleanup', () {
    test('resets traffic counters', () async {
      markInitialized();
      await container.read(setupActionProvider.notifier).setRunning(true);
      container.read(totalTrafficProvider.notifier).value = const Traffic(
        up: 10,
        down: 20,
      );

      await container.read(setupActionProvider.notifier).setRunning(false);

      expect(action.trafficResets, 1);
      expect(container.read(trafficsProvider).list, isEmpty);
      expect(container.read(totalTrafficProvider), const Traffic());
      expect(container.read(runTimeProvider), isNull);
    });
  });

  group('run time ticker', () {
    late ProviderContainer scoped;

    // Built inside each test, on its fake clock: futures made there never
    // settle in the shared tearDown.
    SetupAction buildScoped() {
      scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(TestSetupAction.new),
          commonActionProvider.overrideWith(TestCommonAction.new),
          // Bypassing private addresses computes the routes in Isolate.run, which
          // the fake clock never lets finish.
          networkSettingProvider.overrideWithBuild(
            (_, _) => const NetworkProps(bypassPrivateRoute: false),
          ),
        ],
      );
      addTearDown(scoped.dispose);
      globalState.container = scoped;
      scoped
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(showTrayTitle: false));
      scoped.read(initProvider.notifier).value = true;
      return scoped.read(setupActionProvider.notifier);
    }

    TrafficFeed trafficFeed() =>
        (scoped.read(commonActionProvider.notifier) as TestCommonAction)
            .trafficFeed;

    int? runTime() => scoped.read(runTimeProvider);

    void setVisible(bool visible) =>
        scoped.read(appVisibleProvider.notifier).shown = visible;

    testWidgets('feeds traffic only while the app is visible', (tester) async {
      final setup = buildScoped();
      await setup.setRunning(true);
      expect(trafficFeed(), TrafficFeed.everySecond);

      final started = runTime()!;
      await tester.pump(const Duration(seconds: 2));
      expect(runTime(), greaterThan(started));

      setVisible(false);
      expect(trafficFeed(), TrafficFeed.off);
      final hiddenAt = runTime();
      await tester.pump(const Duration(seconds: 5));
      expect(runTime(), hiddenAt);
      expect(scoped.read(isStartProvider), isTrue);

      setVisible(true);
      await tester.pump();
      expect(trafficFeed(), TrafficFeed.everySecond);
      await tester.pump(const Duration(seconds: 1));
      expect(runTime(), greaterThan(hiddenAt!));

      await setup.setRunning(false);
      expect(trafficFeed(), TrafficFeed.off);
    });

    testWidgets('the clock moves with each traffic sample, and on its own '
        'once they stop', (tester) async {
      final setup = buildScoped();
      await setup.setRunning(true);
      await tester.pump(const Duration(milliseconds: 2600));
      expect(runTime(), 2000);

      scoped.read(trafficsProvider.notifier).addTraffic(const Traffic());
      expect(runTime(), 3000);
      await tester.pump(const Duration(milliseconds: 1400));
      expect(runTime(), 3000);

      await tester.pump(const Duration(milliseconds: 200));
      expect(runTime(), 4000);
      await tester.pump(const Duration(seconds: 1));
      expect(runTime(), 5000);

      await setup.setRunning(false);
    });

    testWidgets('the clock moves a second for each sample, however late it '
        'lands', (tester) async {
      final setup = buildScoped();
      await setup.setRunning(true);
      final shown = <int?>[];
      for (final gap in const [600, 800, 1200, 800, 1200, 100]) {
        await tester.pump(Duration(milliseconds: gap));
        scoped.read(trafficsProvider.notifier).addTraffic(const Traffic());
        shown.add(runTime());
      }
      expect(shown, [1000, 2000, 3000, 4000, 5000, 5000]);

      await setup.setRunning(false);
    });

    testWidgets('a lost Core session stops the clock for good', (tester) async {
      final setup = buildScoped();
      await setup.setRunning(true);
      await tester.pump(const Duration(seconds: 2));

      setup.onCoreLost();
      await tester.pump(const Duration(seconds: 3));

      expect(runTime(), isNull);
      expect(trafficFeed(), TrafficFeed.off);
      expect(scoped.read(isStartProvider), isFalse);
    });

    testWidgets('a start while hidden waits for the app to be shown', (
      tester,
    ) async {
      final setup = buildScoped();
      setVisible(false);
      await setup.setRunning(true);
      await tester.pump(const Duration(seconds: 3));

      expect(scoped.read(runTimeProvider), isNotNull);
      expect(trafficFeed(), TrafficFeed.off);

      setVisible(true);
      await tester.pump();
      expect(trafficFeed(), TrafficFeed.everySecond);

      await setup.setRunning(false);
    });

    testWidgets('a hidden menu bar title takes only the changed samples', (
      tester,
    ) async {
      final setup = buildScoped();
      setVisible(false);
      await setup.setRunning(true);
      await tester.pump(const Duration(seconds: 2));
      expect(trafficFeed(), TrafficFeed.off);

      scoped
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(showTrayTitle: true));
      await tester.pump(const Duration(seconds: 2));

      expect(
        trafficFeed(),
        system.isMacOS ? TrafficFeed.changesOnly : TrafficFeed.off,
      );
      final hiddenAt = runTime();
      await tester.pump(const Duration(seconds: 3));
      expect(runTime(), hiddenAt, reason: 'no clock to move while hidden');

      setVisible(true);
      await tester.pump();
      expect(trafficFeed(), TrafficFeed.everySecond);

      await setup.setRunning(false);
    });

    testWidgets('dark screens stop the menu bar title feed until they '
        'light up, keeping the last sample shown', (tester) async {
      final setup = buildScoped();
      scoped
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(showTrayTitle: true));
      setVisible(false);
      await setup.setRunning(true);
      await tester.pump();
      final titled = system.isMacOS ? TrafficFeed.changesOnly : TrafficFeed.off;
      expect(trafficFeed(), titled);
      const last = Traffic(up: 2048, down: 4096);
      scoped.read(trafficsProvider.notifier).addTraffic(last);

      scoped.read(screensSeenProvider.notifier).value = false;
      expect(trafficFeed(), TrafficFeed.off);
      await tester.pump(const Duration(seconds: 3));
      expect(
        scoped.read(trafficsProvider).list.last,
        last,
        reason: 'no zero sample to show on waking',
      );

      scoped.read(screensSeenProvider.notifier).value = true;
      expect(trafficFeed(), titled, reason: 'back at once, no debounce');

      scoped.read(screensSeenProvider.notifier).value = false;
      setVisible(true);
      expect(
        trafficFeed(),
        TrafficFeed.off,
        reason: 'a window shown on dark screens feeds nothing',
      );
      scoped.read(screensSeenProvider.notifier).value = true;
      await tester.pump();
      expect(trafficFeed(), TrafficFeed.everySecond);

      await setup.setRunning(false);
    });

    testWidgets('exit ends the feed for good, so closing the window opens no '
        'menu bar title watch', (tester) async {
      final setup = buildScoped();
      scoped
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(showTrayTitle: true));
      await setup.setRunning(true);
      expect(trafficFeed(), TrafficFeed.everySecond);

      scoped.read(runClockProvider.notifier).endFeedForExit();
      expect(trafficFeed(), TrafficFeed.off);
      final endedAt = runTime();

      setVisible(false);
      expect(trafficFeed(), TrafficFeed.off);
      setVisible(true);
      await tester.pump(const Duration(seconds: 3));
      expect(trafficFeed(), TrafficFeed.off);
      expect(runTime(), endedAt);

      await setup.setRunning(false);
    });
  });

  group('suspend', () {
    test('skips starting the core on an excluded SSID', () async {
      container.dispose();
      action = TestSetupAction();
      container = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => action),
          commonActionProvider.overrideWith(TestCommonAction.new),
          excludeSSIDsProvider.overrideWithValue(const ['Office Wi-Fi']),
        ],
      );
      globalState.container = container;
      container.read(initProvider.notifier).value = true;
      container.read(currentSSIDProvider.notifier).value = 'Office Wi-Fi';

      await container.read(setupActionProvider.notifier).setRunning(true);

      expect(action.coreRunningCalls, isEmpty);
      expect(runningOptions(), isNull);
    });

    test('an excluded SSID parks a run and leaving it resumes', () async {
      container.dispose();
      action = TestSetupAction();
      container = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => action),
          commonActionProvider.overrideWith(TestCommonAction.new),
          excludeSSIDsProvider.overrideWithValue(const ['Office Wi-Fi']),
        ],
      );
      globalState.container = container;
      container.read(initProvider.notifier).value = true;
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      action.coreRunningCalls.clear();

      container.read(currentSSIDProvider.notifier).value = 'Office Wi-Fi';
      setup.syncSuspend();
      await Future<void>.delayed(const Duration(milliseconds: 700));

      expect(action.coreRunningCalls, [false]);
      expect(container.read(isStartProvider), isTrue);
      expect(runningOptions(), isNull);

      container.read(currentSSIDProvider.notifier).value = 'Home';
      setup.syncSuspend();
      await Future<void>.delayed(const Duration(milliseconds: 700));

      expect(action.coreRunningCalls, [false, true]);
    });

    test('an SSID change leaves a stopped run alone', () async {
      markInitialized();
      container.read(setupActionProvider.notifier).syncSuspend();
      await Future<void>.delayed(const Duration(milliseconds: 700));

      expect(action.coreRunningCalls, isEmpty);
    });

    test('still stops the core on an excluded SSID', () async {
      container.dispose();
      action = TestSetupAction();
      container = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => action),
          commonActionProvider.overrideWith(TestCommonAction.new),
          excludeSSIDsProvider.overrideWithValue(const ['Office Wi-Fi']),
        ],
      );
      globalState.container = container;
      container.read(currentSSIDProvider.notifier).value = 'Office Wi-Fi';

      await container.read(setupActionProvider.notifier).setRunning(false);

      expect(action.coreRunningCalls, [false]);
    });
  });

  group('running vpn options', () {
    test(
      'a desktop start neither waits for the options nor keeps any',
      () async {
        container.dispose();
        action = TestSetupAction();
        container = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(TestProfiles.new),
            setupActionProvider.overrideWith(() => action),
            commonActionProvider.overrideWith(TestCommonAction.new),
            coreHandlerProvider.overrideWithValue(coreMocks().controller),
            vpnOptionsProvider.overrideWith(
              (ref) => Completer<VpnOptions>().future,
            ),
          ],
        );
        globalState.container = container;
        markInitialized();

        await container.read(setupActionProvider.notifier).setRunning(true);

        expect(action.coreRunningCalls, [true]);
        expect(container.read(isStartProvider), isTrue);
        expect(runningOptions(), isNull);
      },
    );

    test('a start the core rejects keeps nothing', () async {
      markInitialized();
      action.coreRunningError = StateError('listener refused');

      await expectLater(
        container.read(setupActionProvider.notifier).setRunning(true),
        throwsStateError,
      );

      expect(runningOptions(), isNull);
    });
  });

  group('latest-intent arbitration', () {
    test('a superseded stop does not run the post-stop cleanup', () async {
      markInitialized();
      final notifier = container.read(setupActionProvider.notifier);
      action.blockCoreCalls = true;

      final stopping = notifier.setRunning(false);
      await Future<void>.delayed(Duration.zero);
      final starting = notifier.setRunning(true);
      await Future<void>.delayed(Duration.zero);

      action.blockCoreCalls = false;
      for (final gate in action.pendingCoreCalls) {
        if (!gate.isCompleted) {
          gate.complete();
        }
      }
      await Future.wait([stopping, starting]);

      expect(action.coreRunningCalls, [false, true]);
      expect(action.trafficResets, 0);
      expect(container.read(runTimeProvider), isNotNull);
    });

    test(
      'a superseded start the core leaves unanswered does not fail',
      () async {
        markInitialized();
        final notifier = container.read(setupActionProvider.notifier);
        action.blockCoreCalls = true;
        action.unansweredCoreCalls.add(true);

        final starting = notifier.setRunning(true);
        while (action.coreRunningCalls.isEmpty) {
          await Future<void>.delayed(Duration.zero);
        }
        final stopping = notifier.setRunning(false);
        await Future<void>.delayed(Duration.zero);

        action.blockCoreCalls = false;
        for (final gate in action.pendingCoreCalls) {
          if (!gate.isCompleted) {
            gate.complete();
          }
        }

        expect(await Future.wait([starting, stopping]), [true, true]);
        expect(action.coreRunningCalls, [true, false]);
        expect(container.read(isStartProvider), isFalse);
      },
    );

    test('the newest request wins the local running state', () async {
      markInitialized();
      final notifier = container.read(setupActionProvider.notifier);

      await notifier.setRunning(true);
      expect(container.read(runTimeProvider), isNotNull);

      await notifier.setRunning(false);
      expect(container.read(runTimeProvider), isNull);

      await notifier.setRunning(true);
      expect(container.read(runTimeProvider), isNotNull);
      expect(action.coreRunningCalls, [true, false, true]);
    });
  });

  late _Observations observations;
  Future<void> reportStopped(
    int revision, {
    bool observe = true,
    int? control,
  }) async {
    if (observe) await observations.stopped(revision);
    await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .handlePlatformMessage(
          '$packageName/service',
          const StandardMethodCodec().encodeMethodCall(
            MethodCall('stopped', {'revision': revision, 'control': control}),
          ),
          null,
        )
        .then((_) => Future<void>.delayed(Duration.zero));
  }

  group('android service dispatch', () {
    const serviceChannel = MethodChannel('$packageName/service');
    const codec = StandardMethodCodec();
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    late List<MethodCall> commands;
    late List<MethodCall> wire;
    late bool refuseTake;
    int latest() => (wire.last.arguments as Map)['revision'] as int;
    late List<bool> adoptions;
    late Completer<VpnOptions>? optionsGate;
    late Object? Function(MethodCall call)? observedRun;
    late Object? synced;
    late Object? running;
    late List<Object?> arrivals;
    late VpnOptions wanted;
    late String syncRefusal;
    late DateTime observedStart;
    Map<String, Object?> snapshotOf(Object? options) => {
      'options': options,
      'startedAt': observedStart.millisecondsSinceEpoch,
    };
    // Holds every run reply, as a consent dialog would; a stop is never held.
    late Completer<void>? replyGate;

    List<String> methods() => commands.map((call) => call.method).toList();

    int revisionOf(int index) =>
        (commands[index].arguments as Map)['revision'] as int;

    Future<void> settle() => Future<void>.delayed(Duration.zero);

    setUpAll(() {
      Service.framesFactory = ({onSession}) =>
          FfiFrameChannel(library: FakeConcordLibrary.new);
    });

    setUp(() async {
      await container.read(setupActionProvider.notifier).setRunning(false);
      container.dispose();
      Service.resetInstance();
      commands = [];
      wire = [];
      refuseTake = false;
      adoptions = [];
      optionsGate = null;
      observedStart = DateTime.now();
      synced = null;
      running = null;
      arrivals = [];
      wanted = defaultVpnOptions;
      syncRefusal = '';
      observedRun = null;
      replyGate = null;
      // A run command takes the options synced as it arrives; a start on a run keeps that run's.
      Object? answer(MethodCall call) {
        switch (call.method) {
          case 'stop':
            running = null;
          case 'restart' when synced != null:
            running = synced;
          case 'start':
            running ??= synced;
        }
        if (call.method != 'cancel') arrivals.add(synced);
        return running == null ? null : snapshotOf(running);
      }

      messenger.setMockMethodCallHandler(serviceChannel, (call) async {
        if (call.method == 'syncState') {
          if (syncRefusal.isNotEmpty) return syncRefusal;
          synced = json.decode(call.arguments as String)['vpnOptions'];
          return '';
        }
        wire.add(call);
        if (call.method == 'take' && refuseTake) return null;
        if (call.method == 'cancel') {
          final result = (observedRun ?? answer)(call);
          await observations.command(call, result);
          return null;
        }
        if (const {'start', 'stop', 'restart'}.contains(call.method)) {
          commands.add(call);
          final settled = answer(call);
          final result = observedRun == null ? settled : observedRun!(call);
          await observations.command(call, result);
          if (replyGate case final gate? when call.method != 'stop') {
            await gate.future;
          }
          if (call.method == 'start') return null;
          if (call.method == 'stop') return 0;
          return result == null ? null : 0;
        }
        await observations.command(call);
        return 0;
      });
      final api = MockCoreApi();
      when(() => api.resetTraffic()).thenAnswer((_) async {});
      action = TestSetupAction();
      container = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => action),
          commonActionProvider.overrideWith(TestCommonAction.new),
          coreActionProvider.overrideWith(_StubLifecycleCoreAction.new),
          coreHandlerProvider.overrideWithValue(
            CoreController.scoped(CoreLib.scoped(Service(), api: api)),
          ),
          vpnOptionsProvider.overrideWith(
            (ref) => optionsGate?.future ?? Future.value(wanted),
          ),
        ],
      );
      globalState.container = container;
      final setup = container.read(setupActionProvider.notifier);
      observations = _Observations();
      await observations.attach(container);
      final adopter = _AdoptingListener(setup, adoptions);
      Service().addListener(adopter);
      addTearDown(() => Service().removeListener(adopter));
      markInitialized();
    });

    tearDown(() {
      if (optionsGate case final gate? when !gate.isCompleted) {
        gate.complete(defaultVpnOptions);
      }
      optionsGate = null;
    });

    void holdOptions() {
      optionsGate = Completer<VpnOptions>();
      container.invalidate(vpnOptionsProvider);
    }

    void releaseOptions() => optionsGate!.complete(defaultVpnOptions);

    VpnRestartTarget clickTarget() {
      final current = container.read(androidServiceViewProvider).last;
      if (wanted.effective == current?.actual?.options.effective) {
        wanted = wanted.copyWith(ipv6: !wanted.ipv6);
        container.invalidate(vpnOptionsProvider);
      }
      return (
        id: current?.run ?? (generation: 44, serial: 0),
        options: wanted.effective,
      );
    }

    testWidgets(
      'only an accepted wake consumes options on the service channel',
      (tester) async {
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: const AndroidManager(child: SizedBox.shrink()),
          ),
        );
        final receiver =
            tester.state(find.byType(AndroidManager)) as ServiceListener;
        Service().addListener(receiver);
        addTearDown(() => Service().removeListener(receiver));
        Future<bool> wake() async {
          var accepted = false;
          await messenger.handlePlatformMessage(
            serviceChannel.name,
            codec.encodeMethodCall(const MethodCall('start')),
            (data) => accepted = codec.decodeEnvelope(data!) == true,
          );
          return accepted;
        }

        await tester.runAsync(() async {
          container.read(initProvider.notifier).value = false;
          expect(await wake(), isFalse);
          expect(wire, isEmpty);
          markInitialized();
          refuseTake = true;
          expect(await wake(), isFalse);
          expect(container.read(isStartProvider), isFalse);
          expect(wire.single.method, 'take');
          refuseTake = false;
          holdOptions();
          expect(await wake(), isTrue);
          final revision = latest();
          expect(wire.map((call) => call.method), ['take', 'take']);
          await reportStopped(revision);
          releaseOptions();
          await settle();
          expect(methods(), isEmpty);
          expect(container.read(isStartProvider), isFalse);
          expect(await wake(), isTrue);
          await settle();
          expect(wire.map((call) => call.method), [
            'take',
            'take',
            'take',
            'start',
          ]);
          expect(revisionOf(0), (wire[2].arguments as Map)['revision']);
          await container.read(setupActionProvider.notifier).setRunning(false);
        });
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets('a forwarded start supersedes the pending native stop report', (
      tester,
    ) async {
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const AndroidManager(child: SizedBox.shrink()),
        ),
      );
      final tile = tester.state(find.byType(AndroidManager)) as ServiceListener;
      await tester.runAsync(() async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true);
        expect(container.read(isStartProvider), isTrue);
        holdOptions();
        expect(await tile.onServiceStart(), isTrue);
        releaseOptions();
        await settle();
        await reportStopped(revisionOf(0));
        expect(wire.map((m) => m.method), ['claim', 'start', 'take', 'start']);
        expect(adoptions, [false]);
        expect(container.read(isStartProvider), isTrue);
        await setup.setRunning(false);
      });
      await tester.pumpWidget(const SizedBox.shrink());
    });

    for (final kind in ['start', 'repeat', 'restart']) {
      test(
        'early claim allows stop to pass blocked options for $kind',
        () async {
          final setup = container.read(setupActionProvider.notifier);
          if (kind != 'start') await setup.setRunning(true);
          final resets = action.trafficResets;
          holdOptions();
          final opening = kind == 'restart'
              ? setup.restartVpn(clickTarget())
              : setup.setRunning(true);
          expect(wire.map((m) => m.method), [
            if (kind != 'start') ...['claim', 'start'],
            if (kind != 'restart') 'claim',
          ]);
          await settle();
          await setup.setRunning(false);
          expect(wire.last.method, 'stop');
          releaseOptions();
          await opening;
          expect(methods(), [if (kind != 'start') 'start', 'stop']);
          expect(action.trafficResets, resets + 1);
        },
      );
    }

    test('a restart is one service command', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      final resets = action.trafficResets;

      final published = <(ServiceRunId?, VpnOptions?)>[];
      container.listen(androidServiceViewProvider, (_, view) {
        published.add((view.last?.run, view.last?.actual?.options));
      });
      await setup.restartVpn(clickTarget());

      expect(published, [((generation: 44, serial: 2), wanted)]);
      expect(methods(), ['start', 'restart']);
      expect(revisionOf(1), greaterThan(revisionOf(0)));
      expect(commands[1].arguments, {
        'revision': revisionOf(1),
        'expected': revisionOf(0),
        'generation': 44,
        'serial': 1,
      });
      expect(synced, json.decode(json.encode(wanted)));
      expect(action.trafficResets, resets + 1);
      expect(container.read(isStartProvider), isTrue);
      expect(runningOptions(), wanted);
    });

    test('delivery skips a target the held run already uses', () async {
      await action.setRunning(true);
      final id = container.read(androidServiceViewProvider).last!.run!;
      await action.restartVpn((id: id, options: wanted.effective));
      expect(methods(), ['start']);
      expect(action.trafficResets, 0);
    });

    test('a restart never starts a stopped run', () async {
      await container
          .read(setupActionProvider.notifier)
          .restartVpn(clickTarget());

      expect(methods(), isEmpty);
    });

    test(
      'a stop that lands before a restart is sent keeps it unsent',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true);
        holdOptions();

        final restarting = setup.restartVpn(clickTarget());
        await settle();
        final stopping = setup.setRunning(false);
        releaseOptions();
        await Future.wait([restarting, stopping]);

        expect(methods(), ['start', 'stop']);
        expect(container.read(isStartProvider), isFalse);
      },
    );

    test('a report for the command before an unsent start is not adopted, '
        'and the start still goes out', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      holdOptions();

      final starting = setup.setRunning(true);
      await settle();
      await reportStopped(revisionOf(0));
      releaseOptions();
      await starting;

      expect(adoptions, [false]);
      expect(methods(), ['start', 'start']);
      expect(container.read(isStartProvider), isTrue);
    });

    test(
      'a report for the sent start is adopted once, sending nothing',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true);
        final resets = action.trafficResets;

        await reportStopped(revisionOf(0));
        await reportStopped(revisionOf(0));

        expect(adoptions, [true, false]);
        expect(methods(), ['start']);
        expect(container.read(isStartProvider), isFalse);
        expect(runningOptions(), isNull);
        expect(action.trafficResets, resets + 1);
      },
    );

    test(
      'a start that fails before it is sent leaves later reports heard',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true);
        holdOptions();

        final starting = setup.setRunning(true);
        await settle();
        optionsGate!.completeError(StateError('options unreadable'));
        await expectLater(starting, throwsStateError);
        await reportStopped(latest());

        expect(adoptions, [true]);
        expect(methods(), ['start']);
      },
    );

    test('a stop is already owned while preparation is pending', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      holdOptions();

      final starting = setup.setRunning(true);
      await settle();
      await reportStopped(latest());
      expect(adoptions, [true]);
      optionsGate!.completeError(StateError('options unreadable'));
      await expectLater(starting, throwsStateError);
      await settle();

      expect(adoptions, [true]);
      expect(methods(), ['start']);
      expect(container.read(isStartProvider), isFalse);
    });

    // Barrier: the restart fails before sending; the old run was never told anything.
    test(
      'a restart that fails before it is sent keeps the old run and its counters',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true);
        final resets = action.trafficResets;
        observedRun = (_) => snapshotOf(defaultVpnOptions);
        holdOptions();

        final restarting = setup.restartVpn(clickTarget());
        await settle();
        optionsGate!.completeError(StateError('options unreadable'));
        await expectLater(restarting, throwsStateError);

        expect(methods(), ['start']);
        expect(container.read(isStartProvider), isTrue);
        expect(action.trafficResets, resets);
      },
    );

    // Barrier: syncSuspend has read its options and not yet sent.
    test('a stop adopted while syncSuspend waits sends no start', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      holdOptions();

      setup.syncSuspend();
      await Future<void>.delayed(const Duration(milliseconds: 700));
      await reportStopped(latest());
      releaseOptions();
      await Future<void>.delayed(const Duration(milliseconds: 50));

      expect(adoptions, [true]);
      expect(methods(), ['start']);
      expect(container.read(isStartProvider), isFalse);
    });

    // Barrier: a report comes for a pending request when a repeat of it arrives.
    test('a stop in preparation keeps its claim over a repeat', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      holdOptions();

      final starting = setup.setRunning(true);
      await settle();
      await reportStopped(latest());
      await reportStopped(latest());
      optionsGate!.completeError(StateError('options unreadable'));
      await expectLater(starting, throwsStateError);
      await settle();

      expect(adoptions, [true, false]);
      expect(container.read(isStartProvider), isFalse);
    });

    // Barrier: two starts wait on their options; the first is superseded, the second fails.
    test(
      'a start that fails before it is sent falls back to what the service confirmed',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        holdOptions();

        final first = setup.setRunning(true);
        await settle();
        final second = setup.setRunning(true);
        await settle();
        final failed = Future.wait([
          expectLater(first, throwsStateError),
          expectLater(second, throwsStateError),
        ]);
        optionsGate!.completeError(StateError('options unreadable'));
        await failed;

        expect(methods(), isEmpty);
        expect(container.read(isStartProvider), isFalse);
      },
    );

    test(
      'a restart syncs the options it is to run on before its command',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true);
        wanted = defaultVpnOptions.copyWith(port: 7999);
        container.invalidate(vpnOptionsProvider);

        await setup.restartVpn(clickTarget());

        expect(methods(), ['start', 'restart']);
        expect(arrivals, [
          json.decode(json.encode(defaultVpnOptions)),
          json.decode(json.encode(wanted)),
        ]);
        expect(runningOptions(), wanted);
      },
    );

    test('a sync the service refuses keeps the run, its options and its '
        'counters, sending no restart', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      final resets = action.trafficResets;
      final since = container.read(runTimeProvider);
      wanted = defaultVpnOptions.copyWith(port: 7999);
      container.invalidate(vpnOptionsProvider);
      syncRefusal = 'Invalid shared state';

      await expectLater(setup.restartVpn(clickTarget()), throwsStateError);

      expect(wire.skip(2), isEmpty);
      expect(methods(), ['start']);
      expect(container.read(isStartProvider), isTrue);
      expect(container.read(runTimeProvider), since);
      expect(runningOptions(), defaultVpnOptions);
      expect(action.trafficResets, resets);
    });

    test('a sync the service refuses gives the claim up unsent', () async {
      syncRefusal = 'Invalid shared state';

      await expectLater(
        container.read(setupActionProvider.notifier).setRunning(true),
        throwsStateError,
      );

      expect(wire.map((call) => call.method), ['claim', 'cancel']);
      expect(methods(), isEmpty);
      expect(container.read(isStartProvider), isFalse);
    });

    test('a restart the service did not bring up keeps the counters', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      final resets = action.trafficResets;
      observedRun = (_) => null;

      await setup.restartVpn(clickTarget());

      expect(methods(), ['start', 'restart']);
      expect(action.trafficResets, resets);
    });

    test(
      'a report for a command before the last one sent is not adopted',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true);
        await setup.setRunning(false);

        await reportStopped(revisionOf(0));
        await settle();

        expect(adoptions, [false]);
        expect(methods(), ['start', 'stop']);
      },
    );

    for (final (title, failure, reason) in [
      (
        'only the current observed failure appears and replay is silent',
        'vpn_permission',
        null,
      ),
      (
        'a service TUN failure shows the current run reason once',
        'tun',
        'tun poller failed',
      ),
    ]) {
      testWidgets(title, (tester) async {
        loadAppLocalizations(const Locale('en'));
        Future<void> showApp() => tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: const TestApp(child: SizedBox()),
          ),
        );
        Future<void> report(int revision) => observations.emit(
          failure: failure,
          failureMessage: reason,
          failed: revision,
        );
        await showApp();
        await tester.runAsync(() async {
          await action.setRunning(true);
          observations.actual = null;
          await report(0);
        });
        final message = find.text(
          reason == null
              ? currentAppLocalizations.vpnPermissionNotGranted
              : '${currentAppLocalizations.disconnected}\n$reason',
        );
        await tester.pump();
        expect(message, findsNothing);
        await tester.runAsync(() => report(latest()));
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 500));
        expect(message, findsOneWidget);
        await tester.pumpWidget(const SizedBox.shrink());
        await showApp();
        await tester.runAsync(() => report(latest()));
        await tester.pump();
        expect(message, findsNothing);
        await tester.pumpWidget(const SizedBox.shrink());
      });
    }

    test(
      'a late failed preload cannot roll back a reconnect on the same run',
      () async {
        final gate = action.afterPreload = Completer<void>();
        final first = action.setRunning(true, initialize: true);
        await pumpEventQueue();
        expect(methods(), ['start']);
        expect(await action.restartCore(), isTrue);
        expect(wire.map((c) => c.method), [
          'claim',
          'start',
          'resume',
          'start',
        ]);
        gate.complete();
        expect(await first, isFalse);
        expect(wire.map((c) => c.method), isNot(contains('rollback')));
        expect(container.read(isStartProvider), isTrue);
      },
    );

    test('only fresh observation packets may end a confirmed run', () async {
      await action.setRunning(true);
      final view = container.read(androidServiceViewProvider).last;
      observations.actual = null;
      await observations.emit(subscription: observations.listener - 1);
      expect(container.read(androidServiceViewProvider).last, same(view));
      await observations.emit(number: view!.seq);
      expect(container.read(androidServiceViewProvider).last, same(view));
      await observations.emit(through: 0);
      expect(container.read(androidServiceViewProvider).last, same(view));
      expect(container.read(runTimeProvider), isNotNull);
      await observations.emit();
      expect(container.read(runTimeProvider), isNull);
      expect(action.trafficResets, 0);
    });

    test(
      'reconnecting keeps the sequence across unknown and animation',
      () async {
        await action.setRunning(true);
        final last = container.read(androidServiceViewProvider).last!;
        await messenger.handlePlatformMessage(
          _Observations.channel.name,
          null,
          null,
        );
        await observations.relistened.future;
        expect(container.read(androidServiceViewProvider).known, isFalse);
        expect(runningOptions(), wanted);
        await action.restartVpn(clickTarget());
        expect(methods(), ['start']);

        container.read(androidServiceViewProvider.notifier).animate(false);
        observations.actual = null;
        for (final seq in [last.seq - 1, last.seq]) {
          await observations.emit(number: seq);
          final view = container.read(androidServiceViewProvider);
          expect(view.last, same(last));
          expect(view.known, isFalse);
          expect(view.animation, isFalse);
          expect(container.read(runTimeProvider), isNotNull);
        }
        await observations.emit();
        final view = container.read(androidServiceViewProvider);
        expect(view.known, isTrue);
        expect(view.animation, isNull);
        expect(container.read(runTimeProvider), isNull);
      },
    );

    for (final order in ['first', 'last', 'lost', 'rejected', 'prior']) {
      test('restart accounting with the stop report $order', () async {
        await action.setRunning(true);
        final prior = latest();
        replyGate = Completer();
        if (order == 'rejected' || order == 'prior') observedRun = (_) => null;
        final restarting = action.restartVpn(clickTarget());
        await pumpEventQueue();
        expect(methods(), ['start', 'restart']);
        final operation = order == 'rejected' || order == 'prior'
            ? prior
            : latest();
        const sample = Traffic(up: 3, down: 7);
        void seed() {
          container.read(totalTrafficProvider.notifier).value = sample;
          container.read(trafficsProvider.notifier).addTraffic(sample);
        }

        void cleared(int count) {
          expect(action.trafficResets, count);
          expect(container.read(totalTrafficProvider), const Traffic());
          expect(container.read(trafficsProvider).list, isEmpty);
        }

        Future<void> report() =>
            reportStopped(operation, control: prior, observe: false);
        seed();
        if (order == 'last' || order == 'rejected') {
          replyGate!.complete();
          await restarting;
          if (order == 'last') {
            cleared(1);
            seed();
          }
        } else if (order == 'lost') {
          final failed = expectLater(
            restarting,
            throwsA(isA<PlatformException>()),
          );
          replyGate!.completeError(PlatformException(code: 'reply'));
          await failed;
          await observations.relistened.future;
          await observations.emit();
          observedRun = (_) => null;
          replyGate = null;
          await action.restartVpn(clickTarget());
          expect(methods(), ['start', 'restart', 'restart']);
          expect(action.trafficResets, 0);
        }
        final expected = order == 'last' ? 2 : 1;
        await report();
        cleared(expected);
        seed();
        if (order == 'first' || order == 'prior') {
          replyGate!.complete();
          await restarting;
        }
        await report();
        expect(action.trafficResets, expected);
        expect(container.read(totalTrafficProvider), sample);
        expect(container.read(trafficsProvider), hasLength(1));
        expect(container.read(isStartProvider), isTrue);
        expect(container.read(runTimeProvider), isNotNull);
        expect(runningOptions(), isNotNull);
      });
    }

    test('an old stopped report cannot take the running restart', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);

      final sent = Completer<MethodCall>();
      final reply = Completer<Object?>();
      messenger.setMockMethodCallHandler(serviceChannel, (call) async {
        if (call.method == 'syncState') return '';
        if (call.method != 'restart') return 0;
        commands.add(call);
        sent.complete(call);
        return reply.future;
      });
      final restarting = setup.restartVpn(clickTarget());
      await sent.future;
      expect([revisionOf(0), revisionOf(1)], [1, 2]);

      // A stale predecessor is rejected at the native send boundary.
      await reportStopped(0, observe: false);
      final running = defaultVpnOptions.copyWith(port: 7999);
      final observed = snapshotOf(running);
      await observations.command(commands.last, observed);
      reply.complete(0);
      await restarting;

      expect(adoptions, [false]);
      expect(methods(), ['start', 'restart']);
      expect(container.read(isStartProvider), isTrue);
      expect(runningOptions(), running);
    });

    // Barrier: the first start is sent and its reply is on the way when the second reads its options.
    test(
      'a run the service confirmed stays shown when a later start fails before it is sent',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        final actual = defaultVpnOptions.copyWith(port: 7999);
        observedRun = (_) => snapshotOf(actual);
        replyGate = Completer<void>();
        final first = setup.setRunning(true);
        await settle();
        expect(methods(), ['start']);
        holdOptions();
        final second = setup.setRunning(true);
        await settle();

        replyGate!.complete();
        await first;
        final failed = expectLater(second, throwsStateError);
        optionsGate!.completeError(StateError('options unreadable'));
        await failed;

        expect(methods(), ['start']);
        expect(container.read(isStartProvider), isTrue);
        expect(runningOptions(), actual);
      },
    );

    // Barrier: the start waits on a consent dialog that nobody answers.
    test(
      'a stop reaches the service while a start waits for consent',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        replyGate = Completer<void>();
        observedRun = (_) => null;

        final starting = setup.setRunning(true);
        await settle();
        final stopping = setup.setRunning(false);
        await settle();
        expect(methods(), ['start', 'stop']);
        replyGate!.complete();
        await Future.wait([starting, stopping]);

        expect(container.read(isStartProvider), isFalse);
      },
    );

    // Barrier: the restart is sent and its reply is on the way when a start reads its options.
    test(
      'a stale restart reply cannot reset the newer command counters',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true);
        final resets = action.trafficResets;
        replyGate = Completer<void>();
        final restarting = setup.restartVpn(clickTarget());
        await settle();
        holdOptions();
        final starting = setup.setRunning(true);
        await settle();

        replyGate!.complete();
        await restarting;
        expect(action.trafficResets, resets);
        releaseOptions();
        await starting;
      },
    );

    // Barrier: the start is sent and its reply is on the way when a later start fails before it is sent.
    test(
      'a read failure adopts the confirmed run before an earlier reply arrives',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        final actual = defaultVpnOptions.copyWith(port: 7999);
        observedRun = (_) => snapshotOf(actual);
        replyGate = Completer<void>();
        final first = setup.setRunning(true);
        await settle();
        final id = container.read(androidServiceViewProvider).last!.run;
        expect(id, isNotNull);
        holdOptions();
        final second = setup.setRunning(true);
        await settle();
        final failed = expectLater(second, throwsStateError);
        optionsGate!.completeError(StateError('options unreadable'));
        await failed;
        expect(wire.map((call) => call.method), [
          'claim',
          'start',
          'claim',
          'cancel',
        ]);
        expect(container.read(androidServiceViewProvider).last!.run, id);
        expect(action.trafficResets, 0);

        replyGate!.complete();
        await first;

        expect(action.trafficResets, 0);
        expect(container.read(androidServiceViewProvider).last!.run, id);
        expect(container.read(isStartProvider), isTrue);
        expect(runningOptions(), actual);
      },
    );

    // Barrier: the stop is superseded before it is sent, and the service answers the start from the run it has.
    test(
      'a start the service answers from its running instance shows that instance time',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        observedStart = DateTime.now().subtract(const Duration(hours: 1));
        await setup.setRunning(true);
        final stopping = setup.setRunning(false);
        await setup.setRunning(true);
        await stopping;
        expect(methods(), ['start', 'stop', 'start']);
        observedRun = (_) => snapshotOf(defaultVpnOptions);
        holdOptions();
        final failing = setup.setRunning(true);
        await settle();
        final failed = expectLater(failing, throwsStateError);
        optionsGate!.completeError(StateError('options unreadable'));
        await failed;

        expect(container.read(isStartProvider), isTrue);
        expect(
          container.read(runTimeProvider),
          greaterThan(const Duration(minutes: 59).inMilliseconds),
        );
      },
    );

    test(
      'a lost Core session and late reply leave the observed service running',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        replyGate = Completer<void>();
        final starting = setup.setRunning(true);
        await settle();
        expect(methods(), ['start']);

        setup.onCoreLost();
        replyGate!.complete();
        await starting;

        expect(runningOptions(), defaultVpnOptions);
        expect(container.read(isStartProvider), isTrue);
      },
    );

    test('the running options are the ones the service answers with', () async {
      final actual = defaultVpnOptions.copyWith(port: 7999);
      observedRun = (_) => snapshotOf(actual);

      await container.read(setupActionProvider.notifier).setRunning(true);

      expect(runningOptions(), actual);
    });
  });

  group('a general change the Core reports', () {
    late _PortRepairSetupAction repairing;
    late ProviderContainer scoped;

    setUp(() {
      loadAppLocalizations(const Locale('en'));
      repairing = _PortRepairSetupAction();
      scoped = ProviderContainer(
        overrides: [setupActionProvider.overrideWith(() => repairing)],
      );
      addTearDown(scoped.dispose);
      scoped.read(setupActionProvider.notifier);
      scoped
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith(mixedPort: 7899));
    });

    test('keeps the mixed port over a 0, takes the rest, and repairs the Core '
        'once', () {
      final banners = <String>[];
      final print = debugPrint;
      debugPrint = (message, {wrapWidth}) => banners.add(message ?? '');
      addTearDown(() => debugPrint = print);

      scoped
          .read(coreGeneralActionProvider.notifier)
          .adopt(generalSettings(mixedPort: 0, allowLan: true));

      final config = scoped.read(patchClashConfigProvider);
      expect(config.mixedPort, 7899);
      expect(config.allowLan, isTrue);
      expect(repairing.repairs, 1);
      expect(
        banners,
        contains(
          '[APP] banner: The mixed port cannot be 0, so it was set back to 7899',
        ),
      );
    });

    test('takes a usable mixed port without a repair', () {
      scoped
          .read(coreGeneralActionProvider.notifier)
          .adopt(generalSettings(mixedPort: 7900));

      expect(scoped.read(patchClashConfigProvider).mixedPort, 7900);
      expect(repairing.repairs, 0);
    });

    test('reads a find process mode the app does not offer as strict', () {
      scoped
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(trafficStatistics: false));
      FindProcessMode adopted(String mode) {
        scoped
            .read(coreGeneralActionProvider.notifier)
            .adopt(generalSettings(findProcessMode: mode));
        return scoped.read(patchClashConfigProvider).findProcessMode;
      }

      expect(adopted('always'), FindProcessMode.always);
      expect(adopted('off'), FindProcessMode.strict);
      expect(adopted('always'), FindProcessMode.always);
      expect(adopted('strict'), FindProcessMode.strict);
    });

    test('keeps the picked find process mode while statistics force it', () {
      final picked = scoped.read(patchClashConfigProvider).findProcessMode;

      scoped
          .read(coreGeneralActionProvider.notifier)
          .adopt(generalSettings(findProcessMode: 'always'));

      expect(picked, FindProcessMode.strict);
      expect(scoped.read(patchClashConfigProvider).findProcessMode, picked);
    });
  });

  group('a lost Core session', () {
    test('ends the run here without a stop and keeps it to resume', () async {
      markInitialized();
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);

      setup.onCoreLost();

      expect(action.coreRunningCalls, [true]);
      expect(container.read(isStartProvider), isFalse);
      expect(container.read(runTimeProvider), isNull);
      expect(runningOptions(), isNull);
      expect(setup.wantsRunning, isTrue);
    });

    test('a start it cut off cannot bring the run back', () async {
      markInitialized();
      final setup = container.read(setupActionProvider.notifier);
      action.blockCoreCalls = true;
      action.unansweredCoreCalls.add(true);

      final starting = setup.setRunning(true);
      while (action.pendingCoreCalls.isEmpty) {
        await Future<void>.delayed(Duration.zero);
      }
      setup.onCoreLost();
      action.pendingCoreCalls.single.complete();

      expect(await starting, isTrue);
      expect(container.read(isStartProvider), isFalse);
      expect(runningOptions(), isNull);
      expect(setup.wantsRunning, isTrue);
    });

    test('a later stop is the run a restart keeps', () async {
      markInitialized();
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true);
      setup.onCoreLost();

      await setup.setRunning(false);

      expect(setup.wantsRunning, isFalse);
    });

    test('leaves nothing to resume when no run was on', () {
      final setup = container.read(setupActionProvider.notifier);

      setup.onCoreLost();

      expect(setup.wantsRunning, isFalse);
    });
  });

  group('initStatus', () {
    test('is a no-op once the status has already been initialized', () async {
      final setup = container.read(setupActionProvider.notifier);
      await setup.setRunning(true, initialize: true);
      await setup.initStatus();

      expect(action.coreRunningCalls, [true]);
      expect(action.applyProfileCalls, 1);
    });

    test(
      'initialization waits for a start requested before bootstrap finished',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        final gate = action.profileGate = Completer<void>();
        final starting = setup.setRunning(true, initialize: true);
        expect(action.applyProfileCalls, 1);

        var ready = false;
        final initializing = setup.initStatus().then((_) => ready = true);
        await pumpEventQueue();
        expect(ready, isFalse);
        gate.complete();
        await initializing;
        expect(await starting, isTrue);
        expect(action.applyProfileCalls, 1);
      },
    );

    test(
      'a pending service snapshot yields to a start tapped while it loads',
      () async {
        final snapshot = action.serviceRead = Completer<DateTime?>();
        final gate = action.profileGate = Completer<void>();
        final setup = container.read(setupActionProvider.notifier);
        var ready = false;
        final initializing = setup.initStatus().then((_) => ready = true);
        final starting = setup.setRunning(true, initialize: true);
        snapshot.complete(null);
        await pumpEventQueue();
        expect(action.applyProfileCalls, 1);
        expect(ready, isFalse);
        gate.complete();
        await initializing;
        expect(await starting, isTrue);
        expect(container.read(isStartProvider), isTrue);
      },
    );

    test(
      'a stop during startup reports its error to the request that made it',
      () async {
        final setup = container.read(setupActionProvider.notifier);
        await setup.setRunning(true, initialize: true);
        action.unansweredCoreCalls.add(false);
        await expectLater(
          setup.setRunning(false),
          throwsA(isA<CoreMethodException>()),
        );
        await setup.initStatus();
        expect(action.coreRunningCalls, [true, false]);
        expect(action.applyProfileCalls, 1);
      },
    );

    test('starts the core when autoRun is enabled', () async {
      container.read(appSettingProvider.notifier).value = const AppSettingProps(
        autoRun: true,
      );

      await container.read(setupActionProvider.notifier).initStatus();

      expect(action.coreRunningCalls, [true]);
    });

    test('only applies the profile when autoRun is disabled', () async {
      container.read(appSettingProvider.notifier).value = const AppSettingProps(
        autoRun: false,
      );

      await container.read(setupActionProvider.notifier).initStatus();

      expect(action.coreRunningCalls, isEmpty);
      expect(action.applyProfileCalls, 1);
    });

    test('takes over a run the service already has and pushes its config '
        'again', () async {
      final appliedConfig = globalState.appliedConfig;
      addTearDown(() => globalState.appliedConfig = appliedConfig);
      action.serviceStart = DateTime.now().subtract(const Duration(minutes: 1));

      await container.read(setupActionProvider.notifier).initStatus();

      expect(action.coreRunningCalls, [true]);
      expect(action.appliedForce, [true]);
      expect(container.read(isStartProvider), isTrue);
    });
  });

  group('requestAdmin', () {
    test('never asks for authorization while tun is disabled', () async {
      expect(await action.requestAdmin(false), isNull);

      expect(action.authorizeCalls, 0);
      expect(container.read(tunAuthorizationStateProvider), isA<TunUnasked>());
    });

    test(
      'a Developer build never asks, whatever the tun setting says',
      () async {
        final scopedAction = TestSetupAction();
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(TestProfiles.new),
            setupActionProvider.overrideWith(() => scopedAction),
            isDeveloperBuildProvider.overrideWithValue(true),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.read(setupActionProvider.notifier);

        expect(await scopedAction.requestAdmin(true), isNull);
        expect(scopedAction.authorizeCalls, 0);
        expect(scoped.read(tunAuthorizationStateProvider), isA<TunUnasked>());
      },
    );

    test(
      'a grant answered after TUN was turned off for this run is dropped',
      () async {
        final answer = Completer<AuthorizeCode>();
        final scopedAction = _ScriptedGrantSetupAction([() => answer.future]);
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(TestProfiles.new),
            setupActionProvider.overrideWith(() => scopedAction),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.read(setupActionProvider.notifier);

        final asked = scopedAction.requestAdmin(true);
        scopedAction.disableTunThisRun('fault');
        answer.complete(AuthorizeCode.none);

        expect(await asked, isNull);
        expect(scoped.read(tunAuthorizationStateProvider), isA<TunDisabled>());
      },
    );

    test('TUN turned on again while a request is out waits on it, and only '
        'its caller hears it throw', () async {
      final first = Completer<AuthorizeCode>();
      final scopedAction = _ScriptedGrantSetupAction([
        () => first.future,
        () async => AuthorizeCode.none,
      ]);
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => scopedAction),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(setupActionProvider.notifier);

      final earlier = scopedAction.requestAdmin(true);
      scopedAction.disableTunThisRun('fault');
      scopedAction.setTun(true);
      final later = scopedAction.requestAdmin(true);
      expect(scopedAction.authorizeCalls, 1);

      first.completeError(StateError('dialog gone'));
      await expectLater(earlier, throwsStateError);
      expect(await later, isNull);
      expect(scopedAction.authorizeCalls, 1);
      expect(scoped.read(tunAuthorizationStateProvider), isA<TunUnasked>());
    });

    test('does not ask again once the state left unasked', () async {
      container.read(tunAuthorizationStateProvider.notifier).value = TunGrant(
        null,
      );

      expect(await action.requestAdmin(true), isNull);
      expect(action.authorizeCalls, 0);
    });

    test('a successful authorization makes a grant', () async {
      action.authorizeResult = AuthorizeCode.success;

      expect(await action.requestAdmin(true), isNotNull);
      expect(action.authorizeCalls, 1);
      expect(container.read(tunAuthorizationStateProvider), isA<TunGrant>());
    });

    test('a platform without an authorization step grants at once', () async {
      action.authorizeResult = AuthorizeCode.none;

      expect(await action.requestAdmin(true), isNotNull);
      expect(container.read(tunAuthorizationStateProvider), isA<TunGrant>());
    });

    test('a failed authorization keeps the tun setting, pushes tun off and '
        'does not ask again in this run', () async {
      loadAppLocalizations(const Locale('en'));
      final mocks = coreMocks();
      when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
      final scopedAction = TestSetupAction()
        ..authorizeResult = AuthorizeCode.error;
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => scopedAction),
          coreHandlerProvider.overrideWithValue(mocks.controller),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(setupActionProvider.notifier);
      scoped
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith.tun(enable: true));

      await scopedAction.updateConfig();
      await scopedAction.updateConfig();

      final patches = verify(
        () => mocks.api.patchConfig(captureAny()),
      ).captured.cast<ConfigPatch>();
      expect(patches.map((patch) => patch.tun?.enable), [false, false]);
      expect(scoped.read(patchClashConfigProvider).tun.enable, isTrue);
      expect(scoped.read(tunAuthorizationStateProvider), isA<TunDisabled>());
      expect(await scopedAction.requestAdmin(true), isNull);
      expect(scopedAction.authorizeCalls, 1);

      final restarted = ProviderContainer();
      addTearDown(restarted.dispose);
      expect(restarted.read(tunAuthorizationStateProvider), isA<TunUnasked>());
    });

    test('cycling TUN after failed authorization asks again', () async {
      loadAppLocalizations(const Locale('en'));
      final printed = <String>[];
      final previousPrint = debugPrint;
      debugPrint = (message, {wrapWidth}) => printed.add(message ?? '');
      addTearDown(() => debugPrint = previousPrint);
      final mocks = coreMocks();
      when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
      final scopedAction = TestSetupAction()
        ..authorizeResult = AuthorizeCode.error;
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => scopedAction),
          coreHandlerProvider.overrideWithValue(mocks.controller),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(setupActionProvider.notifier);
      Iterable<String> banners() =>
          printed.where((line) => line.contains('banner:'));

      scopedAction.setTun(true);
      await scopedAction.updateConfig();
      expect(scoped.read(trayStateProvider).tunEnable, isTrue);
      expect(banners(), hasLength(1));

      scopedAction.setTun(false);
      scopedAction.setTun(true);
      await scopedAction.updateConfig();
      expect(scopedAction.authorizeCalls, 2);
      expect(banners(), hasLength(2));
      expect(scoped.read(trayStateProvider).tunEnable, isTrue);
      expect(scoped.read(patchClashConfigProvider).tun.enable, isTrue);

      expect(
        verify(
          () => mocks.api.patchConfig(captureAny()),
        ).captured.cast<ConfigPatch>().map((patch) => patch.tun?.enable),
        [false, false],
      );
    });
  });

  group('a backup restored on another platform', () {
    Config restored(Config backup) => Config.fromJson(
      jsonDecode(jsonEncode(backup.toJson())) as Map<String, Object?>,
    );

    Future<
      ({
        ProviderContainer scoped,
        TestSetupAction action,
        List<ConfigPatch> patches,
        List<String> banners,
      })
    >
    updateOn(Config backup, {required bool desktop}) async {
      loadAppLocalizations(const Locale('en'));
      final printed = <String>[];
      final previousPrint = debugPrint;
      debugPrint = (message, {wrapWidth}) => printed.add(message ?? '');
      addTearDown(() => debugPrint = previousPrint);
      final mocks = coreMocks();
      when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
      final scopedAction = TestSetupAction()
        ..desktop = desktop
        ..authorizeResult = AuthorizeCode.error;
      final scoped = ProviderContainer(
        overrides: [
          ...buildConfigOverrides(restored(backup)),
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => scopedAction),
          coreHandlerProvider.overrideWithValue(mocks.controller),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(setupActionProvider.notifier);

      await scopedAction.updateConfig();

      return (
        scoped: scoped,
        action: scopedAction,
        patches: verify(
          () => mocks.api.patchConfig(captureAny()),
        ).captured.cast<ConfigPatch>(),
        banners: printed.where((line) => line.contains('banner:')).toList(),
      );
    }

    const desktopBackup = Config(
      themeProps: defaultThemeProps,
      patchClashConfig: PatchClashConfig(tun: Tun(enable: true)),
    );

    test('a desktop one with TUN on asks for nothing on Android and keeps '
        'the setting', () async {
      final run = await updateOn(desktopBackup, desktop: false);

      expect(run.action.authorizeCalls, 0);
      expect(run.banners, isEmpty);
      expect(run.scoped.read(tunAuthorizationStateProvider), isA<TunUnasked>());
      expect(run.patches.map((patch) => patch.tun?.enable), [false]);
      expect(run.scoped.read(patchClashConfigProvider).tun.enable, isTrue);
    });

    test('the same one back on desktop still asks for TUN', () async {
      final run = await updateOn(desktopBackup, desktop: true);

      expect(run.action.authorizeCalls, 1);
      expect(run.banners, hasLength(1));
      expect(
        run.scoped.read(tunAuthorizationStateProvider),
        isA<TunDisabled>(),
      );
    });

    test('an Android one asks for nothing on desktop and keeps its VPN '
        'settings', () async {
      const vpnProps = VpnProps(
        dnsHijacking: true,
        accessControlProps: AccessControlProps(
          enable: true,
          acceptList: ['com.example.app'],
        ),
      );
      final run = await updateOn(
        const Config(themeProps: defaultThemeProps, vpnProps: vpnProps),
        desktop: true,
      );

      expect(run.action.authorizeCalls, 0);
      expect(run.banners, isEmpty);
      expect(run.scoped.read(tunAuthorizationStateProvider), isA<TunUnasked>());
      expect(run.patches.map((patch) => patch.tun?.enable), [false]);
      expect(run.scoped.read(vpnSettingProvider), vpnProps);
    });

    test(
      'an insecure install directory turns tun off for this run with its own tip',
      () async {
        loadAppLocalizations(const Locale('en'));
        final printed = <String>[];
        final previousPrint = debugPrint;
        debugPrint = (message, {wrapWidth}) => printed.add(message ?? '');
        addTearDown(() => debugPrint = previousPrint);
        container
            .read(patchClashConfigProvider.notifier)
            .update((state) => state.copyWith.tun(enable: true));
        action.authorizeResult = AuthorizeCode.insecureInstallDir;

        expect(await action.requestAdmin(true), isNull);
        expect(
          container.read(tunAuthorizationStateProvider),
          isA<TunDisabled>(),
        );
        expect(
          printed.any(
            (line) =>
                line.contains(currentAppLocalizations.helperInsecureDirTip),
          ),
          isTrue,
        );
        expect(
          printed.any(
            (line) =>
                line.contains(currentAppLocalizations.tunAuthorizationFailed),
          ),
          isFalse,
        );
      },
    );
  });

  group('updateConfig', () {
    test(
      'a Developer build pushes tun disabled even once authorized',
      () async {
        final mocks = coreMocks();
        when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
        final scopedAction = TestSetupAction();
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(TestProfiles.new),
            setupActionProvider.overrideWith(() => scopedAction),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            isDeveloperBuildProvider.overrideWithValue(true),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.read(setupActionProvider.notifier);
        scoped
            .read(patchClashConfigProvider.notifier)
            .update(
              (state) => state.copyWith(tun: state.tun.copyWith(enable: true)),
            );
        scoped.read(tunAuthorizationStateProvider.notifier).value = TunGrant(
          null,
        );

        await scopedAction.updateConfig();

        final patch =
            verify(() => mocks.api.patchConfig(captureAny())).captured.single
                as ConfigPatch;
        expect(patch.tun?.enable, isFalse);
        expect(scopedAction.authorizeCalls, 0);
      },
    );

    test('a Developer build closes the external controller', () async {
      final mocks = coreMocks();
      when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
      final scopedAction = TestSetupAction();
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => scopedAction),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          isDeveloperBuildProvider.overrideWithValue(true),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(setupActionProvider.notifier);
      scoped
          .read(patchClashConfigProvider.notifier)
          .update(
            (state) => state.copyWith(
              externalController: ExternalControllerStatus.open,
            ),
          );

      await scopedAction.updateConfig();

      final patch =
          verify(() => mocks.api.patchConfig(captureAny())).captured.single
              as ConfigPatch;
      expect(
        patch.host?.externalController,
        ExternalControllerStatus.close.value,
      );
      expect(
        scoped.read(patchClashConfigProvider).externalController,
        ExternalControllerStatus.open,
      );
    });

    Future<ConfigPatch> updateWith(PatchClashConfig patchConfig) async {
      final mocks = coreMocks();
      when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
      final scopedAction = TestSetupAction();
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          setupActionProvider.overrideWith(() => scopedAction),
          coreHandlerProvider.overrideWithValue(mocks.controller),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(setupActionProvider.notifier);
      scoped.read(patchClashConfigProvider.notifier).value = patchConfig;

      await scopedAction.updateConfig();

      return verify(() => mocks.api.patchConfig(captureAny())).captured.single
          as ConfigPatch;
    }

    test('hands the Core the controller secret with the address', () async {
      final patch = await updateWith(
        const PatchClashConfig(
          externalController: ExternalControllerStatus.open,
          secret: 'abc',
        ),
      );

      expect(
        patch.host?.externalController,
        ExternalControllerStatus.open.value,
      );
      expect(patch.host?.secret, 'abc');
    });

    test('hands the Core the cross-origin choice with the address', () async {
      final allowed = await updateWith(
        const PatchClashConfig(
          externalController: ExternalControllerStatus.open,
          secret: 'abc',
        ),
      );
      final refused = await updateWith(
        const PatchClashConfig(
          externalController: ExternalControllerStatus.open,
          secret: 'abc',
          externalControllerCors: false,
        ),
      );

      expect(allowed.host?.externalControllerCors.allowOrigins, ['*']);
      expect(allowed.host?.externalControllerCors.allowPrivateNetwork, isTrue);
      expect(refused.host?.externalControllerCors.allowOrigins, isEmpty);
      expect(refused.host?.externalControllerCors.allowPrivateNetwork, isFalse);
    });

    test('never opens the controller without a secret', () async {
      final patch = await updateWith(
        const PatchClashConfig(
          externalController: ExternalControllerStatus.open,
        ),
      );

      expect(
        patch.host?.externalController,
        ExternalControllerStatus.close.value,
      );
    });
  });

  group('recoverMissingProfile', () {
    ProviderContainer buildScoped(List<Profile> profiles, int? profileId) {
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles(profiles)),
          currentProfileIdProvider.overrideWithBuild((_, _) => profileId),
          setupActionProvider.overrideWith(TestSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      return scoped;
    }

    test('a dangling profile id falls back to the first profile', () {
      final profile = Profile.normal(label: 'p').copyWith(id: 1);
      final scoped = buildScoped([profile], 404);

      final recovered = scoped
          .read(setupActionProvider.notifier)
          .recoverMissingProfile();

      expect(recovered?.id, profile.id);
      expect(scoped.read(currentProfileIdProvider), profile.id);
    });

    test('no profiles keeps the stored id untouched', () {
      final scoped = buildScoped(const [], 404);

      expect(
        scoped.read(setupActionProvider.notifier).recoverMissingProfile(),
        isNull,
      );
      expect(scoped.read(currentProfileIdProvider), 404);
    });

    test('an unset id is the first-run state, not a dangling one', () {
      final profile = Profile.normal(label: 'p').copyWith(id: 1);
      final scoped = buildScoped([profile], null);

      expect(
        scoped.read(setupActionProvider.notifier).recoverMissingProfile(),
        isNull,
      );
      expect(scoped.read(currentProfileIdProvider), isNull);
    });
  });

  group('changeMode', () {
    test('records the requested mode', () {
      container.read(setupActionProvider.notifier).changeMode(Mode.direct);

      expect(container.read(patchClashConfigProvider).mode, Mode.direct);
    });

    test('leaving global alone keeps the selected group', () {
      final profile = Profile.normal(
        label: 'p',
      ).copyWith(id: 1, currentGroupName: 'Manual');
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupActionProvider.overrideWith(TestSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      scoped.read(setupActionProvider.notifier).changeMode(Mode.rule);

      expect(scoped.read(currentProfileProvider)?.currentGroupName, 'Manual');
    });

    test('global mode also selects the global group', () {
      final profile = Profile.normal(
        label: 'p',
      ).copyWith(id: 1, currentGroupName: 'Manual');
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupActionProvider.overrideWith(TestSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      scoped.read(setupActionProvider.notifier).changeMode(Mode.global);

      expect(scoped.read(patchClashConfigProvider).mode, Mode.global);
      expect(
        scoped.read(currentProfileProvider)?.currentGroupName,
        GroupName.GLOBAL.name,
      );
    });
  });

  group('applyProfileDebounce', () {
    test('collapses a burst into a single apply', () async {
      final notifier = container.read(setupActionProvider.notifier);

      notifier.applyProfileDebounce(force: true);
      notifier.applyProfileDebounce(force: true);
      notifier.applyProfileDebounce(force: true);
      expect(action.applyProfileCalls, 0);

      await Future<void>.delayed(const Duration(milliseconds: 300));
      expect(action.applyProfileCalls, 1);
    });

    test('a forced apply stays forced when a plain one follows', () async {
      final notifier = container.read(setupActionProvider.notifier);

      notifier.applyProfileDebounce(force: true);
      notifier.applyProfileDebounce();
      await Future<void>.delayed(const Duration(milliseconds: 300));
      notifier.applyProfileDebounce();
      await Future<void>.delayed(const Duration(milliseconds: 300));

      expect(action.appliedForce, [true, false]);
    });

    test('a stop cancels a pending apply', () async {
      markInitialized();
      final notifier = container.read(setupActionProvider.notifier);

      notifier.applyProfileDebounce(force: true);
      await notifier.setRunning(false);

      await Future<void>.delayed(const Duration(milliseconds: 300));
      expect(action.applyProfileCalls, 0);

      notifier.applyProfileDebounce();
      await Future<void>.delayed(const Duration(milliseconds: 300));
      expect(action.appliedForce, [false]);
    });
  });

  group('applyIfGlobalRulesUsed', () {
    for (final (name, profile, applies) in [
      ('a profile without a script', Profile.normal(label: 'p'), true),
      (
        'a profile running a script',
        Profile.normal(label: 'p').copyWith(scriptId: 1),
        true,
      ),
      ('a custom profile', Profile.custom(label: 'p'), false),
    ]) {
      test('${applies ? 'applies' : 'leaves alone'} $name', () async {
        final setupAction = TestSetupAction();
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupActionProvider.overrideWith(() => setupAction),
          ],
        );
        addTearDown(scoped.dispose);

        scoped.read(setupActionProvider.notifier).applyIfGlobalRulesUsed();
        await Future<void>.delayed(const Duration(milliseconds: 300));

        expect(setupAction.applyProfileCalls, applies ? 1 : 0);
      });
    }
  });

  group('_setupConfig via the real SetupAction', () {
    late Directory tempDir;
    late AppliedConfig originalAppliedConfig;

    setUpAll(() async {
      tempDir = Directory.systemTemp.createTempSync('setup_action_test');
      await useAppPaths(tempDir);
      loadAppLocalizations(const Locale('en'));
      originalAppliedConfig = globalState.appliedConfig;
      globalState.packageInfo = PackageInfo(
        appName: 'FlClash',
        packageName: 'com.follow.clash',
        version: '0.0.0',
        buildNumber: '0',
      );
    });

    tearDownAll(() {
      try {
        tempDir.deleteSync(recursive: true);
      } catch (_) {}
    });

    tearDown(() {
      globalState.appliedConfig = originalAppliedConfig;
    });

    // profileId: null routes getProfile/setupState around the database and
    // Core.getConfig, isolating the behavior under test.
    const nullProfileSetupState = SetupState(
      profileId: null,
      profileLastUpdateDate: null,
      profileType: ProfileType.file,
      rules: [],
      proxyGroups: [],
      addedRules: [],
      script: null,
      overrides: ProfileOverrides(),
    );

    group('Android preparation', () {
      const channel = MethodChannel('$packageName/service');
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      late ProviderContainer scoped;
      late SetupAction setup;
      late MockCoreApi api;
      late _StubLifecycleCoreAction core;
      late List<MethodCall> messages;
      late Completer<SetupState> build;
      late Completer<void> building;
      late Completer<void> applying;
      late Completer<ConfigApplyResult> apply;
      late Completer<int?>? receipt;
      late Completer<VpnOptions>? options;
      late String? held;
      late int? snapshot;
      late Object? synced;
      late Object? running;

      List<String> names() => messages.map((m) => m.method).toList();
      int number(MethodCall m) => (m.arguments as Map)['revision'] as int;
      int expected(MethodCall m) => (m.arguments as Map)['expected'] as int;
      void network(String ssid) {
        scoped.read(currentSSIDProvider.notifier).value = ssid;
        setup.syncSuspend();
      }

      setUp(() async {
        Service.framesFactory = ({onSession}) =>
            FfiFrameChannel(library: FakeConcordLibrary.new);
        Service.resetInstance();
        await mockPreferences();
        messages = [];
        receipt = null;
        options = null;
        held = null;
        snapshot = null;
        build = Completer();
        building = Completer();
        applying = Completer();
        apply = Completer();
        synced = null;
        running = null;
        messenger.setMockMethodCallHandler(channel, (m) async {
          if (m.method == 'session') return null;
          if (m.method == 'syncState') {
            synced = json.decode(m.arguments as String)['vpnOptions'];
            if (held == 'syncState') await receipt!.future;
            return '';
          }
          messages.add(m);
          if (m.method == 'take' && held == 'refused take') {
            observations.seen = number(m);
            await observations.emit();
            return receipt!.future;
          }
          if (m.method == 'claim') await Future<void>.value();
          switch (m.method) {
            case 'stop' || 'rollback' || 'pause':
              running = null;
            case 'restart' when synced != null:
              running = synced;
            case 'start':
              running ??= synced;
          }
          final settled = running;
          await observations.command(
            m,
            settled == null
                ? null
                : {
                    'options': settled,
                    'startedAt': DateTime.now().millisecondsSinceEpoch,
                  },
          );
          if (m.method == held) return receipt!.future;
          if (m.method == 'restore') return snapshot;
          if (m.method == 'start' || m.method == 'cancel') return null;
          if (m.method == 'restart') return settled == null ? null : 0;
          return 0;
        });
        api = MockCoreApi();
        _stubPreview(api);
        when(() => api.resetTraffic()).thenAnswer((_) async {});
        when(() => api.providers()).thenAnswer((_) async => const []);
        when(() => api.lastWarnings()).thenAnswer((_) async => const []);
        when(() => _applied(api)).thenAnswer((_) {
          if (!applying.isCompleted) applying.complete();
          return apply.future;
        });
        final profile = Profile.normal(label: 'p');
        core = _StubLifecycleCoreAction();
        scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith((_, _) {
              if (!building.isCompleted) building.complete();
              return build.future;
            }),
            vpnOptionsProvider.overrideWith(
              (_) => options?.future ?? Future.value(defaultVpnOptions),
            ),
            coreHandlerProvider.overrideWithValue(
              CoreController.scoped(CoreLib.scoped(Service(), api: api)),
            ),
            coreActionProvider.overrideWith(() => core),
            commonActionProvider.overrideWith(TestCommonAction.new),
            excludeSSIDsProvider.overrideWithValue(const ['Office']),
          ],
        );
        globalState.container = scoped;
        scoped.read(initProvider.notifier).value = true;
        scoped.listen(patchClashConfigProvider, (_, _) {});
        setup = scoped.read(setupActionProvider.notifier);
        observations = _Observations();
        await observations.attach(scoped);
      });

      tearDown(() async {
        if (!build.isCompleted) build.complete(nullProfileSetupState);
        if (!apply.isCompleted) {
          apply.complete(const ConfigApplyResult(digest: 'd'));
        }
        await setup.setRunning(false);
        scoped.dispose();
        globalState.container = container;
        messenger.setMockMethodCallHandler(channel, null);
      });

      for (final pending in ['take', 'pause', 'resume']) {
        test('direct stop overtakes a held $pending receipt', () async {
          if (pending == 'resume') {
            scoped.read(currentSSIDProvider.notifier).value = 'Office';
          }
          await setup.setRunning(true);
          held = pending;
          receipt = Completer();
          Future<bool>? take;
          if (pending == 'take') {
            take = setup.takeServiceStart();
            await pumpEventQueue();
          } else {
            network(pending == 'resume' ? 'Home' : 'Office');
            await Future<void>.delayed(const Duration(milliseconds: 650));
          }
          expect(names().last, pending);
          final stop = setup.setRunning(false);
          await pumpEventQueue();
          final beforeReply = names();
          receipt!.complete(0);
          await stop;
          if (take != null) expect(await take, isFalse);
          await pumpEventQueue();
          expect(beforeReply.last, 'stop');
          expect(names().skipWhile((m) => m != pending), [
            pending,
            'stop',
            if (pending != 'pause') 'cancel',
          ]);
          expect(scoped.read(isStartProvider), isFalse);
        });
      }

      for (final pending in ['take', 'resume', 'pause']) {
        test(
          'the primary button stops even if $pending never answers',
          () async {
            if (pending == 'resume') {
              scoped.read(currentSSIDProvider.notifier).value = 'Office';
            }
            await setup.setRunning(true);
            held = pending;
            receipt = Completer();
            if (pending == 'take') {
              unawaited(setup.takeServiceStart());
              await pumpEventQueue();
            } else {
              network(pending == 'pause' ? 'Office' : 'Home');
              await Future<void>.delayed(const Duration(milliseconds: 650));
            }
            expect(names().last, pending);
            expect(scoped.read(isStartProvider), isTrue);
            scoped.read(coreStatusProvider.notifier).value =
                CoreStatus.disconnected;
            scoped.read(commonActionProvider.notifier).toggleRunning();
            expect(names().last, 'stop');
            await pumpEventQueue();
            expect(scoped.read(isStartProvider), isFalse);
            expect(names().skipWhile((m) => m != pending), [pending, 'stop']);
            verify(() => api.resetTraffic()).called(1);
          },
        );
      }

      for (final entering in [true, false]) {
        test(
          'SSID while observation is unavailable entering=$entering',
          () async {
            if (!entering) {
              scoped.read(currentSSIDProvider.notifier).value = 'Office';
            }
            await setup.setRunning(true);
            final owner = number(messages.last);
            scoped.read(androidServiceViewProvider.notifier).display(null);
            network(entering ? 'Office' : 'Home');
            await Future<void>.delayed(const Duration(milliseconds: 650));
            final beforeReplay = names();
            await observations.emit(paused: entering);
            await pumpEventQueue();
            expect(beforeReplay, [
              'claim',
              if (entering) ...[
                'start',
                'pause',
              ] else ...[
                'pause',
                'resume',
                'start',
              ],
            ]);
            expect(expected(messages[2]), owner);
            expect(names(), beforeReplay);
          },
        );
      }

      Future<VpnOptions> changeTarget(VpnOptions value) async {
        options = Completer()..complete(value);
        scoped.invalidate(vpnOptionsProvider);
        return (await scoped.read(vpnOptionsProvider.future)).effective;
      }

      for (final preload in [false, true]) {
        test('queued banner X cannot restart Y preload=$preload', () async {
          await setup.setRunning(true);
          final id = scoped.read(androidServiceViewProvider).last!.run!;
          final applyingCore = preload ? setup.restartCore() : null;
          if (preload) await building.future;
          final x = await changeTarget(defaultVpnOptions.copyWith(ipv6: true));
          held = 'refused take';
          receipt = Completer();
          final taking = setup.takeServiceStart();
          await pumpEventQueue();
          expect(names().last, 'take');
          final clicked = setup.restartVpn((id: id, options: x));
          await pumpEventQueue();
          final y = await changeTarget(
            defaultVpnOptions.copyWith(allowBypass: true),
          );
          expect(y, isNot(x));
          receipt!.complete(null);
          expect(await taking, isFalse);
          await clicked;
          if (applyingCore != null) {
            build.complete(nullProfileSetupState);
            apply.complete(const ConfigApplyResult(digest: 'd'));
            expect(await applyingCore, isTrue);
          }
          expect(names(), [
            'claim',
            'start',
            'take',
            if (preload) ...['resume', 'start'],
          ]);
          verifyNever(() => api.resetTraffic());
        });
      }

      for (final revert in [true, false]) {
        test(
          'banner requires both synced and current target revert=$revert',
          () async {
            await setup.setRunning(true);
            final id = scoped.read(androidServiceViewProvider).last!.run!;
            final x = await changeTarget(
              defaultVpnOptions.copyWith(ipv6: true),
            );
            final y = defaultVpnOptions.copyWith(allowBypass: true);
            final preparing = setup.restartCore();
            await building.future;
            await setup.restartVpn((id: id, options: x));
            if (revert) await changeTarget(y);
            held = 'syncState';
            receipt = Completer();
            build.complete(nullProfileSetupState);
            await applying.future;
            await pumpEventQueue();
            expect(
              VpnOptions.fromJson(synced as Map<String, dynamic>).effective,
              revert ? y.effective : x,
            );
            await changeTarget(revert ? x : y);
            held = null;
            receipt!.complete(0);
            apply.complete(const ConfigApplyResult(digest: 'd'));
            expect(await preparing, isTrue);
            expect(names(), ['claim', 'start', 'resume', 'start']);
            verifyNever(() => api.resetTraffic());
          },
        );
      }

      for (final change in ['options', 'session', 'none']) {
        test(
          'preload rechecks the clicked banner after $change changes',
          () async {
            await setup.setRunning(true);
            final id = scoped.read(androidServiceViewProvider).last!.run!;
            final applyingCore = setup.restartCore();
            await building.future;
            final x = await changeTarget(
              defaultVpnOptions.copyWith(ipv6: true),
            );
            await setup.restartVpn((id: id, options: x));
            if (change == 'options') {
              await changeTarget(defaultVpnOptions.copyWith(allowBypass: true));
            } else if (change == 'session') {
              final frames = Service().frames;
              addTearDown(frames.close);
              frames.connect();
            }
            build.complete(nullProfileSetupState);
            apply.complete(const ConfigApplyResult(digest: 'd'));
            expect(await applyingCore, isTrue);
            if (change == 'none') {
              expect(names(), ['claim', 'start', 'restart']);
              verify(() => api.resetTraffic()).called(1);
            } else {
              expect(names(), ['claim', 'start', 'resume', 'start']);
              verifyNever(() => api.resetTraffic());
            }
          },
        );
      }

      test('an accepted take owns delivery ahead of a stale restart', () async {
        await setup.setRunning(true);
        final old = scoped.read(androidServiceViewProvider).last!.run!;
        held = 'take';
        receipt = Completer();
        final take = setup.takeServiceStart();
        await pumpEventQueue();
        final attempt = setup.restartVpn((
          id: old,
          options: defaultVpnOptions.copyWith(ipv6: true).effective,
        ));
        await pumpEventQueue();
        expect(names(), ['claim', 'start', 'take']);
        receipt!.complete(0);
        expect(await take, isTrue);
        await attempt;
        await pumpEventQueue();
        expect(names(), ['claim', 'start', 'take', 'start']);
        expect(number(messages.last), number(messages[2]));
      });

      test(
        'rapid start taps merge until native intent and stop beats authorization',
        () async {
          options = Completer();
          final toggle = scoped
              .read(commonActionProvider.notifier)
              .toggleRunning;
          toggle();
          toggle();
          toggle();
          expect(scoped.read(androidServiceViewProvider).animation, isTrue);
          expect(scoped.read(isStartProvider), isFalse);
          await pumpEventQueue();
          expect(names(), ['claim']);
          expect(scoped.read(isStartProvider), isTrue);
          expect(scoped.read(runTimeProvider), isNull);
          toggle();
          await pumpEventQueue();
          options!.complete(defaultVpnOptions);
          await pumpEventQueue();
          expect(names(), ['claim', 'stop']);
          expect(scoped.read(isStartProvider), isFalse);
          expect(scoped.read(androidServiceViewProvider).animation, isNull);
        },
      );

      test(
        'disconnected service keeps proxy and the primary button only stops',
        () async {
          String proxy() => FlClashHttpOverrides.findProxyFor(
            scoped,
            Uri.https('example.test', '/'),
          );
          expect(proxy(), 'DIRECT');
          await setup.setRunning(true);
          final since = scoped.read(runTimeProvider);
          expect(since, isNotNull);
          scoped.read(coreStatusProvider.notifier).value =
              CoreStatus.disconnected;
          setup.onCoreLost();
          expect(scoped.read(runTimeProvider), since);
          expect(proxy(), startsWith('PROXY '));
          scoped.read(androidServiceViewProvider.notifier).display(null);
          expect(proxy(), startsWith('PROXY '));
          scoped.read(commonActionProvider.notifier).toggleRunning();
          await pumpEventQueue();
          expect(names(), ['claim', 'start', 'stop']);
          expect(core.lifecycleRestarts, 0);
          expect(proxy(), 'DIRECT');
        },
      );

      test('same mode reconnect keeps the clock until a real pause', () async {
        await setup.setRunning(true);
        final old = scoped.read(androidServiceViewProvider).last!;
        final since = scoped.read(runTimeProvider);
        setup.onCoreLost();
        final result = setup.restartCore();
        await building.future;
        build.complete(nullProfileSetupState);
        apply.complete(const ConfigApplyResult(digest: 'd'));
        expect(await result, isTrue);
        expect(scoped.read(androidServiceViewProvider).last!.run, old.run);
        expect(scoped.read(runTimeProvider), since);
        expect(core.lifecycleRestarts, 1);
        network('Office');
        await Future<void>.delayed(const Duration(milliseconds: 650));
        expect(scoped.read(isStartProvider), isTrue);
        expect(scoped.read(runTimeProvider), isNull);
        expect(
          FlClashHttpOverrides.findProxyFor(
            scoped,
            Uri.https('example.test', '/'),
          ),
          'DIRECT',
        );
      });

      test(
        'a delivered VPN restart is consumed before a Core restart',
        () async {
          await setup.setRunning(true);
          await setup.restartVpn((
            id: scoped.read(androidServiceViewProvider).last!.run!,
            options: await changeTarget(defaultVpnOptions.copyWith(ipv6: true)),
          ));
          expect(names(), ['claim', 'start', 'restart']);
          final result = setup.restartCore();
          await building.future;
          build.complete(nullProfileSetupState);
          apply.complete(const ConfigApplyResult(digest: 'd'));
          expect(await result, isTrue);
          expect(names(), ['claim', 'start', 'restart', 'resume', 'start']);
          expect(expected(messages[3]), number(messages[0]));
          expect(number(messages.last), number(messages[3]));
          verify(() => api.resetTraffic()).called(1);
        },
      );

      test('an SSID pause consumes the previous VPN restart', () async {
        await setup.setRunning(true);
        await setup.restartVpn((
          id: scoped.read(androidServiceViewProvider).last!.run!,
          options: await changeTarget(defaultVpnOptions.copyWith(ipv6: true)),
        ));
        network('Office');
        await Future<void>.delayed(const Duration(milliseconds: 650));
        network('Home');
        await Future<void>.delayed(const Duration(milliseconds: 650));
        expect(names(), [
          'claim',
          'start',
          'restart',
          'pause',
          'resume',
          'start',
        ]);
        verify(() => api.resetTraffic()).called(1);
      });

      test('a VPN restart taking over preparation is delivered once', () async {
        await setup.setRunning(true);
        final result = setup.restartCore();
        await building.future;
        await setup.restartVpn((
          id: scoped.read(androidServiceViewProvider).last!.run!,
          options: await changeTarget(defaultVpnOptions.copyWith(ipv6: true)),
        ));
        expect(names(), ['claim', 'start']);
        build.complete(nullProfileSetupState);
        apply.complete(const ConfigApplyResult(digest: 'd'));
        expect(await result, isTrue);
        expect(names(), ['claim', 'start', 'restart']);
        expect(expected(messages.last), number(messages[0]));
        verify(() => api.resetTraffic()).called(1);
      });

      for (final restart in [false, true]) {
        test(
          'only the replacement passes preload before apply ends (restart $restart)',
          () async {
            if (restart) setup.resumeOnRestart();
            final result = restart
                ? setup.restartCore()
                : setup.setRunning(true, initialize: true);
            await building.future;
            await setup.setRunning(false);
            await setup.setRunning(true);
            await pumpEventQueue();
            expect(names(), ['claim', 'stop', 'claim']);
            build.complete(nullProfileSetupState);
            await applying.future;
            await pumpEventQueue();
            expect(names(), ['claim', 'stop', 'claim', 'start']);
            expect(number(messages.last), number(messages[2]));
            apply.complete(const ConfigApplyResult(digest: 'd'));
            expect(await result, isTrue);
          },
        );
      }

      for (final restart in [true, false]) {
        test(
          'a pending take is settled before preload (restart $restart)',
          () async {
            held = 'take';
            receipt = Completer();
            if (restart) setup.resumeOnRestart();
            final result = restart
                ? setup.restartCore()
                : setup.setRunning(true, initialize: true);
            await building.future;
            await setup.setRunning(false);
            final taking = setup.takeServiceStart();
            await pumpEventQueue();
            build.complete(nullProfileSetupState);
            await applying.future;
            await pumpEventQueue();
            expect(names(), ['claim', 'stop', 'take']);
            receipt!.complete(0);
            expect(await taking, isTrue);
            await pumpEventQueue();
            expect(names(), ['claim', 'stop', 'take', 'start']);
            expect(number(messages.last), number(messages[2]));
            apply.complete(const ConfigApplyResult(digest: 'd'));
            expect(await result, isTrue);
          },
        );
      }

      test(
        'disconnected click claims before relaunch and a stop stays final',
        () async {
          final launch = core.restartGate = Completer<void>();
          scoped.read(coreStatusProvider.notifier).value =
              CoreStatus.disconnected;
          scoped.read(commonActionProvider.notifier).toggleRunning();
          await pumpEventQueue();
          expect(names(), ['claim']);
          expect(core.lifecycleRestarts, 1);
          await observations.stopped(number(messages.first));
          expect(
            await setup.resetTrafficOnServiceStop(number(messages.first)),
            isTrue,
          );
          launch.complete();
          build.complete(nullProfileSetupState);
          apply.complete(const ConfigApplyResult(digest: 'd'));
          await setup.restartCore();
          expect(names(), ['claim']);
        },
      );

      test(
        'Tailnet rechecks the FFI generation while the VPN stays up',
        () async {
          scoped.listen(tailscaleSettingProvider, (_, _) {});
          scoped.read(tailscaleSettingProvider.notifier).value =
              const Tailscale(enable: true, hostname: 'desk');
          await setup.setRunning(true);
          final frames = Service().frames;
          addTearDown(frames.close);
          final prompted = Completer<void>();
          final choice = Completer<bool>();
          final editing = setup.updateTailnet(
            (s) => s.ephemeral,
            (s) => s.copyWith(ephemeral: true),
            confirm: (_, _, _) {
              prompted.complete();
              return choice.future;
            },
          );
          await prompted.future;
          frames.connect();
          choice.complete(true);
          await editing;
          expect(scoped.read(tailscaleSettingProvider).ephemeral, isFalse);
        },
      );

      test(
        'Tailnet waits for the Android stop receipt before allowing an idle edit',
        () async {
          scoped.listen(tailscaleSettingProvider, (_, _) {});
          final settings = scoped.read(tailscaleSettingProvider.notifier);
          settings.value = const Tailscale(enable: true, hostname: 'desk');
          var prompts = 0;
          Future<void> edit() => setup.updateTailnet(
            (s) => s.ephemeral,
            (s) => s.copyWith(ephemeral: true),
            confirm: (_, _, _) async {
              prompts++;
              return false;
            },
          );
          held = 'stop';
          receipt = Completer();
          final stop = setup.setRunning(false);
          await pumpEventQueue();
          await edit();
          final pending = (
            prompts,
            scoped.read(tailscaleSettingProvider).ephemeral,
          );
          receipt!.complete(0);
          await stop;
          expect(pending, (1, false));
          await observations.emit(settled: false);
          await edit();
          expect(prompts, 2);
          expect(scoped.read(tailscaleSettingProvider).ephemeral, isFalse);
          await observations.emit();
          await edit();
          expect(prompts, 2);
          expect(scoped.read(tailscaleSettingProvider).ephemeral, isTrue);
        },
      );

      test(
        'a stop already in the old Dart queue can clear later global samples',
        () async {
          var globalBytes = 100;
          when(() => api.resetTraffic()).thenAnswer((_) async {
            globalBytes = 0;
          });
          final old = Service();
          final adoptions = <bool>[];
          final listener = _AdoptingListener(setup, adoptions);
          old.addListener(listener);
          addTearDown(() => old.removeListener(listener));
          await setup.setRunning(true);
          final revision = number(messages.last);
          held = 'take';
          receipt = Completer();
          final taking = setup.takeServiceStart();
          await pumpEventQueue();
          await reportStopped(revision, observe: false);
          expect(adoptions, isEmpty);
          expect(globalBytes, 100);

          Service.resetInstance();
          expect(Service(), isNot(same(old)));
          globalBytes = 37;
          receipt!.complete(null);
          expect(await taking, isFalse);
          await pumpEventQueue();
          expect(adoptions, [true]);
          expect(globalBytes, 0);
          verify(() => api.resetTraffic()).called(1);
        },
      );

      test(
        'a pending rollback receipt cannot obstruct or stop a replacement',
        () async {
          held = 'rollback';
          receipt = Completer();
          final result = setup.setRunning(true, initialize: true);
          build.complete(nullProfileSetupState);
          await applying.future;
          await pumpEventQueue();
          apply.completeError(StateError('rejected'));
          await pumpEventQueue();
          expect(names().last, 'rollback');
          final taking = setup.takeServiceStart();
          await pumpEventQueue();
          final beforeReply = names();
          receipt!.complete(0);
          expect(await result, isFalse);
          expect(await taking, isTrue);
          expect(beforeReply, ['claim', 'start', 'rollback', 'take', 'start']);
          expect(scoped.read(isStartProvider), isTrue);
        },
      );

      test('restore leaves the queue free for a newer system start', () async {
        held = 'restore';
        receipt = Completer();
        final result = setup.initStatus();
        final taking = setup.takeServiceStart();
        await pumpEventQueue();
        final beforeReply = names();
        receipt!.complete(1000);
        build.complete(nullProfileSetupState);
        apply.complete(const ConfigApplyResult(digest: 'd'));
        expect(await taking, isTrue);
        await result;
        expect(beforeReply, ['restore', 'take', 'start']);
        expect(
          await setup.resetTrafficOnServiceStop(number(messages.first)),
          isFalse,
        );
        expect(names(), beforeReply);
        expect(number(messages.last), number(messages[1]));
        expect(scoped.read(isStartProvider), isTrue);
      });

      test('a restored run can pause on an excluded SSID', () async {
        held = 'restore';
        receipt = Completer();
        final result = setup.initStatus();
        scoped.read(currentSSIDProvider.notifier).value = 'Office';
        receipt!.complete(1000);
        await building.future;
        build.complete(nullProfileSetupState);
        apply.complete(const ConfigApplyResult(digest: 'd'));
        await result;
        expect(names(), ['restore', 'pause']);
        expect(expected(messages.last), number(messages.first));
      });

      test('a late snapshot cannot overwrite an explicit start', () async {
        held = 'restore';
        receipt = Completer();
        final original = setup.initStatus();
        final next = setup.setRunning(true, initialize: true);
        receipt!.complete(1);
        await building.future;
        build.complete(nullProfileSetupState);
        apply.complete(const ConfigApplyResult(digest: 'd'));
        await Future.wait<void>([original, next.then((_) {})]);
        expect(names(), ['restore', 'claim', 'start']);
        expect(number(messages.last), number(messages[1]));
      });

      for (final (event, time, replace) in [
        ('stop', null, false),
        ('stop with a late run', 1000, false),
        ('stop with explicit initialization', null, true),
      ]) {
        test(
          'a $event queued ahead of the restore receipt keeps one setup',
          () async {
            scoped.read(initProvider.notifier).value = false;
            scoped.read(appSettingProvider.notifier).value =
                const AppSettingProps(autoRun: false);
            final adoptions = <bool>[];
            final listener = _AdoptingListener(setup, adoptions);
            Service().addListener(listener);
            addTearDown(() => Service().removeListener(listener));
            held = 'restore';
            receipt = Completer();
            final result = setup.initStatus().whenComplete(() {
              scoped.read(initProvider.notifier).value = true;
            });
            final restore = messages.single;
            expect((restore.arguments as Map)['autoRun'], isNot(true));
            await reportStopped(number(restore));
            expect(adoptions, [true]);
            expect(
              await setup.resetTrafficOnServiceStop(number(restore)),
              isFalse,
            );
            final next = replace
                ? setup.setRunning(true, initialize: true)
                : null;
            receipt!.complete(time);
            build.complete(nullProfileSetupState);
            await Future.any([applying.future, result]);
            await pumpEventQueue();
            final early = scoped.read(initProvider);
            apply.complete(const ConfigApplyResult(digest: 'd'));
            await result;
            if (next != null) expect(await next, isTrue);
            expect(early, isFalse);
            expect(scoped.read(initProvider), isTrue);
            verify(() => _applied(api)).called(1);
            expect(
              names(),
              replace ? ['restore', 'claim', 'start'] : ['restore'],
            );
            expect(scoped.read(isStartProvider), replace);
          },
        );
      }

      for (final entry in ['auto', 'adopt', 'relaunch', 'click']) {
        test('rollback on $entry follows the resumed receipt', () async {
          scoped.read(currentSSIDProvider.notifier).value = 'Office';
          Future<void> begin() async {
            if (entry == 'auto' || entry == 'adopt') {
              snapshot = entry == 'auto' ? 0 : 1000;
              await setup.initStatus();
            } else if (entry == 'click') {
              scoped.read(coreStatusProvider.notifier).value =
                  CoreStatus.disconnected;
              scoped.read(commonActionProvider.notifier).toggleRunning();
              await setup.restartCore();
            } else {
              setup.resumeOnRestart();
              await setup.restartCore();
            }
          }

          final result = begin();
          await building.future;
          build.complete(nullProfileSetupState);
          await applying.future;
          await pumpEventQueue();
          expect(names().last, 'pause');
          network('Home');
          await Future<void>.delayed(const Duration(milliseconds: 650));
          expect(names().last, 'start');
          final resumed = number(messages.last);
          apply.completeError(StateError('rejected'));
          await result;
          expect(names().last, 'rollback');
          expect(expected(messages.last), resumed);
          expect(scoped.read(isStartProvider), isFalse);
        });
      }

      for (final time in [0, 1000]) {
        test(
          'restore $time cannot reopen after a stop in configuration',
          () async {
            snapshot = time;
            final result = setup.initStatus();
            await building.future;
            expect(names(), ['restore']);
            await observations.stopped(number(messages.first));
            expect(
              await setup.resetTrafficOnServiceStop(number(messages.first)),
              isTrue,
            );
            build.complete(nullProfileSetupState);
            apply.complete(const ConfigApplyResult(digest: 'd'));
            await result;
            expect(names(), ['restore']);
            expect(scoped.read(isStartProvider), isFalse);
          },
        );
      }

      test(
        'a short SSID exclusion as options arrive cannot strand a pending auto start',
        () async {
          scoped.read(appSettingProvider.notifier).value =
              const AppSettingProps(autoRun: true);
          snapshot = 0;
          options = Completer();
          final result = setup.initStatus();
          expect((messages.single.arguments as Map)['autoRun'], isTrue);
          await building.future;
          build.complete(nullProfileSetupState);
          await applying.future;
          await pumpEventQueue();
          network('Office');
          options!.complete(defaultVpnOptions);
          await pumpEventQueue();
          network('Home');
          await Future<void>.delayed(const Duration(milliseconds: 650));
          expect(names(), ['restore', 'pause', 'resume', 'start']);
          expect(number(messages.last), number(messages[2]));
          apply.complete(const ConfigApplyResult(digest: 'd'));
          await result;
        },
      );

      test('leaving before preload resumes only after building', () async {
        final result = setup.setRunning(true, initialize: true);
        await building.future;
        network('Office');
        await Future<void>.delayed(const Duration(milliseconds: 650));
        network('Home');
        await Future<void>.delayed(const Duration(milliseconds: 650));
        expect(names(), ['claim', 'pause']);
        build.complete(nullProfileSetupState);
        await applying.future;
        await pumpEventQueue();
        expect(names(), ['claim', 'pause', 'resume', 'start']);
        apply.complete(const ConfigApplyResult(digest: 'd'));
        expect(await result, isTrue);
      });

      for (final stage in [
        'receipt',
        'options',
        'running',
        'replaced',
        'rollback first',
      ]) {
        test(
          'apply failure follows policy only within its own request at $stage',
          () async {
            scoped.read(currentSSIDProvider.notifier).value = 'Office';
            final result = setup.setRunning(true, initialize: true);
            await building.future;
            build.complete(nullProfileSetupState);
            await applying.future;
            await pumpEventQueue();
            expect(names(), ['claim', 'pause']);
            if (stage == 'receipt') {
              held = 'resume';
              receipt = Completer();
            }
            if (stage == 'options' || stage == 'receipt') {
              options = Completer();
              scoped.invalidate(vpnOptionsProvider);
            }
            network('Home');
            if (stage != 'rollback first') {
              await Future<void>.delayed(const Duration(milliseconds: 650));
              expect(names(), contains('resume'));
              expect(expected(messages[2]), number(messages[1]));
            }
            if (stage == 'running' || stage == 'replaced') {
              expect(names().last, 'start');
              if (stage == 'replaced') await setup.setRunning(true);
            }
            apply.completeError(StateError('rejected'));
            await pumpEventQueue();
            if (stage == 'receipt') {
              expect(names(), isNot(contains('rollback')));
              receipt!.complete(0);
            }
            expect(await result, isFalse);
            options?.complete(defaultVpnOptions);
            await pumpEventQueue();
            if (stage == 'replaced') {
              expect(names().last, 'start');
              expect(names(), isNot(contains('rollback')));
              expect(scoped.read(isStartProvider), isTrue);
            } else {
              expect(names().last, 'rollback');
              verify(() => api.resetTraffic()).called(1);
              expect(
                expected(messages.last),
                number(messages[stage == 'rollback first' ? 1 : 2]),
              );
              expect(scoped.read(isStartProvider), isFalse);
            }
          },
        );
      }
    });

    group('subscription inbounds', () {
      const profileId = 7;

      SetupState stateOf(ProfileType type, {required bool trusted}) =>
          nullProfileSetupState.copyWith(
            profileId: profileId,
            profileType: type,
            trustInbounds: trusted,
          );

      CoreMocks mocksReading() {
        final mocks = coreMocks();
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((_) async => _previewed());
        return mocks;
      }

      Future<Recipe> recipeOf(
        ProfileType type, {
        bool trusted = false,
        bool developerBuild = false,
      }) async {
        final mocks = mocksReading();
        final scoped = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
            isDeveloperBuildProvider.overrideWithValue(developerBuild),
          ],
        );
        addTearDown(scoped.dispose);
        final built = await _previewedRecipe(
          scoped,
          mocks.api,
          stateOf(type, trusted: trusted),
          _inputs(),
        );
        return built;
      }

      test('of a subscription are closed with its system changes', () async {
        final recipe = await recipeOf(ProfileType.url);

        expect(
          [recipe.inbounds, recipe.system, recipe.hostEffects],
          [false, false, true],
        );
      });

      test('of a trusted subscription stay, and nothing else does', () async {
        final recipe = await recipeOf(ProfileType.url, trusted: true);

        expect([recipe.inbounds, recipe.system], [true, false]);
      });

      test('a Developer build keeps every profile off the host', () async {
        for (final type in [ProfileType.url, ProfileType.file]) {
          final recipe = await recipeOf(
            type,
            trusted: true,
            developerBuild: true,
          );

          expect(recipe.hostEffects, isFalse, reason: '$type');
        }
      });

      test('of a local profile are left as written', () async {
        final recipe = await recipeOf(ProfileType.file);

        expect([recipe.inbounds, recipe.system], [true, true]);
      });

      test('that an apply drops are reported until it keeps them', () async {
        await mockPreferences();
        addTearDown(() => mockPreferences());
        var trusted = false;
        final mocks = mocksReading();
        when(() => _applied(mocks.api)).thenAnswer(
          (_) async => ConfigApplyResult(
            compose: ComposeReport(inbounds: trusted ? 0 : 5),
          ),
        );
        when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(
              () => TestProfiles([
                const Profile(id: profileId, autoUpdateDuration: Duration.zero),
              ]),
            ),
            currentProfileIdProvider.overrideWithBuild((_, _) => profileId),
            setupStateProvider.overrideWith(
              (_, _) => stateOf(ProfileType.url, trusted: trusted),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        final reported = <IgnoredInboundsNotice?>[];
        scoped.listen(ignoredInboundsProvider, (_, next) => reported.add(next));
        final setup = scoped.read(setupActionProvider.notifier);

        await setup.applyProfile(force: true);
        await setup.applyProfile(force: true);
        expect(reported, [(profileId: profileId, count: 5)]);

        trusted = true;
        scoped.invalidate(setupStateProvider(profileId));
        await setup.applyProfile(force: true);
        expect(reported.last, isNull);
      });
    });

    test(
      'a refresh failure still applies and hands the start its listeners',
      () async {
        final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
        final mocks = coreMocks();
        when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(_ListeningSetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);

        final action =
            scoped.read(setupActionProvider.notifier) as _ListeningSetupAction;

        expect(await action.setRunning(true, initialize: true), isTrue);

        expect(action.listening, [true]);
        verify(() => _applied(mocks.api)).called(1);
      },
    );

    test('D1 an apply the core took is settled though the start fails to '
        'hand its listeners over, and the start still fails', () async {
      final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
      final mocks = coreMocks();
      when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
      when(
        () => _applied(mocks.api),
      ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(_ListeningSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final appliedConfig = globalState.appliedConfig;
      addTearDown(() => globalState.appliedConfig = appliedConfig);
      globalState.appliedConfig = const AppliedUnknown();

      final action =
          scoped.read(setupActionProvider.notifier) as _ListeningSetupAction
            ..handoffFailure = StateError('handoff failed');

      expect(await action.setRunning(true, initialize: true), isFalse);

      verify(() => _applied(mocks.api)).called(1);
      expect(globalState.appliedConfig, isA<AppliedRunning>());
      expect(action.listening, [true, false]);
      expect(scoped.read(runTimeProvider), isNull);
    });

    test('F2209 a missing config is still fetched after its details were '
        'read', () async {
      final overrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = overrides);
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));
      server.listen((request) async {
        request.response.write('proxies: []');
        await request.response.close();
      });
      final profile = Profile.normal(
        label: 'p',
        url: 'http://127.0.0.1:${server.port}/u',
      );
      final mocks = coreMocks();
      when(
        () => _applied(mocks.api),
      ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
      when(
        () => mocks.api.checkFile(),
      ).thenAnswer((_) async => const ProfilePreview());
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.listen(currentProfileIdProvider, (_, _) {});
      final file = await profile.file;
      expect(await file.getFileInfo(), isNull);

      await scoped.read(setupActionProvider.notifier).applyProfile(force: true);

      expect(await file.readAsString(), 'proxies: []');
      expect(scoped.read(profilesProvider).single.lastUpdateDate, isNotNull);
    });

    for (final change in ['deleted', 'moved']) {
      test('F2194 a profile $change while its missing file downloads stays '
          'that way', () async {
        final overrides = HttpOverrides.current;
        HttpOverrides.global = null;
        addTearDown(() => HttpOverrides.global = overrides);
        final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
        final arrived = Completer<void>();
        final release = Completer<void>();
        addTearDown(() async {
          if (!release.isCompleted) release.complete();
          await server.close(force: true);
        });
        server.listen((request) async {
          arrived.complete();
          await release.future;
          request.response.write('proxies: []');
          await request.response.close();
        });
        final other = Profile.normal(label: 'other');
        final profile = Profile.normal(
          label: 'p',
          url: 'http://127.0.0.1:${server.port}/u',
        );
        final file = File(await appPath.getProfilePath('${profile.id}'));
        final mocks = coreMocks();
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        when(
          () => mocks.api.checkFile(),
        ).thenAnswer((_) async => const ProfilePreview());
        when(() => mocks.api.clearEffect(any())).thenAnswer((_) async {});
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([other, profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.listen(currentProfileIdProvider, (_, _) {});

        final applying = scoped
            .read(setupActionProvider.notifier)
            .applyProfile(force: true);
        await arrived.future;
        final moved = profile.copyWith(url: 'http://127.0.0.1:9/v');
        if (change == 'deleted') {
          await scoped
              .read(profilesActionProvider.notifier)
              .deleteProfile(profile.id);
        } else {
          scoped.read(profilesProvider.notifier).put(moved);
        }
        release.complete();
        await applying;

        expect(
          scoped.read(profilesProvider),
          change == 'deleted' ? [other] : [other, moved],
        );
        expect(await file.exists(), isFalse);
        expect(
          scoped.read(currentProfileIdProvider),
          change == 'deleted' ? other.id : profile.id,
        );
      });
    }

    test(
      'provider directories it cannot create leave the config applied',
      () async {
        final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
        final providersRoot = File(await appPath.getProvidersRootPath());
        final earlierRoot = Directory(providersRoot.path);
        if (await earlierRoot.exists()) {
          await earlierRoot.delete(recursive: true);
        }
        await providersRoot.parent.create(recursive: true);
        await providersRoot.writeAsString('');
        addTearDown(() => providersRoot.delete());
        final mocks = coreMocks();
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);

        final succeeded = await scoped
            .read(setupActionProvider.notifier)
            .applyProfile(force: true);

        expect(succeeded, isTrue);
        verify(() => _applied(mocks.api)).called(1);
      },
    );

    test(
      'a config the Core took carries the external controller and the '
      'host credential, which the Core never reads from the profile',
      () async {
        final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
        final mocks = coreMocks();
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
        when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
            hostCredentialProvider.overrideWithValue('h:s'),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.listen(patchClashConfigProvider, (_, _) {});
        scoped
            .read(patchClashConfigProvider.notifier)
            .value = const PatchClashConfig(
          externalController: ExternalControllerStatus.open,
          secret: 's',
        );

        expect(
          await scoped
              .read(setupActionProvider.notifier)
              .applyProfile(force: true),
          isTrue,
        );

        final host =
            verify(
                  () => mocks.api.applyConfig(
                    profile: any(named: 'profile'),
                    selection: any(named: 'selection'),
                    options: any(named: 'options'),
                    host: captureAny(named: 'host'),
                    tailscaleInbound: any(named: 'tailscaleInbound'),
                  ),
                ).captured.single
                as HostSettings;
        expect(host.externalController, '127.0.0.1:9090');
        expect(host.secret, 's');
        expect(host.hostCredential, 'h:s');
        verifyNever(() => mocks.api.patchConfig(any()));
      },
    );

    test('a resume that finds the config already applied still hands the '
        'Core the external controller and the host credential', () async {
      final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
      final mocks = coreMocks();
      when(
        () => _applied(mocks.api),
      ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
      when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
      when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
          hostCredentialProvider.overrideWithValue('h:s'),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.listen(patchClashConfigProvider, (_, _) {});
      scoped
          .read(patchClashConfigProvider.notifier)
          .value = const PatchClashConfig(
        externalController: ExternalControllerStatus.open,
        secret: 's',
      );
      final action = scoped.read(setupActionProvider.notifier);
      expect(await action.applyProfile(force: true), isTrue);
      clearInteractions(mocks.api);

      expect(await action.applyProfile(), isTrue);

      verifyNever(() => _applied(mocks.api));
      final patch =
          verify(() => mocks.api.patchConfig(captureAny())).captured.single
              as ConfigPatch;
      expect(patch.host?.externalController, '127.0.0.1:9090');
      expect(patch.host?.secret, 's');
      expect(patch.host?.hostCredential, 'h:s');
      expect(
        (patch.toJson()['options']! as Map).containsKey('mitmTrustedCa'),
        isFalse,
        reason: 'options without it give the CA trust back to the config',
      );
    });

    test('the warnings of a setup are kept, whether the Core took it or '
        'rejected it', () async {
      final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
      final mocks = coreMocks();
      const warningInfo = WarningInfo(
        level: 'warning',
        path: 'proxies[1]',
        message: 'unsupported',
      );
      const warning = ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'proxies[1]',
        message: 'unsupported',
      );
      var rejecting = false;
      var currentWarnings = <WarningInfo>[warningInfo];
      when(() => _applied(mocks.api)).thenAnswer((_) async {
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
        return const ConfigApplyResult(digest: 'd');
      });
      when(
        () => mocks.api.lastWarnings(),
      ).thenAnswer((_) async => currentWarnings);
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      final setupAction = scoped.read(setupActionProvider.notifier);

      expect(await setupAction.applyProfile(force: true), isTrue);
      expect(scoped.read(configWarningsStateProvider), [warning]);

      final banners = <String>[];
      final print = debugPrint;
      debugPrint = (message, {wrapWidth}) => banners.add(message ?? '');
      addTearDown(() => debugPrint = print);

      rejecting = true;
      currentWarnings = const [];
      expect(await setupAction.applyProfile(force: true), isFalse);
      expect(scoped.read(configWarningsStateProvider), isEmpty);
      expect(
        banners,
        contains('[APP] banner: rules[0] error: proxy [Missing] not found'),
      );
    });

    test('a rejected config on a start clears stale warnings, marks '
        'sync rejected, and shows the rejection message', () async {
      final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
      final mocks = coreMocks();
      when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
      when(
        () => mocks.api.watchTraffic(intervalMs: any(named: 'intervalMs')),
      ).thenAnswer((_) => const Stream.empty());
      const warningInfo = WarningInfo(
        level: 'warning',
        path: 'inbound-tfo',
        message: 'unsupported',
      );
      const warning = ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'inbound-tfo',
        message: 'unsupported',
      );
      var rejecting = false;
      var currentWarnings = <WarningInfo>[warningInfo];
      when(() => _applied(mocks.api)).thenAnswer((_) async {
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
        return const ConfigApplyResult(digest: 'd');
      });
      when(
        () => mocks.api.lastWarnings(),
      ).thenAnswer((_) async => currentWarnings);
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(_ListeningSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      final setupAction =
          scoped.read(setupActionProvider.notifier) as _ListeningSetupAction;

      expect(await setupAction.applyProfile(force: true), isTrue);
      expect(scoped.read(configWarningsStateProvider), [warning]);

      final banners = <String>[];
      final print = debugPrint;
      debugPrint = (message, {wrapWidth}) => banners.add(message ?? '');
      addTearDown(() => debugPrint = print);

      rejecting = true;
      currentWarnings = const [];
      expect(await setupAction.setRunning(true, initialize: true), isFalse);
      expect(setupAction.listening.first, isTrue);
      expect(scoped.read(coreStateSyncProvider).rejected, isTrue);
      expect(scoped.read(configWarningsStateProvider), isEmpty);
      expect(
        banners,
        contains('[APP] banner: rules[0] error: proxy [Missing] not found'),
      );
      expect(
        banners.where((line) => line.contains('ParallelWaitError')),
        isEmpty,
      );
    });

    test(
      'an apply that succeeds while the start handoff fails clears rejected and '
      'resumes state sync',
      () async {
        final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
        final mocks = coreMocks();
        when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
        when(
          () => mocks.api.watchTraffic(intervalMs: any(named: 'intervalMs')),
        ).thenAnswer((_) => const Stream.empty());
        var rejecting = true;
        when(() => _applied(mocks.api)).thenAnswer((_) async {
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
          return const ConfigApplyResult(digest: 'd');
        });
        when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(_ListeningSetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
        final setupAction =
            scoped.read(setupActionProvider.notifier) as _ListeningSetupAction;
        final sync = scoped.read(coreStateSyncProvider);

        expect(await setupAction.applyProfile(force: true), isFalse);
        expect(sync.rejected, isTrue);
        expect(sync.resync(), isNull);

        rejecting = false;
        setupAction.handoffFailure = StateError('vpn refused');
        expect(await setupAction.setRunning(true, initialize: true), isFalse);
        expect(sync.rejected, isFalse);
        expect(sync.profileId, profile.id);
        expect(sync.resync(), isNotNull);
      },
    );

    test('a profile build failure that applies empty config while '
        'the start\'s handoff fails marks sync rejected', () async {
      await mockPreferences();
      addTearDown(() => mockPreferences());
      final profile = Profile.normal(label: 'broken');
      final mocks = coreMocks();
      when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenThrow(Exception('broken yaml'));
      when(
        () => _applied(mocks.api),
      ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, profileId) =>
                nullProfileSetupState.copyWith(profileId: profileId),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(_ListeningSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final sync = scoped.read(coreStateSyncProvider);

      final action =
          scoped.read(setupActionProvider.notifier) as _ListeningSetupAction
            ..handoffFailure = StateError('vpn refused');
      expect(await action.setRunning(true, initialize: true), isFalse);
      expect(sync.rejected, isTrue);
      expect(sync.profileId, isNull);
      expect(sync.resync(), isNull);
    });

    test(
      'a fallback the Core took while the start handoff fails is recorded as '
      'a fallback',
      () async {
        await mockPreferences();
        addTearDown(() => mockPreferences());
        final profile = Profile.normal(label: 'broken');
        final mocks = coreMocks();
        when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenThrow(Exception('broken yaml'));
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  nullProfileSetupState.copyWith(profileId: profileId),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(_ListeningSetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);

        final action =
            scoped.read(setupActionProvider.notifier) as _ListeningSetupAction
              ..handoffFailure = StateError('vpn refused');
        expect(await action.setRunning(true, initialize: true), isFalse);

        expect(globalState.appliedConfig, isA<AppliedFallback>());
      },
    );

    test('a resume that finds the config already applied still shows the '
        'warnings the Core kept from it', () async {
      final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
      final mocks = coreMocks();
      when(
        () => _applied(mocks.api),
      ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
      when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
      when(() => mocks.api.lastWarnings()).thenAnswer(
        (_) async => const [
          WarningInfo(level: 'warning', path: 'proxies[1]', message: 'x'),
        ],
      );
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      final action = scoped.read(setupActionProvider.notifier);
      expect(await action.applyProfile(force: true), isTrue);
      scoped.read(configWarningsStateProvider.notifier).value = const [];
      clearInteractions(mocks.api);

      expect(await action.applyProfile(), isTrue);

      verifyNever(() => _applied(mocks.api));
      expect(scoped.read(configWarningsStateProvider), const [
        ConfigWarning(
          level: ConfigWarningLevel.warning,
          path: 'proxies[1]',
          message: 'x',
        ),
      ]);
    });

    test('a setup against a Core marked stopped leaves no warnings beside '
        'it', () async {
      final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
      final mocks = coreMocks();
      when(
        () => _applied(mocks.api),
      ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
      when(() => mocks.api.lastWarnings()).thenAnswer(
        (_) async => const [
          WarningInfo(level: 'warning', path: 'proxies[1]', message: 'x'),
        ],
      );
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      expect(
        await scoped.read(setupActionProvider.notifier).applyProfile(),
        isTrue,
      );
      expect(scoped.read(coreStatusProvider), CoreStatus.disconnected);
      expect(scoped.read(configWarningsStateProvider), isEmpty);
    });

    test(
      'a Core that cannot report warnings leaves the setup applied',
      () async {
        final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
        final mocks = coreMocks();
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        when(() => mocks.api.lastWarnings()).thenThrow(
          const CoreMethodException(code: 'core_unavailable', message: 'gone'),
        );
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);

        expect(
          await scoped
              .read(setupActionProvider.notifier)
              .applyProfile(force: true),
          isTrue,
        );
        expect(scoped.read(configWarningsStateProvider), isEmpty);
      },
    );

    test(
      'a profile that fails to build has the Core install its fallback',
      () async {
        await mockPreferences();
        addTearDown(() => mockPreferences());
        final profile = Profile.normal(label: 'p');
        final mocks = coreMocks();
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenThrow(Exception('broken yaml'));
        ApplyProfile? pushed;
        when(() => _applied(mocks.api)).thenAnswer((call) async {
          pushed = call.namedArguments[#profile] as ApplyProfile;
          return const ConfigApplyResult(digest: 'd');
        });
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  nullProfileSetupState.copyWith(profileId: profileId),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        var resyncs = 0;
        final sync = scoped.read(coreStateSyncProvider);
        sync.onApplied = () {
          if (sync.resync() != null) {
            resyncs++;
          }
        };

        final succeeded = await scoped
            .read(setupActionProvider.notifier)
            .applyProfile(force: true);

        expect(succeeded, isFalse);
        expect(
          pushed,
          isA<FallbackProfile>().having(
            (profile) => profile.reason,
            'reason',
            contains('broken yaml'),
          ),
        );
        expect(scoped.read(currentProfileIdProvider), profile.id);
        expect(sync.rejected, isTrue);
        expect(sync.resync(), isNull);
        expect(resyncs, 0);
      },
    );

    test(
      'a Developer build sends a recipe that keeps the profile off the host',
      () async {
        final profile = Profile.normal(label: 'p');
        final mocks = coreMocks();
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((_) async => _previewed());
        Recipe? pushed;
        when(() => _applied(mocks.api)).thenAnswer((invocation) async {
          pushed =
              (invocation.namedArguments[#profile] as ComposeProfile).recipe;
          return const ConfigApplyResult(digest: 'd');
        });
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  nullProfileSetupState.copyWith(profileId: profileId),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
            isDeveloperBuildProvider.overrideWithValue(true),
          ],
        );
        addTearDown(scoped.dispose);
        scoped
            .read(patchClashConfigProvider.notifier)
            .update(
              (state) => state.copyWith(
                externalController: ExternalControllerStatus.open,
              ),
            );

        final succeeded = await scoped
            .read(setupActionProvider.notifier)
            .applyProfile(force: true);

        expect(succeeded, isTrue);
        expect(pushed?.hostEffects, isFalse);
        expect(jsonEncode(pushed?.toJson()), isNot(contains('9090')));
      },
    );

    test('custom exits go mapped, or to resolve by default', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      Recipe? pushed;
      when(() => _applied(mocks.api)).thenAnswer((invocation) async {
        pushed = (invocation.namedArguments[#profile] as ComposeProfile).recipe;
        return const ConfigApplyResult(digest: 'd');
      });
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, profileId) => nullProfileSetupState.copyWith(
              profileId: profileId,
              addedRules: const [
                Rule(
                  ruleAction: RuleAction.DOMAIN,
                  content: 'a.example',
                  ruleTarget: 'Media',
                  customExit: true,
                ),
                Rule(
                  ruleAction: RuleAction.DOMAIN,
                  content: 'b.example',
                  ruleTarget: 'AI',
                  customExit: true,
                ),
              ],
              exitTargets: const {'AI': 'HK'},
            ),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      expect(
        await scoped
            .read(setupActionProvider.notifier)
            .applyProfile(force: true),
        isTrue,
      );
      final rules = pushed!.patch.singleWhere(
        (entry) => entry.op == PatchOp.prepend && entry.path.single == 'rules',
      );
      expect(rules.value, [
        {
          'rule': 'DOMAIN,a.example',
          'outbound': ['Media'],
          'otherwise': 'match',
        },
        'DOMAIN,b.example,HK',
      ]);
    });

    test('leaving an editor rebuilds the profile only once its inputs '
        'differ from the applied config', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      when(
        () => _applied(mocks.api),
      ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
      var setupState = nullProfileSetupState.copyWith(profileId: profile.id);
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith((_, _) => setupState),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final setupAction = scoped.read(setupActionProvider.notifier);
      Future<void> leaveEditor() async {
        setupAction.autoApplyProfile();
        SchedulerBinding.instance
          ..handleBeginFrame(null)
          ..handleDrawFrame();
        await pumpEventQueue();
      }

      await setupAction.applyProfile(force: true);
      verify(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).called(1);

      await leaveEditor();
      verifyNever(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      );

      setupState = setupState.copyWith(exitTargets: {'MATCH': 'DIRECT'});
      scoped.invalidate(setupStateProvider);
      await leaveEditor();
      verify(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).called(1);
      // Queued behind the rebuild: one that outlasts the pump would compare
      // against the md5 tearDown resets and push into a disposed container.
      await setupAction.applyProfile();
    });

    test('a debounced apply waits as long as the last push to the Core took, '
        'whatever an apply that sent nothing took since', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      when(() => _applied(mocks.api)).thenAnswer((_) async {
        await Future<void>.delayed(const Duration(seconds: 1));
        return const ConfigApplyResult(digest: 'd');
      });
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, _) => nullProfileSetupState.copyWith(profileId: profile.id),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(_UnflooredDebounceSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final setupAction = scoped.read(setupActionProvider.notifier);

      await setupAction.applyProfile(force: true);
      await setupAction.applyProfile();
      verify(() => _applied(mocks.api)).called(1);
      clearInteractions(mocks.api);

      setupAction.applyProfileDebounce(silence: true, force: true);
      await Future<void>.delayed(const Duration(milliseconds: 800));
      verifyNever(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      );
      await Future<void>.delayed(const Duration(seconds: 1));
      verify(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).called(1);
      // Queued behind the forced push, so the container outlives it.
      await setupAction.applyProfile();
    });

    test('a slow push holds a debounced apply back no longer than the '
        'ceiling', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      when(() => _applied(mocks.api)).thenAnswer((_) async {
        await Future<void>.delayed(const Duration(seconds: 1));
        return const ConfigApplyResult(digest: 'd');
      });
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, _) => nullProfileSetupState.copyWith(profileId: profile.id),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(_CappedDebounceSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final setupAction = scoped.read(setupActionProvider.notifier);

      await setupAction.applyProfile(force: true);
      clearInteractions(mocks.api);

      setupAction.applyProfileDebounce(silence: true, force: true);
      await Future<void>.delayed(const Duration(milliseconds: 650));
      verify(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).called(1);
      await setupAction.applyProfile();
    });

    test('a config the Core already runs is not pushed again', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      when(
        () => _applied(mocks.api),
      ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, _) => nullProfileSetupState.copyWith(profileId: profile.id),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final setupAction = scoped.read(setupActionProvider.notifier);
      await setupAction.applyProfile(force: true);
      final counts = globalState.lastConfigCounts;
      expect(counts, isNotNull);

      expect(await setupAction.applyProfile(), isTrue);
      expect(globalState.lastConfigCounts, counts);
      verify(() => _applied(mocks.api)).called(1);
    });

    test('a config the Core rejected is pushed again once reverted, and the '
        'groups follow the Core through both', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      final profileProxies = ProxyGroupsDto(
        order: const ['Proxy', 'GLOBAL'],
        groups: [
          _groupInfo('Proxy', all: const ['HK-01']),
          _groupInfo('GLOBAL', hidden: true, all: const ['Proxy']),
        ],
        nodes: const [NodeInfo(name: 'HK-01', type: 'ss')],
      );
      final fallbackProxies = ProxyGroupsDto(
        order: const ['GLOBAL'],
        groups: [
          _groupInfo('GLOBAL', hidden: true, all: const ['DIRECT']),
        ],
        nodes: const [NodeInfo(name: 'DIRECT', type: 'Direct')],
      );
      var rejecting = false;
      var coreProxies = profileProxies;
      final worker = ProxyWorker();
      addTearDown(worker.close);
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      when(() => mocks.api.providers()).thenAnswer((_) async => []);
      when(() => _applied(mocks.api)).thenAnswer((_) async {
        if (rejecting) {
          coreProxies = fallbackProxies;
          throw CoreMethodException.fromError({
            'message': 'invalid hosts',
            'data': {
              'kind': 'rejected',
              'issues': [
                {'message': 'invalid hosts'},
              ],
              'fellBack': true,
            },
          });
        }
        coreProxies = profileProxies;
        return const ConfigApplyResult(digest: 'd');
      });
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, profileId) =>
                nullProfileSetupState.copyWith(profileId: profileId),
          ),
          proxyWorkerProvider.overrideWithValue(worker),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final setupAction = scoped.read(setupActionProvider.notifier);
      List<String> shownGroups() => [
        for (final group in scoped.read(currentGroupsStateProvider).value)
          group.name,
      ];
      void setHosts(Map<String, String> hosts) {
        scoped
            .read(patchClashConfigProvider.notifier)
            .update((state) => state.copyWith(hosts: hosts));
      }

      // The Core's change reaches the app after the apply has returned.
      Future<void> watchReports() {
        worker.apply(DecodedProxiesReset(coreProxies));
        return scoped.read(proxiesActionProvider.notifier).updateGroups();
      }

      final originalHosts = scoped.read(patchClashConfigProvider).hosts;
      expect(await setupAction.applyProfile(force: true), isTrue);
      await watchReports();
      expect(shownGroups(), ['Proxy']);

      rejecting = true;
      setHosts({'example.com': 'not-an-address'});
      expect(await setupAction.applyProfile(), isFalse);
      await watchReports();
      expect(shownGroups(), isEmpty);

      rejecting = false;
      setHosts(originalHosts);
      expect(await setupAction.applyProfile(), isTrue);
      verify(() => _applied(mocks.api)).called(3);
      await watchReports();
      expect(shownGroups(), ['Proxy']);
    });

    test('a push that fails leaves nothing applied, so the config it was '
        'replacing is pushed again', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      var failing = false;
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      when(() => _applied(mocks.api)).thenAnswer((_) async {
        if (failing) {
          throw const CoreMethodException(
            code: 'core_unavailable',
            message: 'gone',
          );
        }
        return const ConfigApplyResult(digest: 'd');
      });
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, _) => nullProfileSetupState.copyWith(profileId: profile.id),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final setupAction = scoped.read(setupActionProvider.notifier);
      void setHosts(Map<String, String> hosts) {
        scoped
            .read(patchClashConfigProvider.notifier)
            .update((state) => state.copyWith(hosts: hosts));
      }

      final originalHosts = scoped.read(patchClashConfigProvider).hosts;
      expect(await setupAction.applyProfile(force: true), isTrue);

      failing = true;
      setHosts({'example.com': '127.0.0.1'});
      expect(await setupAction.applyProfile(), isFalse);
      expect(globalState.appliedConfig, isA<AppliedUnknown>());

      failing = false;
      setHosts(originalHosts);
      expect(await setupAction.applyProfile(), isTrue);
      verify(() => _applied(mocks.api)).called(3);
    });

    group('Tailscale upstream', () {
      const id = 847;
      const overrides = ProfileOverrides(tailscaleDialerProxy: 'X');
      const raw = <String, Object?>{
        'proxies': [
          {'name': 'X', 'type': 'direct'},
          {'name': 'Y', 'type': 'direct'},
        ],
        'mesh': {
          'tailscale': {'auth-key': 'foreign'},
        },
      };
      late ProviderContainer scoped;
      late CoreMocks core;
      late SetupAction setup;
      late Profile profile;
      late Map<String, Object?> source;
      late List<Map<String, dynamic>> pushes;

      const groups = [
        ProxyGroup(id: 1, name: 'G', type: GroupType.Selector, proxies: ['X']),
      ];
      const nodes = [
        CustomProxy(id: 2, definition: {'name': 'X', 'type': 'direct'}),
        CustomProxy(id: 3, definition: {'name': 'unused', 'type': 'direct'}),
      ];

      /// Makes the profile [recipe] asks for, as the Core would: a custom
      /// profile's source is the file the app wrote, and a script renames X.
      Future<Map<String, dynamic>> compose(Recipe recipe) async {
        final script = recipe.script;
        if (script != null && !File(script).existsSync()) {
          throw CoreMethodException.fromError({
            'message': 'script: no such file',
            'data': {
              'kind': 'rejected',
              'reason': 'compose_script',
              'issues': [
                {'message': 'script: no such file'},
              ],
              'fellBack': true,
            },
          });
        }
        final read = profile.type == ProfileType.custom
            ? json.decode(
                    json.encode(
                      loadYaml(File(recipe.source).readAsStringSync()),
                    ),
                  )
                  as Map<String, Object?>
            : source;
        final scripted = script == null
            ? read
            : json.decode(json.encode(read).replaceAll('"X"', '"Z"'))
                  as Map<String, Object?>;
        try {
          return await composedByCore(
            scripted,
            recipe.patch,
            inbounds: recipe.inbounds,
            system: recipe.system,
            hostEffects: recipe.hostEffects,
          );
        } on StateError catch (error) {
          throw CoreMethodException.fromError({
            'message': error.message,
            'data': {'kind': 'rejected', 'fellBack': true},
          });
        }
      }

      List<OutboundRef> refsOf(Object? items) => [
        for (final item in (items as List?) ?? const [])
          OutboundRef(name: item['name'], type: item['type']),
      ];

      Future<void> start({
        ProfileType type = ProfileType.file,
        Script? script,
        bool applies = true,
      }) async {
        await mockPreferences();
        addTearDown(() => mockPreferences());
        profile = Profile(
          id: id,
          label: 'A',
          type: type,
          scriptId: script?.id,
          autoUpdateDuration: Duration.zero,
          overrides: overrides,
        );
        if (type == ProfileType.url) {
          (await profile.file).createSync(recursive: true);
        }
        source = raw;
        pushes = [];
        core = coreMocks();
        when(() => core.api.lastWarnings()).thenAnswer((_) async => const []);
        when(() => core.api.providers()).thenAnswer((_) async => const []);
        when(() => core.api.patchConfig(any())).thenAnswer((_) async => 1);
        when(() => core.api.watchTailnet()).thenAnswer(
          (_) => Stream.value(const MeshStatus(state: MeshState.needsLogin)),
        );
        when(
          () =>
              core.api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((call) async {
          final config = await compose(
            call.positionalArguments.single as Recipe,
          );
          return ProfilePreview(
            proxies: refsOf(config['proxies']),
            proxyGroups: refsOf(config['proxy-groups']),
            digest: json.encode(config).toMd5(),
          );
        });
        when(() => _applied(core.api)).thenAnswer((call) async {
          final recipe =
              (call.namedArguments[#profile] as ComposeProfile).recipe;
          final config = await compose(recipe);
          pushes.add(config);
          return ConfigApplyResult(
            digest: json.encode(config).toMd5(),
            compose: const ComposeReport(),
          );
        });
        scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            scriptsProvider.overrideWith(() => TestScripts([?script])),
            proxyGroupsProvider.overrideWith2((_) => _Groups(groups)),
            customProxiesProvider.overrideWith(
              () => RecordingCustomProxies(nodes),
            ),
            currentProfileIdProvider.overrideWithBuild((_, _) => id),
            setupStateProvider.overrideWith(
              (ref, id) => nullProfileSetupState.copyWith(
                profileId: id,
                profileType: type,
                script: script,
                proxyGroups: type == ProfileType.custom ? groups : const [],
                appProxies: type == ProfileType.custom ? nodes : const [],
                overrides: ref.watch(profileOverridesProvider(id)),
              ),
            ),
            coreHandlerProvider.overrideWithValue(core.controller),
            tailscaleSettingProvider.overrideWithBuild(
              (_, _) => const Tailscale(enable: true, hostname: 'desk'),
            ),
          ],
        );
        addTearDown(scoped.dispose);
        addTearDown(() => debouncer.cancel(FunctionTag.applyProfile));
        scoped.read(runTimeProvider.notifier).value = 12345;
        scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
        setup = scoped.read(setupActionProvider.notifier);
        scoped.listen(tailnetStatusProvider, (_, _) {});
        expect(await setup.applyProfile(force: true), applies);
        if (!applies) return;
        expect(scoped.read(tailnetAppliedProvider), isTrue);
        expect(
          (await scoped.read(tailnetStatusProvider.future))?.state,
          MeshState.needsLogin,
        );
      }

      Object? dialerOf(Map<String, dynamic> config) =>
          config['mesh']['tailscale']['dialer-proxy'];

      composedTest('a source write failure reports setup as failed', () async {
        await start(type: ProfileType.custom);
        final sources = await appPath.profileSourcesDirPath;
        Directory(sources).deleteSync(recursive: true);
        File(sources).createSync();
        addTearDown(() => File(sources).deleteSync());
        scoped
            .read(patchClashConfigProvider.notifier)
            .update((state) => state.copyWith(mixedPort: 7899));

        expect(await setup.applyProfile(force: true), isFalse);
        expect(pushes, hasLength(1));
      });

      composedTest('custom groups only expose their own named nodes', () async {
        await start(type: ProfileType.custom);
        scoped.listen(tailnetTargetsProvider(id), (_, _) {});
        final names = await scoped.read(tailnetTargetsProvider(id).future);
        expect(names.groups.keys, ['G']);
        expect(names.nodes, {'X': 'direct'});
        expect(dialerOf(pushes.single), 'X');
        expect(json.encode(pushes.single), isNot(contains('unused')));
      });

      composedTest(
        'script targets follow what the script leaves, missing script fails',
        () async {
          final script = Script.create(label: 's');
          await File(await script.path).writeAsStringAtomically('rename');
          await start(type: ProfileType.url, script: script, applies: false);
          expect(globalState.appliedConfig, isA<AppliedFallback>());
          scoped.listen(tailnetTargetsProvider(id), (_, _) {});
          final names = await scoped.read(tailnetTargetsProvider(id).future);
          expect(names.nodes.keys, ['Z', 'Y']);
          await File(await script.path).delete();
          expect(await setup.applyProfile(force: true), isFalse);
          expect(globalState.appliedConfig, isA<AppliedFallback>());
        },
      );

      composedTest(
        'confirmation rechecks the candidate and edits only the latest row',
        () async {
          await start();
          final targets = tailnetTargetsProvider(id);
          scoped.listen(targets, (_, _) {});
          await scoped.read(targets.future);
          var asked = 0;
          Future<void> choose(FutureOr<void> Function() change) =>
              setup.updateTailnet(
                (s) => s.enable,
                (s) => s,
                pick: (profile: profile, name: 'Y', valid: () => true),
                confirm: (_, _, _) async {
                  asked++;
                  await change();
                  return true;
                },
              );
          final rows = scoped.read(profilesProvider.notifier);
          source = const {};
          await choose(() async {
            rows.put(profile.copyWith(lastUpdateDate: DateTime(2026)));
            expect((await scoped.read(targets.future)).nodes, isEmpty);
          });
          expect(scoped.read(currentProfileProvider)!.overrides, overrides);
          source = raw;
          rows.put(profile);
          expect((await scoped.read(targets.future)).nodes, {
            'X': 'direct',
            'Y': 'direct',
          });
          await choose(() => rows.put(profile.copyWith(label: 'new')));
          expect(asked, 2);
          final saved = scoped.read(currentProfileProvider)!;
          expect(saved.label, 'new');
          expect(saved.overrides.tailscaleDialerProxy, 'Y');
        },
      );

      for (final type in [ProfileType.url, ProfileType.file]) {
        composedTest('$type is refused while the saved name is missing, and an '
            'unchanged profile is not applied again', () async {
          await start(type: type);
          expect(dialerOf(pushes.single), 'X');
          expect(json.encode(pushes.single), isNot(contains('foreign')));
          expect((globalState.appliedConfig as AppliedRunning).via, 'X');
          source = const {};
          expect(await setup.applyProfile(), isFalse);
          expect(globalState.appliedConfig, isA<AppliedFallback>());
          expect(pushes, hasLength(1));
          expect(scoped.read(currentProfileProvider)!.overrides, overrides);
          source = raw;
          expect(await setup.applyProfile(), isTrue);
          expect(pushes.last, pushes.first);
          expect(await setup.applyProfile(), isTrue);
          expect(pushes, hasLength(2));
        });
      }
    });

    group('Tailscale exit', () {
      const peer = MeshPeer(
        id: 'r',
        name: 'router',
        online: true,
        exitOption: true,
        addrs: ['100.64.0.2'],
      );
      late CoreMocks mocks;
      late ProviderContainer scoped;
      late SetupAction action;
      late TailscaleSetting settings;
      final pushed = <Object?>[];
      late Completer<void> sent;
      late Completer<void> reply;
      Exception? refusal;
      var gated = false;

      Future<void> start({
        String exit = '',
        String hostname = 'desk',
        Stream<MeshStatus>? events,
      }) async {
        sent = Completer<void>();
        reply = Completer<void>();
        pushed.clear();
        refusal = null;
        gated = false;
        mocks = coreMocks();
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((_) async => _previewed());
        when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
        when(() => mocks.api.providers()).thenAnswer((_) async => const []);
        when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
        when(() => _applied(mocks.api)).thenAnswer((invocation) async {
          final mesh = _patchedOf(invocation, 'mesh') as Map?;
          if (gated) {
            sent.complete();
            await reply.future;
          }
          if (refusal case final refusal?) throw refusal;
          pushed.add(mesh?['tailscale']?['exit-node']);
          return const ConfigApplyResult(digest: 'd');
        });
        when(() => mocks.api.watchTailnet()).thenAnswer(
          (_) =>
              events ??
              Stream.value(
                MeshStatus(
                  state: MeshState.running,
                  own: const MeshPeer(id: 'a', name: 'local'),
                  exitNode: exit.isEmpty ? '' : peer.id,
                  peers: const [peer],
                ),
              ),
        );
        final profile = Profile.normal(label: 'abc');
        scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, id) => nullProfileSetupState.copyWith(profileId: id),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
            tailscaleSettingProvider.overrideWithBuild(
              (_, _) =>
                  Tailscale(enable: true, hostname: hostname, exitNode: exit),
            ),
            tailnetDefaultHostnameProvider.overrideWith((_) async => 'desk'),
          ],
        );
        addTearDown(scoped.dispose);
        addTearDown(() => debouncer.cancel(FunctionTag.applyProfile));
        scoped.listen(tailscaleSettingProvider, (_, _) {});
        scoped.read(runTimeProvider.notifier).value = 12345;
        scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
        settings = scoped.read(tailscaleSettingProvider.notifier);
        action = scoped.read(setupActionProvider.notifier);
        expect(await action.applyProfile(force: true), isTrue);
        expect(pushed, [exit.isEmpty ? null : exit]);
        scoped.listen(tailnetStatusProvider, (_, _) {});
        expect(
          (await scoped.read(tailnetStatusProvider.future))?.state,
          MeshState.running,
        );
      }

      test(
        'inbound ports waiting for their apply leave the node as it is',
        () async {
          await start();
          settings.update(
            (s) => s.copyWith(inbound: const TailscaleInbound(tcp: [22])),
          );
          await scoped.pump();
          expect(scoped.read(tailnetAppliedProvider), isTrue);
          expect(
            scoped.read(tailnetStatusProvider).current?.state,
            MeshState.running,
          );
          settings.update((s) => s.copyWith(acceptRoutes: true));
          var asked = false;
          await action.updateTailnet(
            (s) => s.acceptRoutes,
            (s) => s.copyWith(acceptRoutes: false),
            confirm: (_, _, _) async {
              asked = true;
              return true;
            },
          );
          expect(asked, isFalse);
          expect(scoped.read(tailscaleSettingProvider).acceptRoutes, isFalse);
        },
      );

      group('Tailscale edits', () {
        final prompts = <(MeshState?, bool, bool)>[];
        late bool accept;
        setUp(() {
          prompts.clear();
          accept = true;
        });
        Tailscale saved() => scoped.read(tailscaleSettingProvider);
        Future<void> edit(
          Object Function(Tailscale) select,
          Tailscale Function(Tailscale) change,
        ) => action.updateTailnet(
          select,
          change,
          confirm: (phase, off, identity) async {
            prompts.add((phase, off, identity));
            return accept;
          },
        );

        Future<void> queueRouteEdits() async {
          final applying = Completer<void>();
          final release = Completer<void>();
          when(() => _applied(mocks.api)).thenAnswer((_) async {
            applying.complete();
            await release.future;
            return const ConfigApplyResult(digest: 'd');
          });
          final apply = action.applyProfile(force: true);
          await applying.future;
          final routes = edit(
            (s) => s.acceptRoutes,
            (s) => s.copyWith(acceptRoutes: true),
          );
          final lan = edit(
            (s) => s.exitNodeAllowLanAccess,
            (s) => s.copyWith(exitNodeAllowLanAccess: true),
          );
          release.complete();
          expect(await apply, isTrue);
          await Future.wait([routes, lan]);
          expect(saved().acceptRoutes, isTrue);
          expect(saved().exitNodeAllowLanAccess, isTrue);
        }

        test(
          'queued edits of distinct fields survive the same apply',
          () async {
            await start();
            settings.update((s) => s.copyWith(enable: false));
            await queueRouteEdits();
            expect(prompts, isEmpty);
          },
        );

        test(
          'both confirmed route edits survive a temporarily withdrawn snapshot',
          () async {
            await start();
            await queueRouteEdits();
            expect(prompts, [
              (MeshState.running, false, false),
              (MeshState.running, false, false),
              (null, false, false),
            ]);
          },
        );

        test(
          'a local node change during renewed confirmation revokes the edit',
          () async {
            await start();
            await action.updateTailnet(
              (s) => s.acceptRoutes,
              (s) => s.copyWith(acceptRoutes: true),
              confirm: (phase, off, identity) async {
                prompts.add((phase, off, identity));
                if (prompts.length == 1) {
                  settings.update(
                    (s) => s.copyWith(exitNodeAllowLanAccess: true),
                  );
                  await scoped.pump();
                } else if (prompts.length == 2) {
                  when(() => mocks.api.watchTailnet()).thenAnswer(
                    (_) => Stream.value(
                      const MeshStatus(
                        state: MeshState.running,
                        own: MeshPeer(id: 'b', name: 'local'),
                      ),
                    ),
                  );
                  expect(await action.applyProfile(), isTrue);
                  expect(
                    (await scoped.read(tailnetStatusProvider.future))?.own?.id,
                    'b',
                  );
                }
                return true;
              },
            );
            expect(saved().acceptRoutes, isFalse);
            expect(prompts, [
              (MeshState.running, false, false),
              (null, false, false),
            ]);
            expect(saved().exitNodeAllowLanAccess, isTrue);
          },
        );

        test(
          'queued edits recheck the target field and the latest input',
          () async {
            await start();
            settings.update((s) => s.copyWith(enable: false));
            final first = edit(
              (s) => s.hostname,
              (s) => s.copyWith(hostname: 'new'),
            );
            final conflicting = edit(
              (s) => s.hostname,
              (s) => s.copyWith(hostname: 'stale'),
            );
            accept = false;
            final enable = edit(
              (s) => s.enable,
              (s) => s.copyWith(enable: true),
            );
            await Future.wait([first, conflicting, enable]);
            expect(saved().hostname, 'new');
            expect(saved().enable, isFalse);
            expect(prompts, [(null, false, false)]);
          },
        );

        test('a new registration during re-enable revokes approval', () async {
          await start();
          settings.update((s) => s.copyWith(enable: false, authKey: 'first'));
          await action.updateTailnet(
            (s) => s.enable,
            (s) => s.copyWith(enable: true),
            confirm: (_, _, _) async {
              settings.update((s) => s.copyWith(authKey: 'other'));
              return true;
            },
          );
          expect(saved().authKey, 'other');
          expect(saved().enable, isFalse);
        });

        test(
          'a coalesced disable and prefill still compare against the running input',
          () async {
            await start();
            await edit((s) => s.enable, (s) => s.copyWith(enable: false));
            await edit((s) => s.ephemeral, (s) => s.copyWith(ephemeral: true));
            expect(prompts, [(MeshState.running, true, false)]);
            accept = false;
            await edit((s) => s.enable, (s) => s.copyWith(enable: true));
            expect(prompts.last, (null, false, true));
            expect(prompts, hasLength(2));
            expect(saved().enable, isFalse);
            expect(saved().ephemeral, isTrue);
            expect(pushed, [null]);
          },
        );

        test(
          'clearing the name to its default and restoring the same node need no warning',
          () async {
            await start();
            await edit((s) => s.hostname, (s) => s.copyWith(hostname: ''));
            expect(saved().hostname, isEmpty);
            settings.update((s) => s.copyWith(enable: false));
            await edit((s) => s.enable, (s) => s.copyWith(enable: true));
            expect(saved().enable, isTrue);
            expect(prompts, isEmpty);
            expect(await action.applyProfile(), isTrue);
            expect(pushed, [null]);
            expect(
              (await scoped.read(tailnetStatusProvider.future))?.state,
              MeshState.running,
            );
            await edit(
              (s) => s.controlUrl,
              (s) =>
                  s.copyWith(controlUrl: 'https://controlplane.tailscale.com'),
            );
            expect(prompts, [(MeshState.running, false, true)]);
          },
        );

        test(
          'after disable really applies, enabling a new identity has no session to interrupt',
          () async {
            await start();
            await edit((s) => s.enable, (s) => s.copyWith(enable: false));
            expect(await action.applyProfile(), isTrue);
            expect(appliedTailnet?.enable, isFalse);
            await edit(
              (s) => s.controlUrl,
              (s) => s.copyWith(controlUrl: 'https://other.example'),
            );
            await edit((s) => s.enable, (s) => s.copyWith(enable: true));
            expect(saved().enable, isTrue);
            expect(prompts, [(MeshState.running, true, false)]);
          },
        );

        test(
          'an applied empty name also matches an explicit default',
          () async {
            await start(hostname: '');
            await edit((s) => s.hostname, (s) => s.copyWith(hostname: 'desk'));
            expect(saved().hostname, 'desk');
            expect(prompts, isEmpty);
          },
        );

        test('neither an apply without a record nor a lost channel proves an '
            'idle node', () async {
          await start();
          final applied = globalState.appliedConfig;
          accept = false;
          for (final mark in const [AppliedFallback(), AppliedUnknown()]) {
            globalState.appliedConfig = mark;
            await edit(
              (s) => s.acceptRoutes,
              (s) => s.copyWith(acceptRoutes: true),
            );
          }
          globalState.appliedConfig = applied;
          scoped.read(coreStatusProvider.notifier).value =
              CoreStatus.disconnected;
          await edit(
            (s) => s.acceptRoutes,
            (s) => s.copyWith(acceptRoutes: true),
          );
          expect(prompts, hasLength(3));
          expect(prompts.map((p) => p.$1), everyElement(isNull));
          expect(saved().acceptRoutes, isFalse);
        });

        test(
          'only an established stop permits editing without disruption',
          () async {
            await start();
            scoped.read(runTimeProvider.notifier).value = null;
            scoped.read(initProvider.notifier).value = true;
            await edit(
              (s) => s.acceptRoutes,
              (s) => s.copyWith(acceptRoutes: true),
            );
            expect(prompts, isEmpty);
            expect(saved().acceptRoutes, isTrue);
          },
        );

        test(
          'a newer identity revokes confirmation without holding up Apply',
          () async {
            await start();
            final asked = Completer<void>();
            final answer = Completer<bool>();
            final write = action.updateTailnet(
              (s) => s.acceptRoutes,
              (s) => s.copyWith(acceptRoutes: true),
              confirm: (_, _, _) {
                asked.complete();
                return answer.future;
              },
            );
            await asked.future;
            settings.update(
              (s) => s.copyWith(controlUrl: 'https://other.example'),
            );
            expect(await action.applyProfile(), isTrue);
            answer.complete(true);
            await write;
            expect(saved().controlUrl, 'https://other.example');
            expect(saved().acceptRoutes, isFalse);
          },
        );

        test(
          'offline clearing a saved exit still checks the active input',
          () async {
            await start(exit: peer.addrs.first);
            accept = false;
            await edit((s) => s.exitNode, (s) => s.copyWith(exitNode: ''));
            expect(prompts, hasLength(1));
            expect(saved().exitNode, peer.addrs.first);
          },
        );
      });

      for (final clearing in [false, true]) {
        test(
          'an online ${clearing ? "clear" : "pick"} is applied, and an offline edit back is pushed again',
          () async {
            final original = clearing ? peer.addrs.first : '';
            final picked = clearing ? '' : peer.addrs.first;
            await start(exit: original);
            expect(
              await action.selectTailnetExit(clearing ? null : peer),
              isTrue,
            );
            expect(scoped.read(tailscaleSettingProvider).exitNode, picked);
            settings.update((s) => s.copyWith(exitNode: original));
            expect(await action.inputsApplied(), isFalse);
            expect(await action.applyProfile(), isTrue);
            String? sent(String exit) => exit.isEmpty ? null : exit;
            expect(pushed, [sent(original), sent(picked), sent(original)]);
            expect(appliedTailnet?.exitNode, original);
          },
        );
      }

      test('a refusal puts the exit back', () async {
        await start();
        refusal = const CoreMethodException(
          code: 'rejected',
          message: 'not an exit',
        );
        expect(await action.selectTailnetExit(peer), isFalse);
        expect(scoped.read(tailscaleSettingProvider).exitNode, isEmpty);
        expect(pushed, [null]);
      });

      test('a lost reply leaves the exit as asked', () async {
        await start();
        refusal = TimeoutException('lost');
        expect(await action.selectTailnetExit(peer), isFalse);
        expect(
          scoped.read(tailscaleSettingProvider).exitNode,
          peer.addrs.first,
        );
        expect(globalState.appliedConfig, isA<AppliedUnknown>());
        expect(pushed, [null]);
      });

      test(
        'stale candidates cannot become another device by address',
        () async {
          await start();
          expect(
            await action.selectTailnetExit(
              const MeshPeer(id: 'gone', name: 'x', addrs: ['100.64.0.2']),
            ),
            isFalse,
          );
        },
      );

      test(
        'a queued apply builds with the acknowledged exit after the initiating page leaves',
        () async {
          await start();
          gated = true;
          final listener = scoped.listen(tailnetExitProvider, (_, _) {});
          final operation = scoped
              .read(tailnetExitProvider.notifier)
              .select(peer);
          await sent.future;
          gated = false;
          listener.close();
          final apply = action.applyProfile();
          await scoped.pump();
          expect(pushed, [null]);
          reply.complete();
          await operation;
          expect(await apply, isTrue);
          expect(pushed, [null, peer.addrs.first]);
        },
      );

      test(
        'an old menu cannot submit after the network changes before dispatch',
        () async {
          await start();
          final operation = action.selectTailnetExit(peer);
          settings.update((s) => s.copyWith(ephemeral: true));
          expect(await operation, isFalse);
        },
      );
    });

    test('an unnamed Tailscale node is sent the default name the settings '
        'show', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      Map<Object?, Object?>? mesh;
      when(() => _applied(mocks.api)).thenAnswer((invocation) async {
        mesh = _patchedOf(invocation, 'mesh') as Map?;
        return const ConfigApplyResult(digest: 'd');
      });
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, profileId) =>
                nullProfileSetupState.copyWith(profileId: profileId),
          ),
          tailscaleSettingProvider.overrideWithBuild(
            (_, _) => const Tailscale(enable: true),
          ),
          tailnetDefaultHostnameProvider.overrideWith((_) async => 'desk'),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      addTearDown(() => globalState.appliedConfig = const AppliedUnknown());
      await scoped.read(setupActionProvider.notifier).applyProfile(force: true);

      expect((mesh!['tailscale'] as Map)['hostname'], 'desk');
    });

    test(
      'an edit to an enabled module is applied with the text read',
      () async {
        final profile = Profile.normal(label: 'p');
        final mocks = coreMocks();
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((_) async => _previewed());
        final sent = <Object?>[];
        when(() => _applied(mocks.api)).thenAnswer((invocation) async {
          final mitm = _patchedOf(invocation, 'mitm') as Map;
          final modules = mitm['modules'] as List?;
          sent.add([for (final module in modules ?? []) module['text']]);
          return const ConfigApplyResult(digest: 'd');
        });
        when(() => mocks.api.providers()).thenAnswer((_) async => const []);
        when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
        var text = '#!name=a';
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, profileId) => nullProfileSetupState.copyWith(
                profileId: profileId,
                mitmModules: [
                  MitmModuleSource(
                    name: '7',
                    path: 'modules/7.txt',
                    text: text,
                  ),
                ],
              ),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        addTearDown(() => globalState.appliedConfig = const AppliedUnknown());
        scoped.listen(patchClashConfigProvider, (_, _) {});
        scoped.read(patchClashConfigProvider.notifier).value =
            const PatchClashConfig(mitm: Mitm(enable: true));
        final setup = scoped.read(setupActionProvider.notifier);
        expect(await setup.applyProfile(force: true), isTrue);

        text = '#!name=b';
        scoped.invalidate(setupStateProvider);
        expect(await setup.applyProfile(), isTrue);

        expect(sent, [
          ['#!name=a'],
          ['#!name=b'],
        ]);
      },
    );

    test('every apply carries the inbound ports, and a change of them alone '
        'is applied', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      final sent = <Object?>[];
      when(() => _applied(mocks.api)).thenAnswer((invocation) async {
        sent.add(invocation.namedArguments[#tailscaleInbound]);
        return const ConfigApplyResult(digest: 'd');
      });
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, profileId) =>
                nullProfileSetupState.copyWith(profileId: profileId),
          ),
          tailscaleSettingProvider.overrideWithBuild(
            (_, _) => const Tailscale(enable: true, hostname: 'desk'),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      addTearDown(() => globalState.appliedConfig = const AppliedUnknown());
      scoped.listen(tailscaleSettingProvider, (_, _) {});
      final settings = scoped.read(tailscaleSettingProvider.notifier);
      final action = scoped.read(setupActionProvider.notifier);
      Map<String, Object> ports(List<int> tcp, List<int> udp) => {
        'tcp': tcp,
        'udp': udp,
      };

      expect(await action.applyProfile(force: true), isTrue);
      expect(sent, [ports([], [])]);
      settings.update(
        (s) => s.copyWith(
          inbound: const TailscaleInbound(tcp: [22], udp: [53]),
        ),
      );
      expect(await action.applyProfile(), isTrue);
      expect(sent.skip(1), [
        ports([22], [53]),
      ]);
      expect(await action.applyProfile(), isTrue);
      expect(sent, hasLength(2));
      settings.update(
        (s) => s.copyWith(inbound: const TailscaleInbound(tcp: [22])),
      );
      expect(await action.applyProfile(), isTrue);
      expect(sent.skip(2), [
        ports([22], []),
      ]);
    });

    group('a rejection that left the Core on its config', () {
      late CoreMocks mocks;
      late ProviderContainer scoped;
      late SetupAction action;
      late TailscaleSetting settings;
      late DesktopCoreSession session;
      late bool refusing;
      late int pushes;

      void ports(List<int> tcp) => settings.update(
        (s) => s.copyWith(inbound: TailscaleInbound(tcp: tcp)),
      );

      setUp(() async {
        await mockPreferences();
        addTearDown(() => mockPreferences());
        final old = globalState.appliedConfig;
        addTearDown(() => globalState.appliedConfig = old);
        final profile = Profile.normal(label: 'p');
        mocks = coreMocks();
        session = _session(1);
        refusing = false;
        pushes = 0;
        when(() => mocks.backend.session).thenAnswer((_) => session);
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((_) async => _previewed());
        when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
        when(() => mocks.api.patchConfig(any())).thenAnswer((_) async => 1);
        when(() => mocks.api.providers()).thenAnswer((_) async => const []);
        when(() => _applied(mocks.api)).thenAnswer((_) async {
          pushes++;
          if (refusing) {
            throw CoreMethodException.fromError({
              'message': 'port 7890 is where this core listens',
              'data': {
                'kind': 'rejected',
                'issues': [
                  {'message': 'port 7890 is where this core listens'},
                ],
              },
            });
          }
          return const ConfigApplyResult(digest: 'd');
        });
        scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  nullProfileSetupState.copyWith(profileId: profileId),
            ),
            tailscaleSettingProvider.overrideWithBuild(
              (_, _) => const Tailscale(enable: true, hostname: 'desk'),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.listen(tailscaleSettingProvider, (_, _) {});
        scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
        settings = scoped.read(tailscaleSettingProvider.notifier);
        action = scoped.read(setupActionProvider.notifier);
        expect(await action.applyProfile(force: true), isTrue);
      });

      test('keeps the applied config, and is shown', () async {
        final applied = globalState.appliedConfig;
        final banners = <String>[];
        final print = debugPrint;
        debugPrint = (message, {wrapWidth}) => banners.add(message ?? '');
        addTearDown(() => debugPrint = print);

        refusing = true;
        ports([7890]);
        expect(await action.applyProfile(), isFalse);

        expect(pushes, 2);
        expect(
          banners,
          contains('[APP] banner: port 7890 is where this core listens'),
        );
        expect(globalState.appliedConfig, same(applied));
        expect(scoped.read(coreStateSyncProvider).rejected, isFalse);
        ports([]);
        expect(await action.applyProfile(), isTrue);
        expect(pushes, 2);
      });

      test('a push that fails any other way leaves nothing recorded', () async {
        when(() => _applied(mocks.api)).thenThrow(StateError('gone'));
        ports([7890]);
        expect(await action.applyProfile(), isFalse);
        expect(globalState.appliedConfig, isA<AppliedUnknown>());
      });

      test('keeps nothing recorded for the Core before a restart', () async {
        refusing = true;
        session = _session(2);
        ports([7890]);
        expect(await action.applyProfile(), isFalse);

        expect(globalState.appliedConfig, isA<AppliedUnknown>());
        refusing = false;
        ports([]);
        expect(await action.applyProfile(), isTrue);
        expect(pushes, 3);
      });
    });

    test('a profile file stays in the Core, which is handed its recipe and '
        'not handed it again while nothing changed', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      var digest = 'first';
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer(
        (_) async => _previewed(
          digest: digest,
          matchRules: const ['MATCH,DIRECT', 'MATCH,Proxy'],
          proxies: 3,
          proxyGroups: 2,
          rules: 5,
        ),
      );
      final pushed = <Recipe>[];
      when(() => _applied(mocks.api)).thenAnswer((invocation) async {
        pushed.add(
          (invocation.namedArguments[#profile] as ComposeProfile).recipe,
        );
        return ConfigApplyResult(digest: digest);
      });
      final configFile = File(join(await appPath.homeDirPath, 'config.yaml'));
      await configFile.writeAsString('previous');
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, profileId) => nullProfileSetupState.copyWith(
              profileId: profileId,
              addedRules: [
                Rule.parse(
                  'DOMAIN,added.test,MATCH',
                ).copyWith(customExit: true),
              ],
            ),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      final setupAction = scoped.read(setupActionProvider.notifier);
      addTearDown(() => globalState.appliedConfig = const AppliedUnknown());

      expect(await setupAction.applyProfile(force: true), isTrue);

      final recipe = pushed.single;
      expect(recipe.source, await appPath.getProfilePath('${profile.id}'));
      expect(
        recipe.patch
            .singleWhere((entry) => entry.op == PatchOp.prepend)
            .toJson(),
        {
          'op': 'prepend',
          'path': '/rules',
          'value': [
            {
              'rule': 'DOMAIN,added.test',
              'outbound': ['MATCH'],
              'otherwise': 'match',
            },
          ],
        },
      );
      expect(await configFile.readAsString(), 'previous');
      expect(globalState.lastConfigCounts, (groups: 2, proxies: 3, rules: 5));

      await setupAction.applyProfile();
      expect(pushed, hasLength(1));

      digest = 'second';
      await setupAction.applyProfile();
      expect(pushed, hasLength(2));

      scoped
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith(mixedPort: 7899));
      await setupAction.applyProfile();
      expect(pushed, hasLength(3));

      when(() => _applied(mocks.api)).thenAnswer(
        (_) async => throw CoreMethodException.fromError({
          'message': 'rejected',
          'data': {
            'kind': 'rejected',
            'issues': [
              {'message': 'rejected'},
            ],
            'fellBack': true,
          },
        }),
      );
      digest = 'third';
      expect(await setupAction.applyProfile(), isFalse);
      expect(globalState.lastConfigCounts, (groups: 0, proxies: 0, rules: 0));
    });

    group('an apply is skipped', () {
      const recipe = Recipe(source: '/p.yaml');
      const options = CoreOptions(testUrl: 'https://a.test');
      ApplyKey key({
        String? digest = 'd',
        Recipe recipe = recipe,
        TailscaleInbound inbound = const TailscaleInbound(),
        Map<String, Object?> host = const {'secret': 's'},
        CoreOptions options = options,
      }) => (
        digest: digest,
        recipe: recipe,
        tailscaleInbound: inbound,
        host: host,
        options: options,
      );
      AppliedConfig running(ApplyKey key) => AppliedRunning(key, (
        counts: noConfigCounts,
        inputs: (nullProfileSetupState, _inputs(), options),
      ));

      test('only for the same digest, recipe and settings beside them', () {
        expect(canSkipApply(running(key()), key()), isTrue);
        expect(canSkipApply(running(key()), key(digest: 'e')), isFalse);
        expect(
          canSkipApply(
            running(key()),
            key(
              recipe: recipe.withPatch(const [
                PatchEntry.replace(['mode'], 'global'),
              ], hostEffects: true),
            ),
          ),
          isFalse,
        );
        expect(
          canSkipApply(
            running(key()),
            key(inbound: const TailscaleInbound(tcp: [22])),
          ),
          isFalse,
        );
        expect(
          canSkipApply(running(key()), key(host: const {'secret': 't'})),
          isFalse,
        );
        expect(
          canSkipApply(
            running(key()),
            key(options: const CoreOptions(testUrl: 'https://b.test')),
          ),
          isFalse,
        );
      });

      test('never without a digest or a running config', () {
        expect(
          canSkipApply(running(key(digest: null)), key(digest: null)),
          isFalse,
        );
        expect(canSkipApply(const AppliedFallback(), key()), isFalse);
        expect(canSkipApply(const AppliedUnknown(), key()), isFalse);
      });
    });

    group('the progress bar', () {
      const settled = Duration(milliseconds: 1100);

      Future<
        ({
          ProviderContainer container,
          SetupAction action,
          List<bool> atInspect,
          List<bool> atApply,
        })
      >
      scene(
        CoreMocks mocks,
        Profile profile, {
        List<Override> extra = const [],
      }) async {
        final api = mocks.api;
        final atInspect = <bool>[];
        final atApply = <bool>[];
        late ProviderContainer scoped;
        bool loading() => scoped.read(loadingProvider(LoadingTag.proxies));
        when(
          () => api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((_) async {
          atInspect.add(loading());
          return _previewed();
        });
        when(() => _applied(api)).thenAnswer((_) async {
          atApply.add(loading());
          return const ConfigApplyResult(digest: 'd');
        });
        when(() => api.providers()).thenAnswer((_) async => const []);
        scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  nullProfileSetupState.copyWith(profileId: profileId),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
            ...extra,
          ],
        );
        addTearDown(scoped.dispose);
        globalState.container = scoped;
        addTearDown(() => globalState.appliedConfig = const AppliedUnknown());
        return (
          container: scoped,
          action: scoped.read(setupActionProvider.notifier),
          atInspect: atInspect,
          atApply: atApply,
        );
      }

      test('runs from the first Core read to the end of the push', () async {
        final mocks = coreMocks();
        final run = await scene(mocks, Profile.normal(label: 'p'));

        expect(await run.action.applyProfile(force: true), isTrue);

        expect(run.atInspect, [true]);
        expect(run.atApply, [true]);
        await Future<void>.delayed(settled);
        expect(run.container.read(loadingProvider(LoadingTag.proxies)), false);
      });

      test('covers a profile the Core finds unchanged, then ends', () async {
        final mocks = coreMocks();
        final run = await scene(mocks, Profile.normal(label: 'p'));
        await run.action.applyProfile(force: true);
        await Future<void>.delayed(settled);

        await run.action.applyProfile();

        expect(run.atInspect, [true, true]);
        expect(run.atApply, hasLength(1));
        await Future<void>.delayed(settled);
        expect(run.container.read(loadingProvider(LoadingTag.proxies)), false);
      });

      test('ends when the params fail to read, and the error reaches the '
          'caller without a push', () async {
        final mocks = coreMocks();
        final run = await scene(
          mocks,
          Profile.normal(label: 'p'),
          extra: [
            coreOptionsProvider.overrideWith(
              (_) => throw StateError('unreadable'),
            ),
          ],
        );

        await expectLater(
          run.action.applyProfile(force: true),
          throwsA(isA<ProviderException>()),
        );

        expect(run.atApply, isEmpty);
        await Future<void>.delayed(settled);
        expect(run.container.read(loadingProvider(LoadingTag.proxies)), false);
      });

      test('ends when the push fails', () async {
        final mocks = coreMocks();
        final run = await scene(mocks, Profile.normal(label: 'p'));
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => throw StateError('refused'));

        expect(await run.action.applyProfile(force: true), isFalse);

        await Future<void>.delayed(settled);
        expect(run.container.read(loadingProvider(LoadingTag.proxies)), false);
      });
    });

    test('the preview shows the config the Core makes', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((call) async {
        final document = call.namedArguments[#document] as bool;
        return ProfilePreview(document: document ? 'proxies: []\n' : null);
      });
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          setupStateProvider.overrideWith(
            (_, profileId) =>
                nullProfileSetupState.copyWith(profileId: profileId),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      final yaml = await scoped
          .read(setupActionProvider.notifier)
          .getProfileWithId(profile.id);

      expect(yaml, 'proxies: []\n');
    });

    test(
      'the extend page reads only the outbounds of a profile file',
      () async {
        final profile = Profile.normal(label: 'p');
        final mocks = coreMocks();
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer(
          (_) async => const ProfilePreview(
            proxies: [OutboundRef(name: 'a', type: 'ss')],
            proxyGroups: [OutboundRef(name: 'g', type: 'select')],
          ),
        );
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            coreHandlerProvider.overrideWithValue(mocks.controller),
          ],
        );
        addTearDown(scoped.dispose);

        final config = await scoped.read(
          clashConfigProvider(profile.id).future,
        );

        expect(
          {
            for (final proxy in config.proxies) proxy.name: proxy.type,
            for (final group in config.proxyGroups) group.name: group.type,
          },
          {'a': 'ss', 'g': GroupType.Selector},
        );
      },
    );

    test('a desktop start, stop and start again each reach the engine once, in '
        'that order', () async {
      final mocks = coreMocks();
      final engine = <String>[];
      when(() => mocks.api.startEngine()).thenAnswer((_) async {
        engine.add('start');
      });
      when(() => mocks.api.stopEngine()).thenAnswer((_) async {
        engine.add('stop');
      });
      when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          commonActionProvider.overrideWith(TestCommonAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.read(initProvider.notifier).value = true;
      final setup = scoped.read(setupActionProvider.notifier);

      await setup.setRunning(true);
      expect(engine, ['start']);
      expect(scoped.read(isStartProvider), isTrue);

      await setup.setRunning(false);
      expect(engine, ['start', 'stop']);
      expect(scoped.read(isStartProvider), isFalse);

      await setup.setRunning(true);
      expect(engine, ['start', 'stop', 'start']);

      await setup.setRunning(false);
      expect(engine, ['start', 'stop', 'start', 'stop']);
    });

    test(
      'a start applies the profile again only once its inputs changed',
      () async {
        final profile = Profile.normal(label: 'p');
        final mocks = coreMocks();
        when(
          () =>
              mocks.api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((_) async => _previewed());
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        when(() => mocks.api.startEngine()).thenAnswer((_) async {});
        when(() => mocks.api.stopEngine()).thenAnswer((_) async {});
        when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  nullProfileSetupState.copyWith(profileId: profileId),
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            commonActionProvider.overrideWith(TestCommonAction.new),
            setupActionProvider.overrideWith(_UnflooredDebounceSetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.read(initProvider.notifier).value = true;
        final setupAction = scoped.read(setupActionProvider.notifier);
        await setupAction.applyProfile(force: true);
        verify(() => _applied(mocks.api)).called(1);

        await setupAction.setRunning(true);
        await Future<void>.delayed(const Duration(milliseconds: 800));
        verifyNever(() => _applied(mocks.api));

        await setupAction.setRunning(false);
        scoped.read(patchClashConfigProvider.notifier).value = scoped
            .read(patchClashConfigProvider)
            .copyWith(testUrl: 'https://example.com/204');
        await setupAction.setRunning(true);
        await Future<void>.delayed(const Duration(milliseconds: 800));
        verify(() => _applied(mocks.api)).called(1);
        await setupAction.setRunning(false);
      },
    );

    test('a Tailscale change whose apply a stop dropped reaches the Core with '
        'the next start', () async {
      final profile = Profile.normal(label: 'p');
      final mocks = coreMocks();
      when(
        () => mocks.api.previewProfile(any(), document: any(named: 'document')),
      ).thenAnswer((_) async => _previewed());
      final meshes = <Object?>[];
      final reapplied = Completer<void>();
      when(() => _applied(mocks.api)).thenAnswer((invocation) async {
        meshes.add(_patchedOf(invocation, 'mesh'));
        if (meshes.length == 2) {
          reapplied.complete();
        }
        return const ConfigApplyResult(digest: 'd');
      });
      when(() => mocks.api.startEngine()).thenAnswer((_) async {});
      when(() => mocks.api.stopEngine()).thenAnswer((_) async {});
      when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          setupStateProvider.overrideWith(
            (_, profileId) =>
                nullProfileSetupState.copyWith(profileId: profileId),
          ),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          commonActionProvider.overrideWith(TestCommonAction.new),
          setupActionProvider.overrideWith(_UnflooredDebounceSetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.listen(tailscaleSettingProvider, (_, _) {});
      scoped.read(initProvider.notifier).value = true;
      final setupAction = scoped.read(setupActionProvider.notifier);
      await setupAction.applyProfile(force: true);
      await setupAction.setRunning(true);

      scoped.read(tailscaleSettingProvider.notifier).value = const Tailscale(
        enable: true,
        hostname: 'desk',
      );
      setupAction.applyProfileDebounce(silence: true);
      await setupAction.setRunning(false);
      await setupAction.setRunning(true);
      debouncer.flush(FunctionTag.applyProfile);
      await reapplied.future.timeout(const Duration(seconds: 10));

      expect(meshes.last, isNotNull);
      await setupAction.setRunning(false);
    });

    test(
      'a batch reapply retries the missing rule set and logs its name and error',
      () async {
        final testDatabase = useTestDatabase();
        final profile = Profile.custom(label: 'p');
        await testDatabase.profiles.put(profile.toCompanion());
        const label = 'https://user:pass@a.test/r?token=private-value';
        const remote = 'https://example.com/missing';
        final mocks = coreMocks();
        final attempts = <String>[];
        when(
          () => mocks.api.inspectRuleSet(any(), url: any(named: 'url')),
        ).thenAnswer((call) async {
          if (call.namedArguments[#url] == remote) {
            attempts.add('download');
            throw const CoreMethodException(
              code: 'rule_set_invalid',
              message: 'private-message',
              details: 'private-detail',
            );
          }
          return const RuleSetInfoDto(behavior: 'domain', format: 'yaml');
        });
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
        when(() => mocks.api.providers()).thenAnswer((_) async => const []);
        final setup = _ObservedReapply();
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(() => setup),
          ],
        );
        addTearDown(scoped.dispose);
        scoped
          ..listen(customProxiesProvider, (_, _) {})
          ..listen(clashProvidersProvider, (_, _) {})
          ..listen(proxyGroupsProvider(profile.id), (_, _) {})
          ..listen(profileRulesProvider(profile.id), (_, _) {})
          ..listen(proxyDialersProvider(profile.id), (_, _) {});
        await pumpEventQueue();
        final logs = <String>[];
        final previous = debugPrint;
        addTearDown(() => debugPrint = previous);
        debugPrint = (message, {wrapWidth}) => logs.add(message ?? '');
        final profiles = scoped.read(profilesActionProvider.notifier);
        final config = await profiles.readCustomImport(
          profile.id,
          utf8.encode('''
rule-providers:
  Local: {type: inline, payload: [example.com]}
  "$label": {type: http, url: $remote}
rules:
  - RULE-SET,Local,DIRECT
  - "RULE-SET,$label,REJECT"
'''),
        );
        await profiles.importCustomProfile(profile.id, config);
        await pumpEventQueue();
        expect(attempts, ['download']);
        debouncer.flush(FunctionTag.applyProfile);
        expect(await setup.reapplied, isTrue);
        expect(attempts, ['download', 'download']);
        verify(() => _applied(mocks.api)).called(1);
        expect(
          logs.join(),
          contains(
            'prepare rule set $label: CoreMethodException(rule_set_invalid, private-message, private-detail)',
          ),
        );
      },
    );

    test('a custom profile declares only the proxies and providers it names, '
        'without a profile file', () async {
      final profile = Profile.custom(label: 'p');
      final mocks = coreMocks();
      _stubPreview(mocks.api);
      const appProxy = CustomProxy(
        id: 11,
        definition: {'name': 'mine', 'type': 'socks5', 'server': '::1'},
      );
      const unusedProxy = CustomProxy(
        id: 15,
        definition: {'name': 'spare', 'type': 'socks5', 'server': '::1'},
      );
      const appRule = ClashProvider(
        id: 12,
        label: 'appRules',
        url: 'https://example.com/r.yaml',
        behavior: RuleProviderBehavior.domain,
        format: RuleProviderFormat.yaml,
      );
      final source = File(await appRule.path)..createSync(recursive: true);
      addTearDown(source.deleteSync);
      const unusedRule = ClashProvider(
        id: 13,
        label: 'unused',
        url: 'https://example.com/u.yaml',
      );
      const localRule = ClashProvider(
        id: 14,
        label: 'localRules',
        behavior: RuleProviderBehavior.classical,
        format: RuleProviderFormat.yaml,
      );
      const nestedRule = ClashProvider(
        id: 16,
        label: 'nestedRules',
        behavior: RuleProviderBehavior.classical,
        format: RuleProviderFormat.yaml,
      );
      final setupState = nullProfileSetupState.copyWith(
        profileId: profile.id,
        profileType: ProfileType.custom,
        proxyGroups: [
          const ProxyGroup(
            id: 1,
            name: 'g',
            type: GroupType.Selector,
            proxies: ['mine'],
            use: ['sub'],
          ),
        ],
        rules: [
          Rule.parse('RULE-SET,appRules,DIRECT', id: 2),
          Rule.parse('RULE-SET,localRules,DIRECT', id: 3),
          Rule.parse(
            'AND,((RULE-SET,nestedRules),(NETWORK,UDP)),REJECT',
            id: 4,
          ),
        ],
        clashProviders: const [appRule, unusedRule, localRule, nestedRule],
        profileProviders: const {'sub': 42},
        appProxies: const [appProxy, unusedProxy],
      );
      final scoped = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      final res = await _previewedRecipe(
        scoped,
        mocks.api,
        setupState,
        _inputs(),
      );
      final config = _sourceOf(res);
      final proxyProviders = config['proxy-providers'] as Map;

      expect(proxyProviders.keys, {'sub'});
      expect((config['proxies'] as List).single['name'], 'mine');
      expect(proxyProviders['sub']['type'], 'file');
      expect(proxyProviders['sub']['path'], await appPath.getProfilePath('42'));
      expect((config['proxy-groups'] as List).single['name'], 'g');
      expect(config['rules'], [
        'RULE-SET,appRules,DIRECT',
        'RULE-SET,localRules,DIRECT',
        'AND,((RULE-SET,nestedRules),(NETWORK,UDP)),REJECT',
      ]);
      expect(config['rule-providers'].containsKey('nestedRules'), isTrue);
      final remote = config['rule-providers']['appRules'] as Map;
      expect(remote['type'], 'file');
      expect(remote.containsKey('url'), isFalse);
      expect(remote.containsKey('behavior'), isFalse);
      expect(remote.containsKey('format'), isFalse);
      expect(remote['path'], source.path);
      expect(config['rule-providers'].containsKey('unused'), isFalse);
      final local = config['rule-providers']['localRules'] as Map;
      expect(local['type'], 'file');
      expect(local.containsKey('url'), isFalse);
      expect(
        local['path'],
        await appPath.getProviderCachePath(localRule.fileName),
      );
    });

    composedTest('with no profile the config carries the settings and MITM, '
        'and no rule or proxy, so everything goes direct', () async {
      final mocks = coreMocks();
      _stubPreview(mocks.api);
      final scoped = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      final res = await _previewedRecipe(
        scoped,
        mocks.api,
        nullProfileSetupState,
        _inputs(
          const PatchClashConfig(
            mitm: Mitm(enable: true, hostname: ['a.example']),
          ),
        ),
      );
      final config = await _composedSource(res);

      expect(res.source, await appPath.getProfileSourcePath(emptySourceName));
      expect(config['mitm']['enable'], isTrue);
      expect(config['mitm']['hostname'], contains('a.example'));
      expect(config['tun'], isA<Map>());
      expect(config['dns'], isA<Map>());
      expect(config['mode'], 'rule');
      expect(config['rules'], isEmpty);
      expect(config['proxies'] ?? const [], isEmpty);
    });

    test('a provider a custom profile names carries its options', () async {
      final profile = Profile.custom(label: 'p');
      final mocks = coreMocks();
      _stubPreview(mocks.api);
      final setupState = nullProfileSetupState.copyWith(
        profileId: profile.id,
        profileType: ProfileType.custom,
        proxyGroups: [
          const ProxyGroup(
            id: 1,
            name: 'g',
            type: GroupType.Selector,
            use: ['sub', 'plain'],
          ),
        ],
        profileProviders: const {'sub': 42, 'plain': 43},
        overrides: const ProfileOverrides(
          proxyProviders: {
            'sub': ProxyProviderOptions(
              healthCheck: ProviderHealthCheck(interval: 600),
              filter: 'HK',
              excludeFilter: 'expire',
            ),
          },
        ),
      );
      final scoped = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      final res = await _previewedRecipe(
        scoped,
        mocks.api,
        setupState,
        _inputs(),
      );
      final providers = _sourceOf(res)['proxy-providers'];

      expect(providers['sub']['filter'], 'HK');
      expect(providers['sub']['exclude-filter'], 'expire');
      expect(providers['sub']['health-check'], {
        'enable': true,
        'url': defaultTestUrl,
        'interval': 600,
      });
      expect(providers['sub']['type'], 'file');
      expect((providers['plain'] as Map).keys, {'type', 'path'});
    });

    test('a custom profile group taking in every proxy or provider declares '
        'none the profile does not name', () async {
      final profile = Profile.custom(label: 'p');
      final mocks = coreMocks();
      _stubPreview(mocks.api);
      final setupState = nullProfileSetupState.copyWith(
        profileId: profile.id,
        profileType: ProfileType.custom,
        proxyGroups: [
          const ProxyGroup(
            id: 1,
            name: 'g',
            type: GroupType.Selector,
            filter: 'HK',
            includeAllProxies: true,
            includeAllProviders: true,
          ),
          const ProxyGroup(
            id: 2,
            name: 'h',
            type: GroupType.Selector,
            proxies: ['mine'],
            use: ['sub'],
          ),
        ],
        profileProviders: const {'sub': 42, 'plain': 43},
        appProxies: const [
          CustomProxy(id: 11, definition: {'name': 'mine', 'type': 'direct'}),
          CustomProxy(id: 15, definition: {'name': 'spare', 'type': 'direct'}),
        ],
      );
      final scoped = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);

      final res = await _previewedRecipe(
        scoped,
        mocks.api,
        setupState,
        _inputs(),
      );
      final config = _sourceOf(res);

      expect((config['proxy-providers'] as Map).keys, {'sub'});
      expect([for (final proxy in config['proxies']) proxy['name']], ['mine']);
      final group = (config['proxy-groups'] as List).first as Map;
      expect(group['include-all-proxies'], isTrue);
      expect(group['include-all-providers'], isTrue);
    });

    composedTest(
      'without a profile the Core still opens the mixed port the Android '
      'VPN advertises as its HTTP proxy',
      () async {
        final mocks = coreMocks();
        _stubPreview(mocks.api);
        final scoped = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);

        final res = await _previewedRecipe(
          scoped,
          mocks.api,
          nullProfileSetupState,
          _inputs(const PatchClashConfig(mixedPort: 7899)),
        );
        final config = await _composedSource(res);

        expect(config['mixed-port'], 7899);
        expect(config['skip-auth-prefixes'], isEmpty);
      },
    );

    test('only a profile with a file of its own has its script run', () async {
      final script = Script(
        id: 77,
        label: 'script',
        lastUpdateTime: DateTime(2026),
      );
      await File(
        await script.path,
      ).writeAsStringAtomically('const main = (config) => config;');
      final mocks = coreMocks();
      _stubPreview(mocks.api);
      final scoped = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(SetupAction.new),
        ],
      );
      addTearDown(scoped.dispose);
      Future<Recipe> recipeOf(ProfileType type) => (_previewedRecipe(
        scoped,
        mocks.api,
        nullProfileSetupState.copyWith(
          profileId: 5,
          profileType: type,
          script: script,
        ),
        _inputs(),
      ));

      expect((await recipeOf(ProfileType.custom)).script, isNull);
      for (final type in [ProfileType.file, ProfileType.url]) {
        expect((await recipeOf(type)).script, await script.path);
      }
    });

    composedTest(
      'puts the added rules ahead of what the script returns',
      () async {
        final script = Script(
          id: 78,
          label: 'script',
          lastUpdateTime: DateTime(2026),
        );
        await File(
          await script.path,
        ).writeAsStringAtomically('const main = (config) => config;');
        final mocks = coreMocks();
        _stubPreview(mocks.api);
        final scoped = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);

        final res = await _previewedRecipe(
          scoped,
          mocks.api,
          nullProfileSetupState.copyWith(
            profileId: 5,
            script: script,
            addedRules: [
              Rule.parse('DOMAIN,added.com,REJECT', id: 1),
              Rule.parse(
                'DOMAIN,placeholder.com,MATCH',
                id: 2,
              ).copyWith(customExit: true),
            ],
          ),
          _inputs(),
        );
        final scripted = await composedByCore({
          'proxy-groups': [
            {
              'name': 'FromScript',
              'type': 'select',
              'proxies': ['DIRECT'],
            },
          ],
          'rules': ['DOMAIN,script.com,DIRECT', 'MATCH,FromScript'],
        }, res.patch);

        expect(res.script, await script.path);
        expect(scripted['rules'], [
          'DOMAIN,added.com,REJECT',
          'DOMAIN,placeholder.com,FromScript',
          'DOMAIN,script.com,DIRECT',
          'MATCH,FromScript',
        ]);
      },
    );

    test(
      'a rejected setupConfig without a handoff reports failure, not success',
      () async {
        final mocks = coreMocks();
        when(() => _applied(mocks.api)).thenThrow(StateError('rejected'));
        final scoped = ProviderContainer(
          overrides: [
            currentProfileProvider.overrideWithValue(null),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);

        final succeeded = await scoped
            .read(setupActionProvider.notifier)
            .applyProfile(force: true);

        expect(succeeded, isFalse);
        verify(() => _applied(mocks.api)).called(1);
      },
    );

    test(
      'a listener handoff failure during initialize rolls back running',
      () async {
        final mocks = coreMocks();
        when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
        when(
          () => _applied(mocks.api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        final scoped = ProviderContainer(
          overrides: [
            currentProfileProvider.overrideWithValue(null),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(
              _ListenerHandoffFailureSetupAction.new,
            ),
          ],
        );
        addTearDown(scoped.dispose);
        final handoffAction =
            scoped.read(setupActionProvider.notifier)
                as _ListenerHandoffFailureSetupAction;

        await handoffAction.setRunning(true, initialize: true);

        expect(handoffAction.coreRunningCalls, [true, false]);
        expect(scoped.read(runTimeProvider), isNull);
        verify(() => _applied(mocks.api)).called(1);
      },
    );

    test(
      'a non-empty setupConfig message during initialize rolls back running',
      () async {
        final mocks = coreMocks();
        when(() => mocks.api.resetTraffic()).thenAnswer((_) async {});
        when(
          () => mocks.api.watchTraffic(intervalMs: any(named: 'intervalMs')),
        ).thenAnswer((_) => const Stream.empty());
        when(() => mocks.api.lastWarnings()).thenAnswer((_) async => const []);
        when(() => _applied(mocks.api)).thenAnswer(
          (_) async => throw CoreMethodException.fromError({
            'message': 'config rejected',
            'data': {
              'kind': 'rejected',
              'issues': [
                {'message': 'config rejected'},
              ],
              'fellBack': true,
            },
          }),
        );
        final scoped = ProviderContainer(
          overrides: [
            currentProfileProvider.overrideWithValue(null),
            setupStateProvider.overrideWith((_, _) => nullProfileSetupState),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(_MessageFailureSetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
        scoped.read(configWarningsStateProvider.notifier).value = const [
          ConfigWarning(
            level: ConfigWarningLevel.warning,
            path: 'stale',
            message: 'old',
          ),
        ];
        final banners = <String>[];
        final print = debugPrint;
        debugPrint = (message, {wrapWidth}) => banners.add(message ?? '');
        addTearDown(() => debugPrint = print);
        final messageAction =
            scoped.read(setupActionProvider.notifier)
                as _MessageFailureSetupAction;

        await messageAction.setRunning(true, initialize: true);

        expect(messageAction.coreRunningCalls, [true, false]);
        expect(scoped.read(runTimeProvider), isNull);
        expect(scoped.read(coreStateSyncProvider).rejected, isTrue);
        expect(scoped.read(configWarningsStateProvider), isEmpty);
        expect(banners, contains('[APP] banner: config rejected'));
        expect(
          banners.where((line) => line.contains('ParallelWaitError')),
          isEmpty,
        );
        verify(() => _applied(mocks.api)).called(1);
      },
    );

    group('TUN authorization against restarts and patches', () {
      final profile = Profile.normal(label: 'p', url: 'http://127.0.0.1:9/');
      late MockCoreApi api;
      late MockCoreBackend backend;
      DesktopCoreSession? session;
      var revision = 0;

      ProviderContainer scopedWith(
        _ScriptedGrantSetupAction setupAction, {
        _StubLifecycleCoreAction? coreAction,
        FutureOr<SetupState> Function()? setupState,
      }) {
        final mocks = coreMocks();
        api = mocks.api;
        backend = mocks.backend;
        session = null;
        revision = 0;
        coreAction?.submit = () => ++revision;
        when(() => backend.session).thenAnswer((_) => session);
        when(() => backend.lifecycleRevision).thenAnswer((_) => revision);
        when(
          () => api.patchConfig(any(), generation: any(named: 'generation')),
        ).thenAnswer((_) async => 1);
        when(() => api.lastWarnings()).thenAnswer((_) async => const []);
        final scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
            setupStateProvider.overrideWith(
              (_, _) => setupState?.call() ?? nullProfileSetupState,
            ),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(() => setupAction),
            commonActionProvider.overrideWith(TestCommonAction.new),
            if (coreAction != null)
              coreActionProvider.overrideWith(() => coreAction),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.listen(patchClashConfigProvider, (_, _) {});
        scoped.read(setupActionProvider.notifier);
        return scoped;
      }

      void setTun(ProviderContainer scoped, {required bool enable}) {
        scoped
            .read(patchClashConfigProvider.notifier)
            .update((state) => state.copyWith.tun(enable: enable));
      }

      TunAuthorization authorization(ProviderContainer scoped) =>
          scoped.read(tunAuthorizationStateProvider);

      List<ConfigPatch> patches() => verify(
        () =>
            api.patchConfig(captureAny(), generation: any(named: 'generation')),
      ).captured.cast<ConfigPatch>();

      test('a grant inside a restart restarts the Core again instead of '
          'waiting on the restart it runs in', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.success,
        ]);
        final coreAction = _StubLifecycleCoreAction();
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        setTun(scoped, enable: true);
        restartGate.complete();

        expect(await restart.timeout(const Duration(seconds: 5)), isTrue);
        expect(setupAction.authorizeCalls, 1);
        expect(coreAction.lifecycleRestarts, 2);
        verify(() => _applied(api)).called(1);
      });

      test('a restart collects usage before it replaces the Core', () async {
        final coreAction = _StubLifecycleCoreAction();
        final scoped = scopedWith(
          _ScriptedGrantSetupAction([]),
          coreAction: coreAction,
        );
        scoped.read(coreStatusProvider.notifier).value = CoreStatus.connected;
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        final restartsAtTake = <int>[];
        when(() => api.takeUsage()).thenAnswer((_) async {
          restartsAtTake.add(coreAction.lifecycleRestarts);
          return const UsageBatch();
        });

        await scoped.read(coreActionProvider.notifier).restartCore();

        expect(restartsAtTake, [0, 0]);
      });

      test('a grant that arrives while a restart applies gets a Core started '
          'after it', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.success,
        ]);
        final coreAction = _StubLifecycleCoreAction();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        final firstApply = Completer<ConfigApplyResult>();
        final firstApplyStarted = Completer<void>();
        var applies = 0;
        when(() => _applied(api)).thenAnswer((_) {
          if (++applies > 1) {
            return Future.value(const ConfigApplyResult(digest: 'd'));
          }
          firstApplyStarted.complete();
          return firstApply.future;
        });

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await firstApplyStarted.future;
        setTun(scoped, enable: true);
        final patch = setupAction.updateConfig();
        await pumpEventQueue();
        firstApply.complete(const ConfigApplyResult(digest: 'd'));
        await Future.wait([restart, patch]).timeout(const Duration(seconds: 5));
        await pumpEventQueue();

        expect(setupAction.authorizeCalls, 1);
        expect(coreAction.lifecycleRestarts, 2);
        expect(authorization(scoped), isA<TunGrant>());
      });

      for (final during in ['running', 'stopped', 'replaced', 'reapply']) {
        test('desktop listener on the final Core after $during', () async {
          final setupAction = _ScriptedGrantSetupAction([
            () async => AuthorizeCode.success,
          ]);
          final coreAction = _StubLifecycleCoreAction();
          final scoped = scopedWith(setupAction, coreAction: coreAction);
          scoped.read(initProvider.notifier).value = true;
          when(() => api.resetTraffic()).thenAnswer((_) async {});
          when(() => api.providers()).thenAnswer((_) async => const []);
          scoped.listen(vpnOptionsProvider, (_, _) {});
          await scoped.read(vpnOptionsProvider.future);
          setupAction.resumeOnRestart();
          final firstApply = Completer<ConfigApplyResult>();
          final firstApplyStarted = Completer<void>();
          var applies = 0;
          when(() => _applied(api)).thenAnswer((_) {
            if (++applies > 1) {
              return Future.value(const ConfigApplyResult(digest: 'd'));
            }
            firstApplyStarted.complete();
            return firstApply.future;
          });

          final restart = scoped
              .read(coreActionProvider.notifier)
              .restartCore();
          await firstApplyStarted.future;
          await pumpEventQueue();
          expect(setupAction.coreRunningCalls, [true]);
          final again = during != 'reapply';
          if (during == 'stopped' || during == 'replaced') {
            await setupAction.setRunning(false);
            if (during == 'replaced') await setupAction.setRunning(true);
          }
          if (again) setTun(scoped, enable: true);
          final joined = setupAction.restartCore();
          await pumpEventQueue();
          final before = setupAction.coreRunningCalls.length;
          coreAction.onRestart = () {
            setupAction.serviceStart = null;
            return session = _session(revision);
          };
          firstApply.complete(const ConfigApplyResult(digest: 'd'));
          expect(
            await Future.wait([
              restart,
              joined,
            ]).timeout(const Duration(seconds: 5)),
            [true, true],
          );
          await pumpEventQueue();

          expect(setupAction.authorizeCalls, again ? 1 : 0);
          expect(coreAction.lifecycleRestarts, again ? 2 : 1);
          expect(applies, 2);
          expect(setupAction.coreRunningCalls.skip(before), [
            if (again && during != 'stopped') true,
          ]);
          expect(setupAction.serviceStart != null, during != 'stopped');
          if (again) expect(authorization(scoped), isA<TunGrant>());
        });
      }

      for (final (name, arrange)
          in <(String, void Function(_StubLifecycleCoreAction))>[
            (
              'is superseded',
              (core) => core.outcome = CoreLifecycleOutcome.superseded,
            ),
            ('throws', (core) => core.restartError = StateError('no Core')),
          ]) {
        test('a grant whose restart $name gives the caller its failure and '
            'is taken back', () async {
          final setupAction = _ScriptedGrantSetupAction([
            () async => AuthorizeCode.success,
          ]);
          final coreAction = _StubLifecycleCoreAction();
          arrange(coreAction);
          final scoped = scopedWith(setupAction, coreAction: coreAction);
          setTun(scoped, enable: true);

          final applied = setupAction.applyProfile(force: true);

          if (coreAction.restartError == null) {
            expect(await applied, isFalse);
          } else {
            await expectLater(applied, throwsStateError);
          }
          expect(authorization(scoped), isA<TunUnasked>());
        });
      }

      test('a grant whose restart fails to apply is taken back', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.success,
        ]);
        final coreAction = _StubLifecycleCoreAction();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        var applies = 0;
        when(() => _applied(api)).thenAnswer((_) async {
          applies++;
          throw StateError('rejected');
        });
        setTun(scoped, enable: true);

        expect(await setupAction.applyProfile(force: true), isFalse);
        expect(applies, 1);
        expect(authorization(scoped), isA<TunUnasked>());
      });

      test('a grant that joins a running restart waits for its end and is '
          'taken back when it is superseded', () async {
        final asked = Completer<void>();
        final setupAction = _ScriptedGrantSetupAction([
          () async {
            asked.complete();
            return AuthorizeCode.success;
          },
        ]);
        final coreAction = _StubLifecycleCoreAction()
          ..outcome = CoreLifecycleOutcome.superseded;
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        setTun(scoped, enable: true);

        var settled = false;
        final applied = setupAction
            .applyProfile(force: true)
            .whenComplete(() => settled = true);
        await asked.future;
        await pumpEventQueue();
        expect(authorization(scoped), isA<TunGrant>());
        expect(settled, isFalse);
        restartGate.complete();

        expect(await applied, isFalse);
        expect(await restart, isFalse);
        expect(coreAction.lifecycleRestarts, 1);
        expect(authorization(scoped), isA<TunUnasked>());
      });

      test('an authorization that throws leaves none behind', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => throw StateError('dialog gone'),
        ]);
        final scoped = scopedWith(setupAction);

        await expectLater(setupAction.requestAdmin(true), throwsStateError);
        expect(authorization(scoped), isA<TunUnasked>());
      });

      test('a grant reaches only a Core launched after it', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.success,
        ]);
        final coreAction = _StubLifecycleCoreAction()
          ..onRestart = () => session = _session(revision);
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        session = _session(1);
        revision = 1;
        setTun(scoped, enable: true);

        final granted = setupAction.updateConfig();
        await pumpEventQueue();
        await setupAction.updateConfig();
        restartGate.complete();
        await granted;
        await setupAction.updateConfig();

        final sent = verify(
          () => api.patchConfig(
            captureAny(),
            generation: captureAny(named: 'generation'),
          ),
        ).captured;
        expect(sent, hasLength(4));
        expect((sent[0] as ConfigPatch).tun?.enable, isFalse);
        expect(sent[1], 1);
        expect((sent[2] as ConfigPatch).tun?.enable, isTrue);
        expect(sent[3], 2);
      });

      test('a Core that had to run under the Helper and did not fails the '
          'TUN authorization', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.none,
        ])..helperGrants = true;
        final coreAction = _StubLifecycleCoreAction()
          ..onRestart = () =>
              session = _session(1, helperDemand: setupAction.helperDemand());
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        setTun(scoped, enable: true);
        expect(await setupAction.requestAdmin(true), isNotNull);

        await scoped.read(coreActionProvider.notifier).startCore();

        expect(authorization(scoped), isA<TunDisabled>());
      });

      test('a Core the Helper runs keeps the TUN authorization', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.none,
        ])..helperGrants = true;
        final coreAction = _StubLifecycleCoreAction()
          ..onRestart = () => session = _session(
            1,
            owner: CoreProcessOwner.helper,
            helperDemand: setupAction.helperDemand(),
          );
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        setTun(scoped, enable: true);
        expect(await setupAction.requestAdmin(true), isNotNull);

        await scoped.read(coreActionProvider.notifier).startCore();

        expect(authorization(scoped), isA<TunGrant>());
      });

      test('a direct Core chosen before a grant does not fail the grant it '
          'never needed the Helper for', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.success,
        ])..helperGrants = true;
        final coreAction = _StubLifecycleCoreAction();
        final launched = coreAction.startGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        coreAction.onRestart = () => session = _session(1);

        final started = scoped.read(coreActionProvider.notifier).startCore();
        await pumpEventQueue();
        setTun(scoped, enable: true);
        expect(await setupAction.requestAdmin(true), isNotNull);
        launched.complete();
        await started;

        expect(authorization(scoped), isA<TunGrant>());
      });

      test('a direct Core whose need for the Helper went away before it '
          'committed leaves the TUN authorization alone', () async {
        final setupAction = _ScriptedGrantSetupAction([])
          ..helperGrants = true
          ..installed = true;
        final coreAction = _StubLifecycleCoreAction();
        final launched = coreAction.startGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        setTun(scoped, enable: true);
        final demand = setupAction.helperDemand();
        expect(demand, isNotNull);
        coreAction.onRestart = () =>
            session = _session(1, helperDemand: demand);

        final started = scoped.read(coreActionProvider.notifier).startCore();
        await pumpEventQueue();
        setTun(scoped, enable: false);
        launched.complete();
        await started;

        expect(authorization(scoped), isNot(isA<TunDisabled>()));
      });

      test('a launch needs the Helper only for a TUN it grants or an install '
          'it knows of, and for the same grant at commit', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.none,
        ])..helperGrants = true;
        final scoped = scopedWith(setupAction);

        expect(setupAction.helperDemand(), isNull);
        setTun(scoped, enable: true);
        expect(setupAction.helperDemand(), isNull);
        setupAction.installed = true;
        final installed = setupAction.helperDemand();
        expect(installed, isNotNull);
        expect(setupAction.helperDemand(), same(installed));
        final grant = await setupAction.requestAdmin(true);
        expect(setupAction.helperDemand(), same(grant));
        setupAction.helperGrants = false;
        expect(setupAction.helperDemand(), isNull);
      });

      test('a grant a restart makes in its own apply for a direct Core starts '
          'one the Helper runs before the restart reports success', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.none,
        ])..helperGrants = true;
        final coreAction = _StubLifecycleCoreAction();
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        coreAction.onRestart = () => session = _session(
          revision,
          owner: revision > 1
              ? CoreProcessOwner.helper
              : CoreProcessOwner.direct,
          helperDemand: revision > 1 ? setupAction.helperDemand() : null,
        );
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        setTun(scoped, enable: true);
        restartGate.complete();

        expect(await restart.timeout(const Duration(seconds: 5)), isTrue);
        expect(coreAction.lifecycleRestarts, 2);
        final applied = verify(
          () => api.applyConfig(
            profile: any(named: 'profile'),
            selection: any(named: 'selection'),
            options: any(named: 'options'),
            host: any(named: 'host'),
            tailscaleInbound: any(named: 'tailscaleInbound'),
            generation: captureAny(named: 'generation'),
          ),
        ).captured;
        expect(applied, [2]);
        expect(authorization(scoped), isA<TunGrant>());
      });

      test('a grant made just before a restart that then fails is taken '
          'back', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.none,
        ])..helperGrants = true;
        final coreAction = _StubLifecycleCoreAction()
          ..outcome = CoreLifecycleOutcome.superseded;
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        session = _session(1, owner: CoreProcessOwner.helper);
        setTun(scoped, enable: true);

        expect(
          await scoped.read(coreActionProvider.notifier).restartCore(),
          isFalse,
        );
        expect(setupAction.authorizeCalls, 1);
        expect(authorization(scoped), isA<TunUnasked>());
      });

      test('a restart that fails takes back only the grant it held', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.none,
          () async => AuthorizeCode.none,
        ])..helperGrants = true;
        final coreAction = _StubLifecycleCoreAction()
          ..outcome = CoreLifecycleOutcome.superseded;
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        session = _session(1, owner: CoreProcessOwner.helper);
        setTun(scoped, enable: true);

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        scoped.read(tunAuthorizationStateProvider.notifier).value =
            const TunUnasked();
        expect(await setupAction.requestAdmin(true), isNotNull);
        restartGate.complete();

        expect(await restart, isFalse);
        expect(setupAction.authorizeCalls, 2);
        expect(authorization(scoped), isA<TunGrant>());
      });

      test('a grant made in a restart for the Helper Core it runs is taken '
          'back when that apply fails', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.none,
        ])..helperGrants = true;
        final coreAction = _StubLifecycleCoreAction();
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        coreAction.onRestart = () =>
            session = _session(1, owner: CoreProcessOwner.helper);
        when(() => _applied(api)).thenThrow(StateError('rejected'));

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        setTun(scoped, enable: true);
        restartGate.complete();

        expect(await restart, isFalse);
        expect(setupAction.authorizeCalls, 1);
        expect(coreAction.lifecycleRestarts, 1);
        expect(authorization(scoped), isA<TunUnasked>());
      });

      test('a grant a patch makes while a restart runs joins that restart '
          'the moment it is made, so a restart failing before the patch '
          'settles takes it back and starts no other', () async {
        final granted = Completer<AuthorizeCode>();
        final setupAction = _ScriptedGrantSetupAction([() => granted.future]);
        final coreAction = _StubLifecycleCoreAction()
          ..restartError = StateError('launch failed');
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        session = _session(1);
        revision = 1;
        scoped.listen(tunAuthorizationStateProvider, (_, next) {
          if (next is TunGrant) {
            restartGate.complete();
          }
        });

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        setTun(scoped, enable: true);
        final patch = setupAction.updateConfig();
        await pumpEventQueue();
        granted.complete(AuthorizeCode.success);

        await expectLater(restart, throwsA(isA<StateError>()));
        await patch;
        expect(coreAction.lifecycleRestarts, 1);
        expect(authorization(scoped), isA<TunUnasked>());
        verifyNever(
          () => api.patchConfig(any(), generation: any(named: 'generation')),
        );
      });

      test('a run a restart resumes, whose own apply needs a fresh Core, '
          'keeps bootstrap waiting through a launch that fails, until it is '
          'rolled back', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.success,
        ]);
        final coreAction = _StubLifecycleCoreAction();
        final firstLaunch = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        coreAction.onRestart = () => revision > 1
            ? throw StateError('launch failed')
            : session = _session(revision);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        setupAction.resumeOnRestart();

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        setTun(scoped, enable: true);
        final secondLaunch = coreAction.restartGate = Completer<void>();
        firstLaunch.complete();
        while (coreAction.lifecycleRestarts < 2) {
          await Future<void>.delayed(const Duration(milliseconds: 5));
        }
        var initialized = false;
        final initializing = setupAction.initStatus().then(
          (_) => initialized = true,
        );
        await pumpEventQueue();
        expect(coreAction.lifecycleRestarts, 2);
        expect(scoped.read(isStartProvider), isTrue);
        expect(initialized, isFalse);

        secondLaunch.complete();
        await expectLater(restart, throwsA(isA<StateError>()));
        await initializing;

        expect(scoped.read(isStartProvider), isFalse);
        expect(authorization(scoped), isA<TunUnasked>());
      });

      test('a run a restart begins for a running app is rolled back when '
          'the restart fails', () async {
        final setupAction = _ScriptedGrantSetupAction([]);
        final coreAction = _StubLifecycleCoreAction();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        session = _session(1);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        expect(await setupAction.setRunning(true, initialize: true), isTrue);
        coreAction.onRestart = () => session = _session(2);
        when(() => _applied(api)).thenThrow(StateError('rejected'));

        expect(
          await scoped.read(coreActionProvider.notifier).restartCore(),
          isFalse,
        );
        expect(scoped.read(isStartProvider), isFalse);
        expect(setupAction.coreRunningCalls.last, isFalse);
      });

      test('a stop while a restart launches is not undone by it', () async {
        final setupAction = _ScriptedGrantSetupAction([]);
        final coreAction = _StubLifecycleCoreAction();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        session = _session(1);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        when(() => api.resetTraffic()).thenAnswer((_) async {});
        expect(await setupAction.setRunning(true, initialize: true), isTrue);
        coreAction.onRestart = () => session = _session(2);
        final launch = coreAction.restartGate = Completer<void>();

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        await setupAction.setRunning(false);
        launch.complete();

        expect(await restart, isTrue);
        expect(scoped.read(isStartProvider), isFalse);
        expect(setupAction.coreRunningCalls, [true, false]);
      });

      test('a forwarded start waits for restart preparation but passes '
          'through after listener dispatch', () async {
        final setup = _ScriptedGrantSetupAction([]);
        final core = _StubLifecycleCoreAction();
        final building = Completer<SetupState>();
        final preparing = Completer<void>();
        final applying = Completer<void>();
        final applied = Completer<void>();
        final scoped = scopedWith(
          setup,
          coreAction: core,
          setupState: () {
            if (!preparing.isCompleted) preparing.complete();
            return building.future;
          },
        );
        scoped.read(initProvider.notifier).value = true;
        core.onRestart = () => session = _session(1);
        when(() => _applied(api)).thenAnswer((_) async {
          if (!applying.isCompleted) applying.complete();
          await applied.future;
          return const ConfigApplyResult(digest: 'd');
        });
        setup.resumeOnRestart();
        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await preparing.future;
        await scoped.read(vpnOptionsProvider.future);
        when(() => api.providers()).thenAnswer((_) async => const []);
        expect(scoped.read(coreStatusProvider), CoreStatus.connected);
        expect(scoped.read(isStartProvider), isTrue);
        final early = setup.setRunning(true);
        await pumpEventQueue();
        expect(setup.coreRunningCalls, isEmpty);

        building.complete(nullProfileSetupState);
        await applying.future;
        await pumpEventQueue();
        expect(setup.coreRunningCalls, [true]);
        final late = setup.setRunning(true);
        await pumpEventQueue();
        expect(setup.coreRunningCalls, [true, true]);
        applied.complete();
        expect(await restart, isTrue);
        expect(await early, isTrue);
        expect(await late, isTrue);
      });

      test('a stop while a restart applies keeps it from starting the '
          'listeners again', () async {
        Completer<SetupState>? building;
        var held = false;
        final setupAction = _ScriptedGrantSetupAction([]);
        final coreAction = _StubLifecycleCoreAction();
        final scoped = scopedWith(
          setupAction,
          coreAction: coreAction,
          setupState: () {
            final gate = building;
            if (gate == null) {
              return nullProfileSetupState;
            }
            held = true;
            return gate.future;
          },
        );
        session = _session(1);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        when(() => api.resetTraffic()).thenAnswer((_) async {});
        expect(await setupAction.setRunning(true, initialize: true), isTrue);
        coreAction.onRestart = () => session = _session(2);
        building = Completer<SetupState>();
        scoped.invalidate(setupStateProvider);

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        while (!held) {
          await Future<void>.delayed(const Duration(milliseconds: 5));
        }
        await setupAction.setRunning(false);
        building.complete(nullProfileSetupState);

        expect(await restart, isTrue);
        expect(scoped.read(isStartProvider), isFalse);
        expect(setupAction.coreRunningCalls, [true, false]);
      });

      for (final (name, running, code, whileInitializing) in const [
        ('a stop', false, 'conflict', true),
        ('a stop', false, 'transport_disconnected', false),
        ('a start', true, 'conflict', true),
      ]) {
        final window = whileInitializing
            ? 'before the new Core is initialized'
            : 'while the old Core is torn down';
        test('$name refused $window holds after the restart', () async {
          final setupAction = _ScriptedGrantSetupAction([]);
          final coreAction = _StubLifecycleCoreAction();
          final scoped = scopedWith(setupAction, coreAction: coreAction);
          session = _session(1);
          when(
            () => _applied(api),
          ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
          when(() => api.resetTraffic()).thenAnswer((_) async {});
          scoped.read(initProvider.notifier).value = true;
          // A start reads these before sending, and has to be sent while the
          // Core still refuses.
          scoped.listen(vpnOptionsProvider, (_, _) {});
          await scoped.read(vpnOptionsProvider.future);
          if (!running) {
            expect(await setupAction.setRunning(true), isTrue);
          }
          expect(setupAction.serviceStart != null, !running);
          coreAction.onRestart = () => session = _session(2);
          final gate = Completer<void>();
          whileInitializing
              ? coreAction.initGate = gate
              : coreAction.restartGate = gate;

          final restart = scoped
              .read(coreActionProvider.notifier)
              .restartCore();
          await pumpEventQueue();
          setupAction.refusal = CoreMethodException(
            code: code,
            message: 'refused',
          );
          final request = setupAction
              .setRunning(running)
              .then<Object>((done) => done, onError: (Object error) => error);
          await pumpEventQueue();
          expect(setupAction.coreRunningCalls, [true, if (!running) false]);
          setupAction.refusal = null;
          gate.complete();
          await restart;
          final outcome = await request;
          await pumpEventQueue();

          expect(scoped.read(isStartProvider), running);
          expect(setupAction.serviceStart != null, running);
          expect(outcome, isTrue);
        });
      }

      test('a restart whose cleanup breaks on disposal still ends', () async {
        final coreAction = _StubLifecycleCoreAction()
          ..restartError = StateError('launch failed');
        final launch = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(
          _ScriptedGrantSetupAction([]),
          coreAction: coreAction,
        );

        var ended = false;
        unawaited(
          scoped
              .read(coreActionProvider.notifier)
              .restartCore()
              .then<void>((_) {}, onError: (Object _) {})
              .whenComplete(() => ended = true),
        );
        await pumpEventQueue();
        scoped.dispose();
        launch.complete();
        await pumpEventQueue();

        expect(ended, isTrue);
      });

      test('two fresh requests share a replacement even when a reapply joins '
          'after them', () async {
        final setupAction = _ScriptedGrantSetupAction([
          () async => AuthorizeCode.success,
          () async => AuthorizeCode.success,
        ]);
        final coreAction = _StubLifecycleCoreAction();
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        coreAction.onRestart = () => session = _session(revision);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));

        final action = scoped.read(coreActionProvider.notifier);
        final restart = action.restartCore();
        await pumpEventQueue();
        setTun(scoped, enable: true);
        final first = setupAction.updateConfig();
        await pumpEventQueue();
        scoped.read(tunAuthorizationStateProvider.notifier).value =
            const TunUnasked();
        final second = setupAction.updateConfig();
        await pumpEventQueue();
        final joined = action.restartCore();
        restartGate.complete();

        await Future.wait([first, second]);
        expect(await Future.wait([restart, joined]), [true, true]);
        expect(coreAction.lifecycleRestarts, 2);
        expect(authorization(scoped), isA<TunGrant>());
      });

      test('a desktop config with no Core committed is not sent; one that '
          'arrives during a restart waits for it', () async {
        final setupAction = _ScriptedGrantSetupAction([]);
        final coreAction = _StubLifecycleCoreAction();
        final restartGate = coreAction.restartGate = Completer<void>();
        final scoped = scopedWith(setupAction, coreAction: coreAction);
        when(() => backend.bindsSessions).thenReturn(true);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));

        await setupAction.updateConfig();
        verifyNever(
          () => api.patchConfig(any(), generation: any(named: 'generation')),
        );

        final restart = scoped.read(coreActionProvider.notifier).restartCore();
        await pumpEventQueue();
        var settled = false;
        final applied = setupAction
            .applyProfile(force: true)
            .whenComplete(() => settled = true);
        await pumpEventQueue();
        expect(settled, isFalse);
        coreAction.onRestart = () => session = _session(1);
        restartGate.complete();

        expect(await applied, isTrue);
        expect(await restart, isTrue);
        final generations = verify(
          () => api.applyConfig(
            profile: any(named: 'profile'),
            selection: any(named: 'selection'),
            options: any(named: 'options'),
            host: any(named: 'host'),
            tailscaleInbound: any(named: 'tailscaleInbound'),
            generation: captureAny(named: 'generation'),
          ),
        ).captured;
        expect(generations, isNotEmpty);
        expect(generations, everyElement(1));
      });

      test('a patch held up by authorization sends the settings current '
          'when it is granted', () async {
        final grant = Completer<AuthorizeCode>();
        final setupAction = _ScriptedGrantSetupAction([() => grant.future]);
        final scoped = scopedWith(setupAction);
        session = _session(1);
        scoped
            .read(patchClashConfigProvider.notifier)
            .update(
              (state) => state.copyWith(
                allowLan: false,
                tun: state.tun.copyWith(enable: true),
              ),
            );

        final held = setupAction.updateConfig();
        await pumpEventQueue();
        scoped
            .read(patchClashConfigProvider.notifier)
            .update(
              (state) => state.copyWith(
                allowLan: true,
                tun: state.tun.copyWith(enable: false),
              ),
            );
        final later = setupAction.updateConfig();
        await pumpEventQueue();
        grant.complete(AuthorizeCode.none);
        await Future.wait([held, later]);

        final sent = patches();
        expect(sent, hasLength(2));
        expect(sent.map((patch) => patch.allowLan), everyElement(isTrue));
        expect(sent.map((patch) => patch.tun?.enable), everyElement(isFalse));
      });

      test('a patch asked for while a full apply builds is sent after '
          'that apply', () async {
        final building = Completer<SetupState>();
        final setupAction = _ScriptedGrantSetupAction([]);
        final scoped = scopedWith(
          setupAction,
          setupState: () => building.future,
        );
        final sent = <String>[];
        when(() => _applied(api)).thenAnswer((_) async {
          sent.add('apply');
          return const ConfigApplyResult(digest: 'd');
        });
        when(
          () => api.patchConfig(any(), generation: any(named: 'generation')),
        ).thenAnswer((invocation) async {
          final patch = invocation.positionalArguments.single as ConfigPatch;
          sent.add('patch allowLan=${patch.allowLan}');
          return 1;
        });

        final apply = setupAction.applyProfile(force: true);
        await pumpEventQueue();
        scoped
            .read(patchClashConfigProvider.notifier)
            .update((state) => state.copyWith(allowLan: true));
        final patch = setupAction.updateConfig();
        await pumpEventQueue();
        building.complete(nullProfileSetupState);
        await Future.wait([apply, patch]);

        expect(sent, ['apply', 'patch allowLan=true']);
      });
    });

    group('the groups an apply returns with', () {
      final first = Profile.normal(label: 'first');
      final second = Profile.normal(label: 'second');
      late MockCoreApi api;
      late List<StreamController<ProxyUpdate>> watches;
      late ProviderContainer scoped;
      late SetupAction setup;
      late ProxiesAction proxies;

      setUp(() {
        final mocks = coreMocks();
        api = mocks.api;
        watches = [];
        when(
          () => api.previewProfile(any(), document: any(named: 'document')),
        ).thenAnswer((_) async => _previewed());
        when(() => api.providers()).thenAnswer((_) async => []);
        when(
          () => _applied(api),
        ).thenAnswer((_) async => const ConfigApplyResult(digest: 'd'));
        registerFallbackValue(const ConfigPatch());
        when(
          () => api.patchConfig(any(), generation: any(named: 'generation')),
        ).thenAnswer((_) async => 1);
        when(() => api.watchProxies()).thenAnswer((_) {
          final watch = StreamController<ProxyUpdate>.broadcast();
          addTearDown(watch.close);
          watches.add(watch);
          return watch.stream;
        });
        final worker = ProxyWorker();
        addTearDown(worker.close);
        scoped = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([first, second])),
            currentProfileIdProvider.overrideWithBuild((_, _) => first.id),
            setupStateProvider.overrideWith(
              (_, profileId) =>
                  nullProfileSetupState.copyWith(profileId: profileId),
            ),
            proxyWorkerProvider.overrideWithValue(worker),
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(SetupAction.new),
          ],
        );
        addTearDown(scoped.dispose);
        scoped.listen(currentProfileIdProvider, (_, _) {});
        setup = scoped.read(setupActionProvider.notifier);
        proxies = scoped.read(proxiesActionProvider.notifier);
      });

      List<String> shownGroups() => [
        for (final group in scoped.read(currentGroupsStateProvider).value)
          group.name,
      ];

      Future<void> until(bool Function() reached) async {
        final deadline = DateTime.now().add(const Duration(seconds: 5));
        while (!reached()) {
          if (DateTime.now().isAfter(deadline)) {
            fail('never reached');
          }
          await Future<void>.delayed(const Duration(milliseconds: 5));
        }
      }

      // Long enough for an apply that waits on nothing to have ended.
      Future<void> settle() =>
          Future<void>.delayed(const Duration(milliseconds: 100));

      Future<void> expectApplied(Future<bool> result) async =>
          expect(await result.timeout(const Duration(seconds: 5)), isTrue);

      Future<void> connect(String group) async {
        proxies.openGroupsFeed();
        watches.single.add(DecodedProxiesReset(_listing(group)));
        await proxies.groupsListed().timeout(const Duration(seconds: 5));
        expect(shownGroups(), [group]);
      }

      Future<({Future<bool> result, bool Function() ended})>
      applyUpToTheListing() async {
        var ended = false;
        final result = setup
            .applyProfile(force: true)
            .whenComplete(() => ended = true);
        await until(() => ended || watches.length == 2);
        await settle();
        expect(ended, isFalse);
        return (result: result, ended: () => ended);
      }

      test('an apply ends with the groups of the config it pushed, never '
          'passing through none', () async {
        await connect('Old');
        final seen = <List<Group>>[];
        scoped.listen(groupsProvider, (_, next) => seen.add(next));

        final apply = await applyUpToTheListing();
        expect(watches.first.hasListener, isFalse);
        watches.last.add(DecodedProxiesReset(_listing('New')));

        await expectApplied(apply.result);
        expect(shownGroups(), ['New']);
        expect(seen, everyElement(isNotEmpty));
      });

      test('an apply that pushes nothing still ends only once the Core has '
          'listed its groups', () async {
        await expectApplied(setup.applyProfile(force: true));
        proxies.openGroupsFeed();
        var ended = false;
        final result = setup.applyProfile().whenComplete(() => ended = true);
        await settle();
        expect(ended, isFalse);
        verify(
          () => api.patchConfig(any(), generation: any(named: 'generation')),
        ).called(1);

        watches.single.add(DecodedProxiesReset(_listing('Running')));

        await expectApplied(result);
        expect(shownGroups(), ['Running']);
        verify(() => _applied(api)).called(1);
      });

      test('a watch that fails does not hold the apply', () async {
        await connect('Old');
        final apply = await applyUpToTheListing();

        watches.last.addError(StateError('refused'));

        await expectApplied(apply.result);
        expect(shownGroups(), ['Old']);
      });

      test(
        'losing the Core releases an apply waiting for the listing',
        () async {
          await connect('Old');
          final apply = await applyUpToTheListing();

          proxies.closeGroupsFeed();

          await expectApplied(apply.result);
        },
      );

      test('a watch reopened while an apply waits hands it the new '
          'listing', () async {
        await connect('Old');
        final apply = await applyUpToTheListing();

        scoped.read(proxyWorkerProvider).onFailed!(StateError('worker died'));
        await settle();
        expect(watches, hasLength(3));
        expect(apply.ended(), isFalse);
        watches.last.add(DecodedProxiesReset(_listing('New')));

        await expectApplied(apply.result);
        expect(shownGroups(), ['New']);
      });

      test('a profile picked while the app is still starting is applied after '
          'the start\'s own apply', () async {
        final held = Completer<ConfigApplyResult>();
        var pushes = 0;
        when(() => _applied(api)).thenAnswer(
          (_) => ++pushes == 1
              ? held.future
              : Future.value(const ConfigApplyResult(digest: 'd')),
        );
        final starting = setup.initStatus();
        await until(() => pushes == 1);

        scoped.read(currentProfileIdProvider.notifier).value = second.id;
        final switching = setup.fullSetup();
        held.complete(const ConfigApplyResult(digest: 'd'));

        await starting.timeout(const Duration(seconds: 5));
        await expectApplied(switching);
        await until(() => pushes == 2);
        expect(scoped.read(coreStateSyncProvider).profileId, second.id);
      });
    });
  });
}

class _ObservedReapply extends SetupAction {
  late final Future<bool> reapplied;

  @override
  Future<bool> applyProfile({bool silence = false, bool force = false}) =>
      reapplied = super.applyProfile(silence: silence, force: force);
}
