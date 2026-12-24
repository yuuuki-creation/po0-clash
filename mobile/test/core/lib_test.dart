import 'dart:async';

import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/common/app_ports.dart';
import 'package:fl_clash/core/api/channels/ffi_channel.dart';
import 'package:fl_clash/core/api/errors.dart';
import 'package:fl_clash/core/api/frame_channel.dart';
import 'package:fl_clash/core/desktop/model.dart';
import 'package:fl_clash/core/error_message.dart';
import 'package:fl_clash/core/lib.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';

import '../helpers/core_mocks.dart';
import '../helpers/test_profiles.dart';
import 'api/fake_concord_library.dart';

class _FakeService implements Service {
  @override
  final SessionFrameChannel frames;

  _FakeService({SessionFrameChannel? frames})
    : frames = frames ?? FfiFrameChannel(library: FakeConcordLibrary.new);

  final calls = <String>[];

  /// Whether the frames were connected when each call was made.
  final framesLive = <String, bool>{};

  void _record(String call) {
    calls.add(call);
    framesLive[call] = frames.generation != null;
  }

  String initError = '';
  String syncError = '';
  Exception? syncException;
  Completer<void>? initGate;

  @override
  Future<String> init() async {
    _record('init');
    await initGate?.future;
    return initError;
  }

  @override
  Future<String> syncState(SharedState state) async {
    _record('syncState');
    if (syncException case final exception?) {
      throw exception;
    }
    return syncError;
  }

  @override
  Future<void> start(int revision) async => _record('start');

  @override
  ServiceClaim stop() {
    _record('stop');
    return (0, Future.value(true));
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late ProviderContainer container;
  late _FakeService service;
  late MockCoreApi api;
  late CoreLib lib;

  setUpAll(() async {
    loadAppLocalizations(const Locale('en'));
  });

  setUp(() {
    container = ProviderContainer(
      overrides: [profilesProvider.overrideWith(TestProfiles.new)],
    );
    globalState.container = container;
    service = _FakeService();
    api = MockCoreApi();
    lib = CoreLib.scoped(service, api: api);
  });

  tearDown(() async {
    container.dispose();
    await service.frames.close();
  });

  test('exposes the API it was given', () {
    expect(lib.api, same(api));
  });

  group('crashes', () {
    test('reports a session that ends while connected', () async {
      await lib.start();
      final reasons = <String>[];
      final subscription = lib.crashes.listen(reasons.add);

      service.frames.disconnect(StateError('gone'));
      await Future<void>.delayed(Duration.zero);

      expect(reasons, [
        'The app lost its connection to the core: Bad state: gone',
      ]);
      await subscription.cancel();
    });

    test('classifies a refused FFI send and keeps the native cause', () async {
      final frames = FfiFrameChannel(
        library: () => const FakeConcordLibrary(refuseSend: true),
      );
      addTearDown(frames.close);
      final backend = CoreLib.scoped(_FakeService(frames: frames));
      addTearDown(backend.close);
      await backend.start();
      final reason = backend.crashes.first;
      final ended = frames.events
          .where((event) => event is ChannelDisconnected)
          .cast<ChannelDisconnected>()
          .first;

      Object? failure;
      try {
        await backend.api.engineStatus();
      } on CoreMethodException catch (error) {
        failure = error;
      }
      expect(failure, isA<CoreMethodException>());
      expect((await ended).error, same(failure));
      expect(failure.toString(), contains('The Core ended the session'));
      expect(
        coreStopReason(failure!, currentAppLocalizations),
        '${currentAppLocalizations.coreUnavailableTip} [transport_disconnected]',
      );
      expect(
        await reason,
        'The app lost its connection to the core: Bad state: The Core ended the session [transport_disconnected]',
      );
    });

    test('logs the startup stages and preserves a session timeout', () async {
      final logs = <String>[];
      final previous = logPort;
      addTearDown(() => logPort = previous);
      logPort = (log) => logs.add(log.payload);
      await lib.start();
      final reason = lib.crashes.first;
      final error = TimeoutException('Core method core.hello timed out');
      service.frames.disconnect(error);

      expect(await reason, endsWith('[timeout]'));
      for (final stage in [
        'service.init',
        'frames.connect',
        'vpnOptions',
        'syncState',
      ]) {
        expect(logs, contains(matches('${RegExp.escape(stage)} [0-9]+ us')));
      }
      expect(logs.last, contains(error.toString()));
    });

    test('stays quiet when the lib itself replaces the session', () async {
      await lib.start();
      final reasons = <String>[];
      final subscription = lib.crashes.listen(reasons.add);

      await lib.restart();
      await Future<void>.delayed(Duration.zero);

      expect(reasons, isEmpty);
      await subscription.cancel();
    });
  });

  group('start', () {
    test('initializes, connects the frames and syncs shared state', () async {
      final result = await lib.start();

      expect(result.outcome, CoreLifecycleOutcome.applied);
      expect(result.revision, 1);
      expect(service.calls, ['init', 'syncState']);
      expect(service.framesLive, {'init': false, 'syncState': true});
      expect(service.frames.generation, isNotNull);
    });

    test('coalesces a second start while already connected', () async {
      await lib.start();
      service.calls.clear();

      final result = await lib.start();

      expect(result.outcome, CoreLifecycleOutcome.coalesced);
      expect(result.revision, 2);
      expect(service.calls, isEmpty);
    });

    test('an initialization error leaves the lib unconnected', () async {
      service.initError = 'init boom';

      await expectLater(
        lib.start(),
        throwsA(
          isA<StateError>().having((e) => e.message, 'message', 'init boom'),
        ),
      );
      expect(service.calls, ['init']);
      expect(service.frames.generation, isNull);

      service.initError = '';
      final retry = await lib.start();
      expect(retry.outcome, CoreLifecycleOutcome.applied);
    });

    test('a sync error disconnects and reopens the gate', () async {
      service.syncError = 'sync boom';

      await expectLater(
        lib.start(),
        throwsA(
          isA<StateError>().having((e) => e.message, 'message', 'sync boom'),
        ),
      );
      expect(service.calls, ['init', 'syncState']);
      expect(service.frames.generation, isNull);

      service.syncError = '';
      service.calls.clear();
      final retry = await lib.start();

      expect(retry.outcome, CoreLifecycleOutcome.applied);
      expect(service.calls, ['init', 'syncState']);
    });

    test('a sync the channel fails disconnects as a sync error does', () async {
      service.syncException = PlatformException(code: 'sync');

      await expectLater(lib.start(), throwsA(isA<PlatformException>()));
      expect(service.calls, ['init', 'syncState']);
      expect(service.frames.generation, isNull);

      service.syncException = null;
      service.calls.clear();
      final retry = await lib.start();

      expect(retry.outcome, CoreLifecycleOutcome.applied);
      expect(service.calls, ['init', 'syncState']);
    });

    test('the VPN options are read once the Core can answer what they ask '
        'of it', () async {
      container.dispose();
      container = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          vpnOptionsProvider.overrideWith((ref) async {
            if (service.frames.generation == null) {
              throw StateError(
                'the options were read before the Core connected',
              );
            }
            return const VpnOptions(
              enable: true,
              port: 7890,
              ipv6: false,
              dnsHijacking: false,
              accessControlProps: AccessControlProps(),
              allowBypass: false,
              systemProxy: false,
              bypassDomain: [],
            );
          }),
        ],
      );
      globalState.container = container;

      final started = await lib.start();

      expect(started.outcome, CoreLifecycleOutcome.applied);
      expect(service.calls, ['init', 'syncState']);
    });

    test('a Core that refuses the session leaves none open', () async {
      final refusing = _FakeService(
        frames: FfiFrameChannel(
          library: () => const FakeConcordLibrary(session: 0),
        ),
      );
      lib = CoreLib.scoped(refusing, api: api);

      await expectLater(lib.start(), throwsStateError);
      expect(refusing.calls, ['init']);
      expect(refusing.frames.generation, isNull);
      await refusing.frames.close();
    });
  });

  group('a start still opening', () {
    setUp(() => service.initGate = Completer<void>());

    test('gives way to a close and leaves no session open', () async {
      final start = lib.start();
      await Future<void>.delayed(Duration.zero);
      final close = lib.close();
      service.initGate!.complete();

      expect((await start).outcome, CoreLifecycleOutcome.superseded);
      expect((await close).outcome, CoreLifecycleOutcome.coalesced);
      expect(service.calls, ['init']);
      expect(service.frames.generation, isNull);
    });

    test('takes a second start as the same one', () async {
      final first = lib.start();
      await Future<void>.delayed(Duration.zero);
      final second = lib.start();
      service.initGate!.complete();

      expect((await first).outcome, CoreLifecycleOutcome.applied);
      expect((await second).outcome, CoreLifecycleOutcome.coalesced);
      expect(service.calls, ['init', 'syncState']);
    });
  });

  test('restart stops before starting again on a new session', () async {
    await lib.start();
    final first = service.frames.generation;
    service.calls.clear();

    final result = await lib.restart();

    expect(result.outcome, CoreLifecycleOutcome.applied);
    expect(service.calls, ['init', 'syncState']);
    expect(service.frames.generation, isNot(first));
  });

  test('a close during a restart leaves no new session', () async {
    await lib.start();
    service.calls.clear();

    final restart = lib.restart();
    final closing = lib.close();

    expect((await restart).outcome, CoreLifecycleOutcome.superseded);
    await closing;
    expect(service.calls, isEmpty);
    expect(service.frames.generation, isNull);
    await expectLater(lib.restart(), throwsA(isA<StateError>()));
  });

  group('close', () {
    test('is terminal and rejects later lifecycle intents', () async {
      await lib.start();

      final result = await lib.close();
      expect(result.outcome, CoreLifecycleOutcome.applied);

      await expectLater(lib.start(), throwsA(isA<StateError>()));
      await expectLater(lib.restart(), throwsA(isA<StateError>()));
    });

    test('with nothing connected asks the service for nothing', () async {
      final result = await lib.close();

      expect(result.outcome, CoreLifecycleOutcome.coalesced);
      expect(service.calls, isEmpty);
    });

    test('disconnects the frames', () async {
      await lib.start();

      await lib.close();

      expect(service.frames.generation, isNull);
    });

    test('is one operation no matter how often it is called', () async {
      await lib.start();

      final first = lib.close();
      final second = lib.close();

      expect(identical(first, second), isTrue);
      expect((await first).outcome, CoreLifecycleOutcome.applied);
    });
  });

  group('listeners', () {
    test('CoreLib exposes the service stub', () async {
      await lib.start();
      service.calls.clear();

      await lib.androidService.start(1);
      expect(await lib.androidService.stop().$2, isTrue);
      expect(service.calls, ['start', 'stop']);
    });

    test('neither asks the Core', () async {
      await lib.start();

      await lib.androidService.start(1);
      await lib.androidService.stop().$2;

      verifyZeroInteractions(api);
    });
  });
}
