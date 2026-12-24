import 'dart:async';
import 'dart:io';

import 'package:fl_clash/common/proxy.dart';
import 'package:fl_clash/common/system.dart' show ProcessRunner;
import 'package:fl_clash/models/models.dart' show ProxyState;
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:native/native.dart' show ProxyCommand;

import '../helpers/test_app.dart';

class _FakeProxy implements SystemProxy {
  final List<String> calls = [];
  Future<SystemProxyFailure?>? held;
  Error? failure;

  Future<SystemProxyFailure?> _call(String name) async {
    calls.add(name);
    final error = failure;
    failure = null;
    if (error != null) {
      throw error;
    }
    final result = held ?? Future.value();
    held = null;
    return result;
  }

  @override
  Future<SystemProxyFailure?> start(
    int port,
    List<String> bypassDomain,
    String? pacScript,
  ) {
    return _call('start $port');
  }

  @override
  Future<SystemProxyFailure?> stop() => _call('stop');
}

ProxyState _state({required bool isStart}) {
  return ProxyState(
    isStart: isStart,
    systemProxy: true,
    bassDomain: const [],
    port: 7890,
  );
}

void main() {
  test('applies changes in the order they come', () async {
    final proxy = _FakeProxy();
    final queue = SystemProxyQueue(proxy);

    unawaited(queue.apply(_state(isStart: true)));
    await queue.apply(_state(isStart: false));

    expect(proxy.calls, ['start 7890', 'stop']);
  });

  test('close stops last and drops the starts queued before it', () async {
    final proxy = _FakeProxy();
    final queue = SystemProxyQueue(proxy);
    final inFlight = Completer<SystemProxyFailure?>();
    proxy.held = inFlight.future;

    unawaited(queue.apply(_state(isStart: true)));
    await pumpEventQueue();
    unawaited(queue.apply(_state(isStart: true)));
    final closed = queue.close();
    await pumpEventQueue();
    expect(proxy.calls, ['start 7890']);

    inFlight.complete();
    await closed;
    await queue.apply(_state(isStart: true));

    expect(proxy.calls, ['start 7890', 'stop']);
  });

  test('a failing call does not stall the queue', () async {
    final proxy = _FakeProxy();
    final queue = SystemProxyQueue(proxy);
    proxy.failure = StateError('channel gone');

    await queue.apply(_state(isStart: true));
    await queue.apply(_state(isStart: false));

    expect(proxy.calls, ['start 7890', 'stop']);
  });

  test('leaves a proxy it never set alone', () async {
    final proxy = _FakeProxy();
    final queue = SystemProxyQueue(proxy);

    await queue.apply(_state(isStart: false));
    await queue.close();

    expect(proxy.calls, isEmpty);
  });

  testWidgets('shows a failed stop and retries on close', (tester) async {
    await tester.pumpWidget(
      const TestApp(wrapInProviderScope: true, child: SizedBox()),
    );
    final proxy = _FakeProxy();
    final queue = SystemProxyQueue(proxy);

    await queue.apply(_state(isStart: true));
    proxy.held = Future.value(const SystemProxyFailure('stop failed'));
    await queue.apply(_state(isStart: false));
    await queue.close();
    await queue.close();

    expect(proxy.calls, ['start 7890', 'stop', 'stop']);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(
      find.text('Failed to set the system proxy: stop failed'),
      findsOneWidget,
    );
  });

  group('runProxyCommands', () {
    ProxyCommand command(
      String program, [
      List<String> args = const [],
      bool optional = false,
    ]) => ProxyCommand(program: program, args: args, optional: optional);

    ({List<String> ran, ProcessRunner run}) runner(Map<String, int> exitCodes) {
      final ran = <String>[];
      Future<ProcessResult> run(String executable, List<String> arguments) {
        ran.add([executable, ...arguments].join(' '));
        final code = exitCodes[executable];
        if (code == null) {
          throw ProcessException(executable, arguments, 'not found', 2);
        }
        return Future.value(
          ProcessResult(0, code, '', code == 0 ? '' : 'bad key\n'),
        );
      }

      return (ran: ran, run: run);
    }

    test('runs every command in order', () async {
      final fake = runner({'a': 0, 'b': 0});
      final failure = await runProxyCommands([
        command('a', ['1']),
        command('b', ['2']),
      ], fake.run);
      expect(failure, isNull);
      expect(fake.ran, ['a 1', 'b 2']);
    });

    test('stops at the first required command that fails', () async {
      final fake = runner({'a': 0, 'b': 1, 'c': 0});
      final failure = await runProxyCommands([
        command('a'),
        command('b', ['set', 'mode']),
        command('c'),
      ], fake.run);
      expect(failure.toString(), 'b set mode exited with 1: bad key');
      expect(fake.ran, ['a', 'b set mode']);
    });

    test('carries on past an optional command that fails', () async {
      final fake = runner({'b': 0});
      final failure = await runProxyCommands([
        command('a', const [], true),
        command('b'),
      ], fake.run);
      expect(failure, isNull);
      expect(fake.ran, ['a', 'b']);
    });

    test(
      'a stop runs every command and reports each required failure',
      () async {
        final fake = runner({
          'kwriteconfig6': 1,
          'dbus-send': 1,
          'gsettings': 0,
        });
        final failure = await runEveryProxyCommand([
          command('kwriteconfig6', ['ProxyType', '0']),
          command('dbus-send', const [], true),
          command('gsettings', ['set', 'mode', 'none'], true),
          command('kwriteconfig6', ['NoProxyFor', '']),
        ], fake.run);
        expect(
          failure.toString(),
          'kwriteconfig6 ProxyType 0 exited with 1: bad key; '
          'kwriteconfig6 NoProxyFor  exited with 1: bad key',
        );
        expect(fake.ran, [
          'kwriteconfig6 ProxyType 0',
          'dbus-send',
          'gsettings set mode none',
          'kwriteconfig6 NoProxyFor ',
        ]);
      },
    );

    test(
      'a stop whose required commands all succeed reports nothing',
      () async {
        final fake = runner({'a': 0});
        final failure = await runEveryProxyCommand([
          command('b', const [], true),
          command('a'),
        ], fake.run);
        expect(failure, isNull);
        expect(fake.ran, ['b', 'a']);
      },
    );

    test('a stop with nothing to run fails', () async {
      final fake = runner({});
      expect(await runEveryProxyCommand(null, fake.run), isNotNull);
      expect(await runEveryProxyCommand([], fake.run), isNotNull);
      expect(fake.ran, isEmpty);
    });

    test('a program that cannot start fails', () async {
      final fake = runner({});
      final failure = await runProxyCommands([command('gsettings')], fake.run);
      expect(failure.toString(), 'gsettings could not start: not found');
    });

    test('no plan or an empty one fails without running anything', () async {
      final fake = runner({});
      expect(await runProxyCommands(null, fake.run), isNotNull);
      expect(await runProxyCommands([], fake.run), isNotNull);
      expect(fake.ran, isEmpty);
    });

    test(
      'real commands keep their exit codes while another child is alive',
      () async {
        final other = await Process.start('sleep', ['30']);
        try {
          for (var i = 0; i < 50; i++) {
            expect(
              await runProxyCommands([command('true')], runProxyProcess),
              isNull,
            );
          }
          final failure = await runProxyCommands([
            command('sh', ['-c', 'exit 3']),
          ], runProxyProcess);
          expect(failure.toString(), 'sh -c exit 3 exited with 3');
        } finally {
          other.kill();
          await other.exitCode;
        }
      },
      skip: Platform.isWindows,
    );

    test(
      'bytes that are not UTF-8 keep the exit code and the plan going',
      () async {
        const badBytes = r"printf '\377\376 out'; printf '\377 err' >&2";
        expect(
          await runProxyCommands([
            command('sh', ['-c', '$badBytes; exit 1'], true),
            command('sh', ['-c', badBytes]),
          ], runProxyProcess),
          isNull,
        );
        final failure = await runProxyCommands([
          command('sh', ['-c', '$badBytes; exit 4']),
        ], runProxyProcess);
        expect(failure.toString(), contains('exited with 4: \uFFFD err'));
      },
      skip: Platform.isWindows,
    );
  });
}
