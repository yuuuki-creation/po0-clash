import 'dart:async';

import 'package:drift/native.dart';
import 'package:fl_clash/core/api/core_client.dart';
import 'package:fl_clash/core/api/errors.dart';
import 'package:fl_clash/core/api/rpc_core_api.dart';
import 'package:fl_clash/database/usage.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';

import '../core/api/fake_channel.dart';
import '../helpers/core_mocks.dart';

final _slot = DateTime(2026, 3, 1, 23, 45).millisecondsSinceEpoch;

Map<String, Object?> _batch(int id, int up, {String domain = 'example.com'}) =>
    {
      'id': id,
      'entries': [
        {
          'slot': _slot,
          'app': 'browser',
          'domain': domain,
          'host': 'a.example.com',
          'node': 'HK',
          'direct': false,
          'up': up,
          'down': 2,
        },
      ],
    };

class _Gated extends UsageDatabase {
  _Gated() : super(NativeDatabase.memory());

  final Completer<void> _gate = Completer<void>();
  bool waiting = false;
  bool _open = true;

  void hold() => _open = false;

  void release() {
    _open = true;
    _gate.complete();
  }

  @override
  Future<void> ingest(int batch, List<UsageSample> samples) async {
    if (!_open) {
      waiting = true;
      await _gate.future;
    }
    return super.ingest(batch, samples);
  }
}

void main() {
  late FakeFrameChannel channel;
  late CoreClient client;
  late RpcCoreApi api;
  late ProviderContainer container;
  late _Gated gated;
  Map<String, Object?>? leftover;

  UsageAction action() => container.read(usageActionProvider.notifier);

  Future<int> stored() async {
    final hours = await usageDatabase.hours(20260301);
    return hours.values.fold<int>(0, (sum, hour) => sum + hour.up);
  }

  void setSwitch(bool on) => container
      .read(appSettingProvider.notifier)
      .update((state) => state.copyWith(trafficStatistics: on));

  void closeSwitch() => setSwitch(false);

  void answerUsage(Map<String, Object?> message) {
    final id = message['id'];
    switch (message['method']) {
      case 'core.hello':
        channel.answerHello();
      case 'usage.take':
        channel.answer(id, leftover ?? _batch(7, 40));
      case 'usage.stop':
        leftover = null;
        channel.answer(id, null);
      case 'usage.ack':
        channel.answer(id, null);
    }
  }

  List<String> usageMethods() => [
    for (final message in channel.sent)
      if ('${message['method']}'.startsWith('usage.')) '${message['method']}',
  ];

  void setStatus(CoreStatus status) =>
      container.read(coreStatusProvider.notifier).value = status;

  Future<void> connectReady() async {
    channel.connect();
    await client.ready();
  }

  Future<void> closedAndReopenedOffline() async {
    await connectReady();
    channel.disconnect();
    setStatus(CoreStatus.connecting);
    await pumpEventQueue();
    closeSwitch();
    await action().end();
    setSwitch(true);
    leftover = _batch(9, 99, domain: 'closed.example');
    channel.connect();
    setStatus(CoreStatus.connected);
    await client.ready();
  }

  setUp(() {
    leftover = null;
    gated = _Gated();
    usageDatabase = gated;
    channel = FakeFrameChannel()..sentListener = answerUsage;
    client = CoreClient(channel);
    api = RpcCoreApi(client);
    final mocks = coreMocks();
    when(() => mocks.backend.api).thenReturn(api);
    container = ProviderContainer(
      overrides: [coreHandlerProvider.overrideWithValue(mocks.controller)],
    );
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
  });

  tearDown(() async {
    container.dispose();
    await usageDatabase.close();
  });

  test('a session that is ready is taken from and acked', () async {
    await connectReady();

    await action().collect();

    expect(channel.calls('usage.take'), hasLength(1));
    expect(channel.calls('usage.ack'), hasLength(1));
    expect(await stored(), 40);
  });

  test('a take with no session ready does not wait for the next, which counts '
      'what the switch has meanwhile closed', () async {
    channel.connect();
    channel.disconnect();

    final step = action().collect();
    await pumpEventQueue();
    closeSwitch();
    channel.connect();
    await step;
    await pumpEventQueue();

    expect(channel.calls('usage.take'), isEmpty);
    expect(channel.calls('usage.ack'), isEmpty);
    expect(await stored(), 0);

    await action().stop();

    expect(channel.calls('usage.stop'), hasLength(1));
  });

  test('a connection whose hello is not done is not taken from, nor after it '
      'is', () async {
    channel.sentListener = (message) {};
    channel.connect();
    final hello = client.ready();
    await pumpEventQueue();

    final step = action().collect();
    await pumpEventQueue();
    closeSwitch();
    channel.answerHello();
    await hello;
    await step;
    await pumpEventQueue();

    expect(channel.calls('usage.take'), isEmpty);
    expect(channel.calls('usage.ack'), isEmpty);
    expect(await stored(), 0);
  });

  test('a take made with no connection is not sent by one that comes in the '
      'same turn', () async {
    channel.connect();
    channel.disconnect();

    final take = api.takeUsage();
    channel.connect();

    await expectLater(take, throwsA(isA<CoreMethodException>()));
    await pumpEventQueue();
    expect(channel.calls('usage.take'), isEmpty);
  });

  test('an end accepted with no session ready only stops, whatever the switch '
      'has become when it is its turn', () async {
    channel.sentListener = (message) {
      if (message['method'] != 'core.hello') {
        answerUsage(message);
      }
    };
    channel.connect();
    final waiting = action().stop();
    await pumpEventQueue();
    expect(client.readyGeneration, isNull);

    closeSwitch();
    final end = action().end();
    setSwitch(true);
    channel.answerHello();
    await waiting;
    await end;
    await pumpEventQueue();

    expect(channel.calls('usage.take'), isEmpty);
    expect(channel.calls('usage.ack'), isEmpty);
    expect(channel.calls('usage.stop'), hasLength(2));
    expect(await stored(), 0);
    expect(
      await usageDatabase.nameCount(UsageDimension.domain, 0, 99999999),
      0,
    );
  });

  for (final (name, entry) in [
    ('the minute timer', (UsageAction a) => a.collect()),
    ('the last collection', (UsageAction a) => a.collectLast()),
  ]) {
    test('a close made while offline and undone before the Core is back is '
        'delivered first by $name, and what the Core counted meanwhile is not '
        'stored', () async {
      await closedAndReopenedOffline();

      await entry(action());
      await pumpEventQueue();

      final methods = usageMethods();
      expect(methods.first, 'usage.stop');
      expect(methods.indexOf('usage.take'), greaterThan(0));
      expect(await stored(), 40);
      expect(
        await usageDatabase.nameCount(UsageDimension.domain, 0, 99999999),
        1,
      );
    });
  }

  for (final (name, entry) in [
    ('a minute collection', (UsageAction a) => a.collect()),
    ('the last collection', (UsageAction a) => a.collectLast()),
  ]) {
    test('$name accepted for a session, ahead of an online close, takes '
        'nothing from the session that replaces it', () async {
      await connectReady();
      gated.hold();
      final first = action().collect();
      await pumpEventQueue();
      final queued = entry(action());
      closeSwitch();
      final end = action().end();
      channel.disconnect();
      setStatus(CoreStatus.connecting);
      await pumpEventQueue();
      setSwitch(true);
      leftover = _batch(9, 99, domain: 'closed.example');
      channel.connect();
      setStatus(CoreStatus.connected);
      await client.ready();
      gated.release();
      await first;
      await queued;
      await end;
      await pumpEventQueue();

      expect(channel.calls('usage.take'), hasLength(1));
      expect([
        for (final call in channel.calls('usage.ack'))
          (call['params'] as Map)['id'],
      ], isNot(contains(9)));
      expect(
        await usageDatabase.nameCount(UsageDimension.domain, 0, 99999999),
        1,
      );
      expect(usageMethods().last, 'usage.stop');
      leftover = _batch(11, 5);

      await action().collect();

      expect(await stored(), 45);
    });
  }

  test('a collection accepted while offline and queued behind another does not '
      'take past a close accepted after it', () async {
    await connectReady();
    gated.hold();
    final first = action().collect();
    await pumpEventQueue();
    expect(gated.waiting, isTrue);
    channel.disconnect();
    setStatus(CoreStatus.connecting);
    await pumpEventQueue();
    final queued = action().collect();
    closeSwitch();
    final end = action().end();
    setSwitch(true);
    leftover = _batch(9, 99, domain: 'closed.example');
    channel.connect();
    setStatus(CoreStatus.connected);
    await client.ready();
    gated.release();
    await first;
    await queued;
    await end;
    await pumpEventQueue();

    final methods = usageMethods();
    expect(
      methods.indexOf('usage.stop'),
      lessThan(methods.lastIndexOf('usage.take')),
    );
    expect([
      for (final call in channel.calls('usage.ack'))
        (call['params'] as Map)['id'],
    ], isNot(contains(9)));
    expect(
      await usageDatabase.nameCount(UsageDimension.domain, 0, 99999999),
      1,
    );
  });

  test('an end for a session ready when it is accepted, and gone when its '
      'turn comes, leaves its close owed', () async {
    await connectReady();
    gated.hold();
    final first = action().collect();
    await pumpEventQueue();
    final end = action().end();
    channel.disconnect();
    setStatus(CoreStatus.connecting);
    gated.release();
    await first;
    await end;
    setSwitch(true);
    leftover = _batch(9, 99, domain: 'closed.example');
    channel.connect();
    setStatus(CoreStatus.connected);
    await client.ready();

    await action().collect();

    final methods = usageMethods();
    expect(
      methods.indexOf('usage.stop'),
      lessThan(methods.lastIndexOf('usage.take')),
    );
    expect([
      for (final call in channel.calls('usage.ack'))
        (call['params'] as Map)['id'],
    ], isNot(contains(9)));
    expect(
      await usageDatabase.nameCount(UsageDimension.domain, 0, 99999999),
      1,
    );
  });

  test('an end made online after a stop failed still has that stop first, '
      'and takes nothing from the closed account', () async {
    channel.sentListener = (message) {
      if (message['method'] == 'usage.stop' &&
          channel.calls('usage.stop').length == 1) {
        channel.fail(message['id'], {'code': -32000, 'message': 'no'});
        return;
      }
      answerUsage(message);
    };
    await closedAndReopenedOffline();
    await action().collect();
    closeSwitch();

    await action().end();

    final methods = usageMethods();
    expect(methods.take(3), ['usage.stop', 'usage.stop', 'usage.take']);
    expect(methods.last, 'usage.stop');
    expect(
      await usageDatabase.nameCount(UsageDimension.domain, 0, 99999999),
      lessThanOrEqualTo(1),
    );
    expect([
      for (final call in channel.calls('usage.ack'))
        (call['params'] as Map)['id'],
    ], isNot(contains(9)));
  });

  test('a close made while offline and still in force when the Core is back '
      'only stops it', () async {
    await connectReady();
    channel.disconnect();
    setStatus(CoreStatus.connecting);
    await pumpEventQueue();
    closeSwitch();
    await action().end();
    leftover = _batch(9, 99, domain: 'closed.example');
    channel.connect();
    setStatus(CoreStatus.connected);
    await client.ready();

    await action().collect();

    expect(usageMethods(), ['usage.stop']);
    expect(await stored(), 0);
  });

  test('a connection that comes back with the switch always on goes on with '
      'the same account, without a stop', () async {
    await connectReady();
    await action().collect();
    channel.disconnect();
    setStatus(CoreStatus.connecting);
    await pumpEventQueue();
    channel.connect();
    setStatus(CoreStatus.connected);
    await client.ready();

    await action().collect();

    expect(channel.calls('usage.stop'), isEmpty);
    expect(channel.calls('usage.take'), hasLength(2));
    expect(channel.calls('usage.ack'), hasLength(2));
  });

  test('a stop that fails is tried again before anything is taken', () async {
    channel.sentListener = (message) {
      if (message['method'] == 'usage.stop' &&
          channel.calls('usage.stop').length == 1) {
        channel.fail(message['id'], {'code': -32000, 'message': 'no'});
        return;
      }
      answerUsage(message);
    };
    await closedAndReopenedOffline();

    await action().collect();
    expect(usageMethods(), ['usage.stop']);
    await action().collect();

    expect(usageMethods().take(3), ['usage.stop', 'usage.stop', 'usage.take']);
    expect(await stored(), 40);
  });

  test('a close and an opening made while the owed stop is being delivered '
      'still end with a stop, and none more', () async {
    final held = <Object?>[];
    channel.sentListener = (message) {
      if (message['method'] == 'usage.stop' && held.isEmpty) {
        held.add(message['id']);
        return;
      }
      answerUsage(message);
    };
    await closedAndReopenedOffline();

    final first = action().collect();
    await pumpEventQueue();
    expect(held, hasLength(1));
    closeSwitch();
    final end = action().end();
    setSwitch(true);
    setSwitch(false);
    channel.answer(held.single, null);
    await first;
    await end;
    await action().collect();
    await pumpEventQueue();

    expect(usageMethods().last, 'usage.stop');
    expect(channel.calls('usage.stop'), hasLength(2));
  });

  test(
    'a take sent to a session that ends is not sent again to the next',
    () async {
      channel.sentListener = (message) {
        if (message['method'] == 'core.hello') {
          channel.answerHello();
        }
      };
      await connectReady();

      final step = action().collect();
      await pumpEventQueue();
      expect(channel.calls('usage.take'), hasLength(1));
      channel.disconnect();
      channel.connect();
      await step;
      await pumpEventQueue();

      expect(channel.calls('usage.take'), hasLength(1));
      expect(channel.calls('usage.ack'), isEmpty);
      expect(await stored(), 0);
    },
  );

  test('ending takes twice from the session it was accepted for, then '
      'stops', () async {
    await connectReady();

    await action().end();

    expect(channel.calls('usage.take'), hasLength(2));
    expect(channel.calls('usage.stop'), hasLength(1));
    expect(await stored(), 40);
  });

  test('an end waiting for the queue takes nothing from the session that '
      'replaced the one it was accepted for, which is stopped', () async {
    gated.hold();
    await connectReady();
    final first = action().collect();
    await pumpEventQueue();
    expect(gated.waiting, isTrue);

    closeSwitch();
    final end = action().end();
    channel.disconnect();
    await connectReady();
    gated.release();
    await first;
    await end;
    await pumpEventQueue();

    expect(channel.calls('usage.take'), hasLength(1));
    expect(channel.calls('usage.ack'), hasLength(1));
    expect(channel.calls('usage.stop'), hasLength(1));
    expect(await stored(), 40);
  });

  test('an end whose session is replaced between its takes takes no more, '
      'and the replacement is stopped', () async {
    gated.hold();
    await connectReady();
    closeSwitch();

    final end = action().end();
    await pumpEventQueue();
    expect(gated.waiting, isTrue);
    channel.disconnect();
    await connectReady();
    gated.release();
    await end;
    await pumpEventQueue();

    expect(channel.calls('usage.take'), hasLength(1));
    expect(channel.calls('usage.stop'), hasLength(1));
    expect(await stored(), 40);
  });
}
