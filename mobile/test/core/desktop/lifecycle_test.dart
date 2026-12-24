import 'dart:async';
import 'dart:typed_data';

import 'package:dio/dio.dart';
import 'package:fl_clash/core/api/channels/socket_channel.dart';
import 'package:fl_clash/core/api/core_client.dart';
import 'package:fl_clash/core/desktop/helper_client.dart';
import 'package:fl_clash/core/desktop/launcher.dart';
import 'package:fl_clash/core/desktop/lifecycle.dart';
import 'package:fl_clash/core/desktop/model.dart';
import 'package:fl_clash/core/desktop/transport.dart';
import 'package:flutter_test/flutter_test.dart';

import 'fakes.dart';

const _sessionId = '0123456789abcdef0123456789abcdef';

void main() {
  test(
    'a start commits only after ready, launch, connection, and PID match',
    () async {
      final transport = FakeDesktopCoreTransport();
      final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: MutableLauncherResolver(launcher),
      );

      final start = lifecycle.start();
      transport.ready();
      await launcher.started;
      expect(lifecycle.session, isNull);
      transport.connect(pid: 42, generation: 1);

      final result = await start;
      expect(result.session?.owner, CoreProcessOwner.direct);
      expect(result.session?.connectionGeneration, 1);
      expect(lifecycle.session, same(result.session));
      expect(transport.expectedSessions, [_sessionId]);
      await _closeRunning(lifecycle, transport, launcher.lease, 1);
    },
  );

  test(
    'restart stops the App-owned lease before resolving Helper ownership',
    () async {
      final transport = FakeDesktopCoreTransport();
      final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
      final resolver = MutableLauncherResolver(direct);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: resolver,
      );
      await _startConnected(lifecycle, transport, direct, pid: 42);
      resolver.launcher = helper;

      final restart = lifecycle.restart();
      await direct.lease.stopStarted;
      expect(helper.startCount, 0);
      transport.disconnect(1);
      await helper.started;
      transport.connect(pid: 84, generation: 2);

      final result = await restart;
      expect(direct.lease.stopCount, 1);
      expect(result.session?.owner, CoreProcessOwner.helper);
      expect(helper.lease.stopCount, 0);
      await _closeRunning(lifecycle, transport, helper.lease, 2);
    },
  );

  test('concurrent restarts coalesce behind one replacement', () async {
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
    final resolver = MutableLauncherResolver(direct);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );
    await _startConnected(lifecycle, transport, direct, pid: 42);
    direct.lease.stopGate = Completer<void>();
    resolver.launcher = helper;

    final first = lifecycle.restart();
    await direct.lease.stopStarted;
    final second = lifecycle.restart();
    await pumpEventQueue();
    expect(direct.lease.stopCount, 1);

    transport.disconnect(1);
    direct.lease.stopGate!.complete();
    await helper.started;
    transport.connect(pid: 84, generation: 2);

    final results = await Future.wait([first, second]);
    expect(helper.startCount, 1);
    expect(results[0].session, same(results[1].session));
    expect(results[0].outcome, CoreLifecycleOutcome.coalesced);
    expect(results[1].outcome, CoreLifecycleOutcome.applied);
    await _closeRunning(lifecycle, transport, helper.lease, 2);
  });

  test('a restart issued while a start is launching waits for a Core '
      'launched after it', () async {
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
    final resolver = MutableLauncherResolver(direct);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );

    final start = lifecycle.start();
    transport.ready();
    await direct.started;
    direct.lease.stopGate = Completer<void>();
    resolver.launcher = helper;
    final restart = lifecycle.restart();
    transport.connect(pid: 42, generation: 1);
    await pumpEventQueue();

    expect(direct.lease.stopCount, 1);
    transport.disconnect(1);
    direct.lease.stopGate!.complete();
    await helper.started;
    transport.connect(pid: 84, generation: 2);

    await start;
    expect((await restart).session?.owner, CoreProcessOwner.helper);
    await _closeRunning(lifecycle, transport, helper.lease, 2);
  });

  test('a restarted start whose Core will not exit fails each command at its '
      'own revision', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    launcher.lease.stopResult = const CoreProcessStopResult(
      exitConfirmed: false,
    );
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );

    final start = lifecycle.start();
    transport.ready();
    await launcher.started;
    final restart = lifecycle.restart();
    final startFailed = expectLater(start, throwsA(_failedAt(1)));
    final restartFailed = expectLater(restart, throwsA(_failedAt(2)));
    transport.connect(pid: 42, generation: 1);

    await startFailed;
    await restartFailed;
    expect(launcher.lease.stopCount, 2);
    await lifecycle.close();
  });

  test('a listener that cannot be rebuilt after a stop fails while '
      'stopping', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );
    await _startConnected(lifecycle, transport, launcher, pid: 42);
    transport.resetError = StateError('reset failed');

    await expectLater(
      lifecycle.restart(),
      throwsA(_unclassified(DesktopCorePhase.stopping)),
    );
    expect(launcher.startCount, 1);
    await lifecycle.close();
  });

  test('a listener that cannot be rebuilt after a failed start fails while '
      'starting', () async {
    final transport = FakeDesktopCoreTransport()
      ..resetError = StateError('reset failed');
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );

    final start = lifecycle.start();
    final failed = expectLater(
      start,
      throwsA(_unclassified(DesktopCorePhase.starting)),
    );
    transport.ready();
    await launcher.started;
    transport.connect(pid: 7, generation: 1);

    await failed;
    expect(launcher.lease.stopCount, 1);
    await lifecycle.close();
  });

  test(
    'a session ID that cannot be made fails before anything starts',
    () async {
      final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final lifecycle = _createLifecycle(
        transport: FakeDesktopCoreTransport(),
        resolver: MutableLauncherResolver(launcher),
        sessionIdFactory: () => throw UnsupportedError('no secure random'),
      );

      await expectLater(
        lifecycle.start(),
        throwsA(_unclassified(DesktopCorePhase.idle)),
      );
      expect(launcher.startCount, 0);
      await lifecycle.close();
    },
  );

  test(
    'a listener that cannot close after a stop fails while stopping',
    () async {
      final transport = FakeDesktopCoreTransport()
        ..closeError = StateError('close failed');
      final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: MutableLauncherResolver(launcher),
      );
      await _startConnected(lifecycle, transport, launcher, pid: 42);

      final failed = expectLater(
        lifecycle.close(),
        throwsA(_unclassified(DesktopCorePhase.stopping)),
      );
      await launcher.lease.stopStarted;
      transport.disconnect(1);
      await failed;
    },
  );

  test('a start after a bind that never returned binds again', () async {
    final transport = FakeDesktopCoreTransport()..hangOpen = true;
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );
    await expectLater(lifecycle.start(), throwsA(isA<DesktopCoreFailure>()));

    transport.hangOpen = false;
    final start = lifecycle.start();
    await pumpEventQueue();
    transport.ready();
    await pumpEventQueue();
    expect(launcher.startCount, 1);
    transport.connect(pid: 42, generation: 1);

    expect((await start).session?.owner, CoreProcessOwner.direct);
    await _closeRunning(lifecycle, transport, launcher.lease, 1);
  });

  test('close supersedes an in-flight start and cleans its lease', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );

    final start = lifecycle.start();
    transport.ready();
    await launcher.started;
    final close = lifecycle.close();
    transport.connect(pid: 42, generation: 1);

    final startResult = await start;
    await close;
    expect(startResult.outcome, CoreLifecycleOutcome.superseded);
    expect(launcher.lease.stopCount, 1);
    expect(transport.closeCount, 1);
  });

  test('a close right after a start launches no Core', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );

    final start = lifecycle.start();
    final close = lifecycle.close();

    final results = await Future.wait([start, close]);
    expect(results[0].outcome, CoreLifecycleOutcome.superseded);
    expect(results[1].outcome, CoreLifecycleOutcome.applied);
    expect(lifecycle.session, isNull);
    expect(launcher.startCount, 0);
  });

  test('start queued behind a failing restart keeps one Core', () async {
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
    final resolver = MutableLauncherResolver(direct);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );
    await _startConnected(lifecycle, transport, direct, pid: 42);
    direct.lease.stopResult = const CoreProcessStopResult(exitConfirmed: false);
    direct.lease.stopGate = Completer<void>();
    resolver.launcher = helper;

    final restart = lifecycle.restart();
    await direct.lease.stopStarted;
    final start = lifecycle.start();
    direct.lease.stopGate!.complete();

    await expectLater(restart, throwsA(_hasCode('process_exit_unconfirmed')));
    await expectLater(start, throwsA(_hasCode('process_exit_unconfirmed')));
    expect(helper.startCount, 0);
    expect(direct.lease.stopCount, 2);
    expect(lifecycle.session, isNull);
    await lifecycle.close();
  });

  test('close forces the stop an unconfirmed exit left undone', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );
    await _startConnected(lifecycle, transport, launcher, pid: 42);
    launcher.lease
      ..stopResult = const CoreProcessStopResult(exitConfirmed: false)
      ..forceStopResult = const CoreProcessStopResult(exitConfirmed: true);

    await lifecycle.close();

    expect(launcher.lease.stops, [
      (timeout: const DesktopCoreTimeouts().closing, force: false),
      (timeout: const DesktopCoreTimeouts().kill, force: true),
    ]);
  });

  test('close forces the stop that failed', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.helper, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );
    await _startConnected(lifecycle, transport, launcher, pid: 42);
    launcher.lease.stopError = StateError('helper unreachable');

    await lifecycle.close();

    expect(launcher.lease.stops.map((stop) => stop.force), [false, true]);
  });

  test(
    'close ends even when the forced stop cannot confirm the exit',
    () async {
      final transport = FakeDesktopCoreTransport();
      final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: MutableLauncherResolver(launcher),
      );
      await _startConnected(lifecycle, transport, launcher, pid: 42);
      launcher.lease
        ..stopResult = const CoreProcessStopResult(exitConfirmed: false)
        ..forceStopError = StateError('still alive');

      final result = await lifecycle.close();

      expect(result.outcome, CoreLifecycleOutcome.applied);
      expect(launcher.lease.stopCount, 2);
      expect(lifecycle.session, isNull);
    },
  );

  test('a stop that is not the exit is never forced', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );
    await _startConnected(lifecycle, transport, launcher, pid: 42);
    launcher.lease.stopResult = const CoreProcessStopResult(
      exitConfirmed: false,
    );

    await expectLater(
      lifecycle.restart(),
      throwsA(_hasCode('process_exit_unconfirmed')),
    );

    expect(launcher.lease.stops.map((stop) => stop.force), [false]);
    await lifecycle.close();
  });

  test('start after a failed restart keeps one Core', () async {
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
    final resolver = MutableLauncherResolver(direct);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );
    await _startConnected(lifecycle, transport, direct, pid: 42);
    direct.lease.stopResult = const CoreProcessStopResult(exitConfirmed: false);
    resolver.launcher = helper;

    await expectLater(
      lifecycle.restart(),
      throwsA(_hasCode('process_exit_unconfirmed')),
    );
    await expectLater(
      lifecycle.start(),
      throwsA(_hasCode('process_exit_unconfirmed')),
    );

    expect(helper.startCount, 0);
    expect(direct.lease.stopCount, 2);
    await lifecycle.close();
  });

  test(
    'disconnect between stop attempts keeps the listener for the next start',
    () async {
      final transport = FakeDesktopCoreTransport();
      final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
      final resolver = MutableLauncherResolver(direct);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: resolver,
        disconnection: const Duration(milliseconds: 10),
      );
      await _startConnected(lifecycle, transport, direct, pid: 42);
      direct.lease.stopResult = const CoreProcessStopResult(
        exitConfirmed: false,
      );

      await expectLater(
        lifecycle.restart(),
        throwsA(_hasCode('process_exit_unconfirmed')),
      );
      transport.disconnect(1);
      await pumpEventQueue();
      direct.lease.stopResult = const CoreProcessStopResult(
        exitConfirmed: true,
      );
      direct.lease.stopGate = Completer<void>();
      resolver.launcher = helper;

      final start = lifecycle.start();
      await pumpEventQueue();
      expect(direct.lease.stopCount, 2);
      expect(helper.startCount, 0);
      direct.lease.stopGate!.complete();
      await helper.started;
      transport.connect(pid: 84, generation: 2);
      await start;
      await _closeRunning(lifecycle, transport, helper.lease, 2);

      expect(transport.resetCount, 0);
    },
  );

  test(
    'a close at any point of a connecting start releases its Core once',
    () async {
      for (var microtasks = 0; microtasks <= 12; microtasks++) {
        final reason = 'microtasks: $microtasks';
        final transport = FakeDesktopCoreTransport();
        final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42)
          ..startGate = Completer<void>();
        final lifecycle = _createLifecycle(
          transport: transport,
          resolver: MutableLauncherResolver(launcher),
        );
        unawaited(
          launcher.lease.stopStarted.then((_) => transport.disconnect(1)),
        );

        final start = lifecycle.start();
        transport.ready();
        await launcher.started;
        transport.connect(pid: 42, generation: 1);
        await pumpEventQueue();

        Future<CoreLifecycleResult>? close;
        launcher.startGate!.complete();
        _afterMicrotasks(microtasks, () => close = lifecycle.close());
        await pumpEventQueue();

        final closeResult = await close!;
        await start;
        expect(
          closeResult.outcome,
          CoreLifecycleOutcome.applied,
          reason: reason,
        );
        expect(launcher.lease.stopCount, 1, reason: reason);
        expect(lifecycle.session, isNull, reason: reason);
      }
    },
  );

  test(
    'terminal close failure settles once instead of retrying forever',
    () async {
      final transport = FakeDesktopCoreTransport()
        ..closeError = StateError('close failed');
      final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: MutableLauncherResolver(launcher),
      );

      final close = lifecycle.close();
      await expectLater(close, throwsA(_unclassified(DesktopCorePhase.idle)));

      expect(lifecycle.session, isNull);
      expect(identical(lifecycle.close(), close), isTrue);
      expect(transport.closeCount, 1);
    },
  );

  test('expected disconnect does not emit crash', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final replacement = FakeLauncher(owner: CoreProcessOwner.direct, pid: 84);
    final resolver = MutableLauncherResolver(launcher);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );
    await _startConnected(lifecycle, transport, launcher, pid: 42);
    final crashes = <DesktopCoreFailure>[];
    final subscription = lifecycle.crashEvents.listen(crashes.add);
    resolver.launcher = replacement;

    final restart = lifecycle.restart();
    await launcher.lease.stopStarted;
    transport.disconnect(1);
    await replacement.started;
    transport.connect(pid: 84, generation: 2);
    await restart;

    expect(crashes, isEmpty);
    await subscription.cancel();
    await _closeRunning(lifecycle, transport, replacement.lease, 2);
  });

  test(
    'unexpected disconnect cleans one session and emits one crash',
    () async {
      final transport = FakeDesktopCoreTransport();
      final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: MutableLauncherResolver(launcher),
      );
      await _startConnected(lifecycle, transport, launcher, pid: 42);
      final crash = lifecycle.crashEvents.first;

      transport.disconnect(1);

      expect((await crash).code, 'unexpected_disconnect');
      await launcher.lease.stopStarted;
      await pumpEventQueue();
      expect(launcher.lease.stopCount, 1);
      expect(lifecycle.session, isNull);
      await lifecycle.close();
    },
  );

  test('a connection lost after the start took its generation fails the '
      'start', () async {
    final transport = FakeDesktopCoreTransport()
      ..connectionAnswerGate = Completer<void>();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );

    final start = lifecycle.start();
    transport.ready();
    await launcher.started;
    transport.connect(pid: 42, generation: 1);
    await pumpEventQueue();
    transport.disconnect(1);
    await pumpEventQueue();
    transport.connectionAnswerGate!.complete();

    await expectLater(
      start,
      throwsA(
        isA<DesktopCoreFailure>()
            .having((failure) => failure.code, 'code', 'unexpected_disconnect')
            .having(
              (failure) => failure.phase,
              'phase',
              DesktopCorePhase.starting,
            ),
      ),
    );
    expect(lifecycle.session, isNull);
    expect(launcher.lease.stopCount, 1);
    await lifecycle.close();
  });

  test('a close between the hello and the commit releases the Core', () async {
    final greeted = Completer<void>();
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
      greet: () => greeted.future,
    );

    final start = lifecycle.start();
    transport.ready();
    await launcher.started;
    transport.connect(pid: 42, generation: 1);
    await pumpEventQueue();
    greeted.complete();
    final close = lifecycle.close();

    expect((await start).outcome, CoreLifecycleOutcome.superseded);
    expect((await close).outcome, CoreLifecycleOutcome.applied);
    expect(launcher.lease.stopCount, 1);
  });

  test('a Core that authenticates and never answers hello fails the '
      'start', () async {
    final transport = FakeDesktopCoreTransport();
    final client = CoreClient(
      SocketFrameChannel(transport),
      connectTimeout: const Duration(milliseconds: 50),
    );
    addTearDown(client.close);
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
      greet: client.ready,
    );

    final start = lifecycle.start();
    transport.ready();
    await launcher.started;
    transport.connect(pid: 42, generation: 1);

    await expectLater(
      start,
      throwsA(
        isA<DesktopCoreFailure>()
            .having((failure) => failure.code, 'code', 'start_failed')
            .having(
              (failure) => failure.cause,
              'cause',
              isA<TimeoutException>(),
            ),
      ),
    );
    expect(transport.sentMessages.first, contains('core.hello'));
    expect(lifecycle.session, isNull);
    expect(launcher.lease.stopCount, 1);
    await lifecycle.close();
  });

  test(
    'a close while restart releases its lease prevents a replacement',
    () async {
      final transport = FakeDesktopCoreTransport();
      final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: MutableLauncherResolver(launcher),
      );
      await _startConnected(lifecycle, transport, launcher, pid: 42);
      final gate = launcher.lease.stopGate = Completer<void>();

      final restart = lifecycle.restart();
      await launcher.lease.stopStarted;
      final close = lifecycle.close();
      transport.disconnect(1);
      gate.complete();

      expect((await restart).outcome, CoreLifecycleOutcome.superseded);
      await close;
      expect(launcher.startCount, 1);
      expect(lifecycle.session, isNull);
    },
  );

  test('each launch asks what it needs the Helper for, waits for it only '
      'when there is something, and keeps the answer', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final resolver = MutableLauncherResolver(launcher);
    final demand = Object();
    Object? asked;
    var asks = 0;
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
      helperDemand: () {
        asks++;
        return asked;
      },
    );
    await _startConnected(lifecycle, transport, launcher, pid: 42);
    expect(lifecycle.session?.helperDemand, isNull);

    asked = demand;
    final restart = lifecycle.restart();
    await launcher.lease.stopStarted;
    transport.disconnect(1);
    await pumpEventQueue();
    transport.connect(pid: 42, generation: 2);
    await restart;

    expect(asks, 2);
    expect(resolver.helperDemands, [null, same(demand)]);
    expect(lifecycle.session?.helperDemand, same(demand));
    await lifecycle.close();
  });

  test('stale disconnect generation cannot stop the current session', () async {
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
    final resolver = MutableLauncherResolver(direct);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );
    await _startConnected(lifecycle, transport, direct, pid: 42);
    resolver.launcher = helper;
    final restart = lifecycle.restart();
    await direct.lease.stopStarted;
    transport.disconnect(1);
    await helper.started;
    transport.connect(pid: 84, generation: 2);
    await restart;

    transport.disconnect(1);
    await pumpEventQueue();

    expect(lifecycle.session?.owner, CoreProcessOwner.helper);
    expect(helper.lease.stopCount, 0);
    await _closeRunning(lifecycle, transport, helper.lease, 2);
  });

  test('start after an unconfirmed exit retries the stop first', () async {
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
    final resolver = MutableLauncherResolver(direct);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );
    await _startConnected(lifecycle, transport, direct, pid: 42);
    direct.lease.stopResult = const CoreProcessStopResult(exitConfirmed: false);
    final crash = lifecycle.crashEvents.first;

    transport.disconnect(1);
    await crash;
    await pumpEventQueue();
    resolver.launcher = helper;

    await expectLater(
      lifecycle.restart(),
      throwsA(_hasCode('process_exit_unconfirmed')),
    );
    expect(direct.lease.stopCount, 2);
    expect(helper.startCount, 0);

    direct.lease.stopResult = const CoreProcessStopResult(exitConfirmed: true);
    final start = lifecycle.start();
    await helper.started;
    transport.connect(pid: 84, generation: 2);
    final result = await start;

    expect(result.outcome, CoreLifecycleOutcome.applied);
    expect(direct.lease.stopCount, 3);
    expect(helper.startCount, 1);
    expect(lifecycle.session, same(result.session));
    await _closeRunning(lifecycle, transport, helper.lease, 2);
  });

  test('unconfirmed process exit blocks replacement start', () async {
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    direct.lease.stopResult = const CoreProcessStopResult(exitConfirmed: false);
    final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
    final resolver = MutableLauncherResolver(direct);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );
    await _startConnected(lifecycle, transport, direct, pid: 42);
    resolver.launcher = helper;

    await expectLater(
      lifecycle.restart(),
      throwsA(
        isA<DesktopCoreFailure>().having(
          (error) => error.code,
          'code',
          'process_exit_unconfirmed',
        ),
      ),
    );

    expect(helper.startCount, 0);
    expect(lifecycle.session, isNull);
    await lifecycle.close();
  });

  test(
    'connection timeout cleans the lease returned by the launcher',
    () async {
      final transport = FakeDesktopCoreTransport();
      final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: MutableLauncherResolver(launcher),
        connection: const Duration(milliseconds: 10),
      );

      final start = lifecycle.start();
      transport.ready();
      await launcher.started;

      await expectLater(start, throwsA(_hasCode('start_failed')));
      expect(launcher.lease.stopCount, 1);
      await lifecycle.close();
    },
  );

  test(
    'confirmed exit without disconnect resets the transport before restart',
    () async {
      final transport = FakeDesktopCoreTransport();
      final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
      final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
      final resolver = MutableLauncherResolver(direct);
      final lifecycle = _createLifecycle(
        transport: transport,
        resolver: resolver,
        disconnection: const Duration(minutes: 1),
      );
      await _startConnected(lifecycle, transport, direct, pid: 42);
      resolver.launcher = helper;

      final restart = lifecycle.restart();
      await direct.lease.stopStarted;
      await pumpEventQueue();
      expect(transport.resetCount, 1);
      expect(helper.startCount, 0);
      transport.ready();
      await helper.started;
      transport.connect(pid: 84, generation: 2);

      final result = await restart;
      expect(result.session?.owner, CoreProcessOwner.helper);
      await _closeRunning(lifecycle, transport, helper.lease, 2);
      expect(transport.resetCount, 1);
    },
  );

  test('a start drops a peer nobody owns before it launches', () async {
    final transport = FakeDesktopCoreTransport.connected(pid: 7);
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );

    final start = lifecycle.start();
    await pumpEventQueue();
    expect(transport.resetCount, 1);
    expect(launcher.startCount, 0);
    transport.ready();
    await launcher.started;
    transport.connect(pid: 42, generation: 2);

    expect((await start).session?.connectionGeneration, 2);
    await _closeRunning(lifecycle, transport, launcher.lease, 2);
  });

  test('a peer that connects while the launcher is resolved is dropped '
      'before the launch', () async {
    final transport = FakeDesktopCoreTransport(
      state: DesktopTransportState.ready,
    );
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final resolver = MutableLauncherResolver(launcher)
      ..resolveGate = Completer<void>();
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );

    final start = lifecycle.start();
    await pumpEventQueue();
    transport.connect(pid: 7, generation: 1);
    resolver.resolveGate!.complete();
    await pumpEventQueue();
    expect(transport.resetCount, 1);
    expect(launcher.startCount, 0);
    transport.ready();
    await launcher.started;
    transport.connect(pid: 42, generation: 2);

    expect((await start).session?.connectionGeneration, 2);
    await _closeRunning(lifecycle, transport, launcher.lease, 2);
  });

  test('a Core that connects and dies during launch is not accepted', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42)
      ..startGate = Completer<void>();
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
      connection: const Duration(milliseconds: 10),
    );

    final start = lifecycle.start();
    transport.ready();
    await launcher.started;
    transport.connect(pid: 42, generation: 1);
    transport.disconnect(1);
    await pumpEventQueue();
    launcher.startGate!.complete();

    await expectLater(start, throwsA(_hasCode('start_failed')));
    expect(lifecycle.session, isNull);
    expect(launcher.lease.stopCount, 1);
    await lifecycle.close();
  });

  test('a launch slower than the connection timeout still connects', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.helper, pid: 42)
      ..startGate = Completer<void>();
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
      connection: const Duration(milliseconds: 10),
    );

    final start = lifecycle.start();
    transport.ready();
    await launcher.started;
    await Future<void>.delayed(const Duration(milliseconds: 20));
    launcher.startGate!.complete();
    await pumpEventQueue(times: 1);
    transport.connect(pid: 42, generation: 1);

    expect((await start).outcome, CoreLifecycleOutcome.applied);
    await _closeRunning(lifecycle, transport, launcher.lease, 1);
  });

  test('a crash is cleaned up before a start queued behind it', () async {
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final helper = FakeLauncher(owner: CoreProcessOwner.helper, pid: 84);
    final resolver = MutableLauncherResolver(direct);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: resolver,
    );
    await _startConnected(lifecycle, transport, direct, pid: 42);
    direct.lease.stopGate = Completer<void>();
    resolver.launcher = helper;

    transport.disconnect(1);
    await direct.lease.stopStarted;
    final start = lifecycle.start();
    await pumpEventQueue();
    expect(helper.startCount, 0);

    direct.lease.stopGate!.complete();
    await helper.started;
    transport.connect(pid: 84, generation: 2);

    expect((await start).session?.owner, CoreProcessOwner.helper);
    expect(direct.lease.stopCount, 1);
    await _closeRunning(lifecycle, transport, helper.lease, 2);
  });

  test('PID mismatch cleans the launched lease', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.helper, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );

    final start = lifecycle.start();
    transport.ready();
    await launcher.started;
    transport.connect(pid: 84, generation: 1);

    await expectLater(
      start,
      throwsA(
        isA<DesktopCoreFailure>().having(
          (error) => error.code,
          'code',
          'peer_pid_mismatch',
        ),
      ),
    );
    expect(launcher.lease.stopCount, 1);
    await lifecycle.close();
  });

  test('a transport failure while running is reported as a crash', () async {
    final transport = FakeDesktopCoreTransport();
    final launcher = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final lifecycle = _createLifecycle(
      transport: transport,
      resolver: MutableLauncherResolver(launcher),
    );
    await _startConnected(lifecycle, transport, launcher, pid: 42);
    final crash = lifecycle.crashEvents.first;

    transport.fail(StateError('accept error'));

    expect((await crash).code, 'transport_failed');
    await launcher.lease.stopStarted;
    expect(lifecycle.session, isNull);
    await lifecycle.close();
  });

  test('a closed lifecycle refuses further intents', () async {
    final lifecycle = _createLifecycle(
      transport: FakeDesktopCoreTransport(),
      resolver: MutableLauncherResolver(
        FakeLauncher(owner: CoreProcessOwner.direct, pid: 42),
      ),
    );

    await lifecycle.close();

    await expectLater(lifecycle.start(), throwsA(_hasCode('lifecycle_closed')));
    await expectLater(
      lifecycle.restart(),
      throwsA(_hasCode('lifecycle_closed')),
    );
  });

  test('the start after an unconfirmed Helper start goes ahead', () async {
    var readiness = HelperReadiness.ready;
    final sessionIds = [_sessionId, 'fedcba9876543210fedcba9876543210'];
    final transport = FakeDesktopCoreTransport();
    final direct = FakeLauncher(owner: CoreProcessOwner.direct, pid: 42);
    final client = HelperClient(
      dio: Dio()
        ..httpClientAdapter = _CallbackAdapter(
          (options) => throw DioException(
            requestOptions: options,
            type: DioExceptionType.receiveTimeout,
          ),
        ),
      baseUrl: 'http://127.0.0.1:47890',
    );
    final lifecycle = DesktopCoreLifecycle(
      transport: transport,
      launcherResolver: HelperLauncherResolver(
        hasHelper: true,
        directLauncher: direct,
        helperLauncher: HelperLauncher(client),
        helperReady: () async => readiness,
        awaitHelper: () async => readiness == HelperReadiness.ready,
      ),
      greet: () async {},
      helperDemand: () => null,
      sessionIdFactory: () => sessionIds.removeAt(0),
      verifyPeerPid: true,
    );

    final first = lifecycle.start();
    transport.ready();
    await expectLater(first, throwsA(_hasCode('start_failed')));
    expect(direct.startCount, 0);

    readiness = HelperReadiness.notReady;
    final next = lifecycle.start();
    await direct.started;
    transport.connect(pid: 42, generation: 1);

    expect((await next).session?.owner, CoreProcessOwner.direct);
    await _closeRunning(lifecycle, transport, direct.lease, 1);
  });
}

final class _CallbackAdapter implements HttpClientAdapter {
  final ResponseBody Function(RequestOptions options) handler;

  _CallbackAdapter(this.handler);

  @override
  Future<ResponseBody> fetch(
    RequestOptions options,
    Stream<Uint8List>? requestStream,
    Future<void>? cancelFuture,
  ) async => handler(options);

  @override
  void close({bool force = false}) {}
}

Matcher _failedAt(int revision) {
  return isA<DesktopCoreFailure>()
      .having((error) => error.code, 'code', 'process_exit_unconfirmed')
      .having((error) => error.revision, 'revision', revision);
}

Matcher _unclassified(DesktopCorePhase phase) {
  return isA<DesktopCoreFailure>()
      .having((error) => error.code, 'code', 'lifecycle_error')
      .having((error) => error.phase, 'phase', phase);
}

Matcher _hasCode(String code) {
  return isA<DesktopCoreFailure>().having((error) => error.code, 'code', code);
}

void _afterMicrotasks(int count, void Function() action) {
  if (count == 0) {
    action();
    return;
  }
  scheduleMicrotask(() => _afterMicrotasks(count - 1, action));
}

DesktopCoreLifecycle _createLifecycle({
  required FakeDesktopCoreTransport transport,
  required MutableLauncherResolver resolver,
  Duration connection = const Duration(seconds: 1),
  Duration disconnection = const Duration(seconds: 1),
  Future<void> Function()? greet,
  Object? Function()? helperDemand,
  String Function()? sessionIdFactory,
}) {
  return DesktopCoreLifecycle(
    transport: transport,
    launcherResolver: resolver,
    greet: greet ?? () async {},
    helperDemand: helperDemand ?? () => null,
    sessionIdFactory: sessionIdFactory ?? () => _sessionId,
    verifyPeerPid: true,
    timeouts: DesktopCoreTimeouts(
      ready: const Duration(seconds: 1),
      connection: connection,
      disconnection: disconnection,
    ),
  );
}

Future<CoreLifecycleResult> _startConnected(
  DesktopCoreLifecycle lifecycle,
  FakeDesktopCoreTransport transport,
  FakeLauncher launcher, {
  required int pid,
}) async {
  final start = lifecycle.start();
  transport.ready();
  await launcher.started;
  transport.connect(pid: pid, generation: 1);
  return start;
}

Future<void> _closeRunning(
  DesktopCoreLifecycle lifecycle,
  FakeDesktopCoreTransport transport,
  FakeProcessLease lease,
  int generation,
) async {
  final close = lifecycle.close();
  await lease.stopStarted;
  transport.disconnect(generation);
  await close;
}
