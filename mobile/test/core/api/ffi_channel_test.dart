import 'dart:async';
import 'dart:ffi';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/api/channels/ffi_channel.dart';
import 'package:fl_clash/core/api/errors.dart';
import 'package:fl_clash/core/api/frame_channel.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeLibrary implements ConcordLibrary {
  final sent = <(int, List<int>)>[];
  final closed = <int>[];
  final ports = <int, SendPort>{};
  bool ready = true;
  bool refuseOpen = false;
  bool refuseSend = false;
  bool portReachable = true;
  bool probeFails = false;
  final probed = <({SendPort port, bool coreClosed, bool portOpen})>[];
  int initializations = 0;
  int _next = 0;

  @override
  bool initialize() {
    initializations++;
    return ready;
  }

  @override
  int open(SendPort port) {
    if (refuseOpen) {
      return 0;
    }
    ports[++_next] = port;
    return _next;
  }

  @override
  bool send(int session, Uint8List frame) {
    sent.add((session, frame));
    return !refuseSend;
  }

  @override
  void close(int session) => closed.add(session);

  @override
  int get vmPostCObjectAddress => 0x7f00c0de;

  @override
  bool vmAcceptsNativePost(SendPort port) {
    if (probeFails) {
      throw StateError('The probe failed');
    }
    probed.add((
      port: port,
      coreClosed: closed.isNotEmpty,
      portOpen: postNullFromNative(port),
    ));
    return portReachable;
  }

  void post(int session, List<int> frame) =>
      ports[session]!.send(Uint8List.fromList(frame));
}

void main() {
  late _FakeLibrary library;
  late List<int> reported;
  late FfiFrameChannel channel;
  late List<String> logs;

  setUp(() {
    library = _FakeLibrary();
    reported = [];
    channel = FfiFrameChannel(library: () => library, onSession: reported.add);
    logs = [];
    final previous = logPort;
    addTearDown(() => logPort = previous);
    logPort = (log) => logs.add(log.payload);
  });

  tearDown(() => channel.close());

  test('has no generation until it connects', () async {
    expect(channel.generation, isNull);
    final events = <ChannelEvent>[];
    channel.events.listen(events.add);

    channel.connect();
    await pumpEventQueue();

    expect(channel.generation, 1);
    expect(events.single, isA<ChannelConnected>());
    expect((events.single as ChannelConnected).generation, 1);
    expect(library.initializations, 1);
  });

  test('connecting twice opens one session', () {
    channel.connect();
    channel.connect();

    expect(library.ports, hasLength(1));
    expect(reported, [1]);
  });

  test('frames the Core posts arrive in order', () async {
    final seen = <List<int>>[];
    channel.frames.listen(seen.add);
    channel.connect();

    library.post(1, [1, 2]);
    library.post(1, [3]);
    await pumpEventQueue();

    expect(seen, [
      [1, 2],
      [3],
    ]);
  });

  test('a frame goes to the session it was opened on', () {
    channel.connect();

    channel.send([7, 8, 9]);

    expect(library.sent.single.$1, 1);
    expect(library.sent.single.$2, [7, 8, 9]);
  });

  test('disconnecting closes the session, the port and reports none', () async {
    final events = <ChannelEvent>[];
    channel.events.listen(events.add);
    final seen = <List<int>>[];
    channel.frames.listen(seen.add);
    channel.connect();

    channel.disconnect();
    library.post(1, [1]);
    await pumpEventQueue();

    expect(library.closed, [1]);
    expect(reported, [1, 0]);
    expect(channel.generation, isNull);
    expect(events.last, isA<ChannelDisconnected>());
    expect(seen, isEmpty);
    expect(() => channel.send([1]), throwsStateError);

    channel.disconnect();
    expect(library.closed, [1]);
  });

  test('a new session after a disconnect is a new generation', () async {
    channel.connect();
    channel.disconnect();
    channel.connect();

    expect(channel.generation, 2);
    expect(reported, [1, 0, 2]);
    expect(library.initializations, 1);
  });

  test('a send the Core refuses ends the session with that error', () async {
    final events = <ChannelEvent>[];
    channel.events.listen(events.add);
    channel.connect();
    library.refuseSend = true;

    channel.send([1]);
    await pumpEventQueue();

    expect(channel.generation, isNull);
    expect(library.closed, [1]);
    final ended = events.whereType<ChannelDisconnected>().single;
    expect(
      ended.error,
      isA<CoreMethodException>()
          .having((e) => e.code, 'code', 'transport_disconnected')
          .having(
            (e) => e.details.toString(),
            'cause',
            'Bad state: The Core ended the session',
          ),
    );
  });

  test('linking and opening log the post function and the port', () {
    channel.connect();

    expect(logs, [
      '[APP] Dart API linked: the VM has Dart_PostCObject at 0x7f00c0de',
      '[APP] Core session 1 posts to Dart port ${library.ports[1]!.nativePort}',
    ]);
  });

  for (final reachable in [true, false]) {
    test('a refused send asks the VM to post to the still open port '
        '(reachable: $reachable)', () {
      channel.connect();
      library.refuseSend = true;
      library.portReachable = reachable;

      channel.send([1]);

      final port = library.ports[1]!;
      expect(library.probed, [(port: port, coreClosed: false, portOpen: true)]);
      expect(
        logs.last,
        '[APP] Core session 1 is gone; the VM '
        '${reachable ? 'accepts' : 'refuses'} a native post to Dart port '
        '${port.nativePort}',
      );
    });
  }

  test(
    'a diagnostic that throws changes neither connect nor disconnect',
    () async {
      final events = <ChannelEvent>[];
      channel.events.listen(events.add);
      logPort = (_) => throw StateError('The log failed');
      library.probeFails = true;

      channel.connect();
      library.refuseSend = true;
      channel.send([1]);
      await pumpEventQueue();

      expect(reported, [1, 0]);
      expect(library.closed, [1]);
      expect(channel.generation, isNull);
      expect(events.last, isA<ChannelDisconnected>());
    },
  );

  test(
    'a refused send disconnects when only its warning fails to log',
    () async {
      final events = <ChannelEvent>[];
      channel.events.listen(events.add);
      channel.connect();
      var warnings = 0;
      logPort = (log) {
        if (log.logLevel == LogLevel.warning) {
          warnings++;
          throw StateError('The log failed');
        }
      };
      library.refuseSend = true;

      channel.send([1]);
      await pumpEventQueue();

      expect(library.probed, hasLength(1));
      expect(warnings, 1);
      expect(reported, [1, 0]);
      expect(library.closed, [1]);
      expect(channel.generation, isNull);
      expect(events.last, isA<ChannelDisconnected>());
    },
  );

  test('a null posted from native reaches an open port only', () async {
    final port = ReceivePort();
    final received = port.first;

    expect(postNullFromNative(port.sendPort), isTrue);
    expect(await received, isNull);
    expect(postNullFromNative(port.sendPort), isFalse);
  });

  test('a Core that refuses a session leaves the channel closed', () {
    library.refuseOpen = true;

    expect(channel.connect, throwsStateError);
    expect(channel.generation, isNull);
    expect(reported, isEmpty);
  });

  test('a Dart API that cannot be linked fails the connect', () {
    library.ready = false;

    expect(channel.connect, throwsStateError);
    expect(library.ports, isEmpty);
  });

  test('waiting resolves once a session is live', () async {
    final waiting = channel.waitUntilConnected(const Duration(seconds: 5));
    channel.connect();

    expect(await waiting, 1);
    expect(await channel.waitUntilConnected(Duration.zero), 1);
  });

  test('waiting times out without a session', () {
    expect(
      channel.waitUntilConnected(const Duration(milliseconds: 20)),
      throwsA(isA<TimeoutException>()),
    );
  });
}
