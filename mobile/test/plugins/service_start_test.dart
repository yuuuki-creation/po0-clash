import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

class _RecordingListener with ServiceListener {
  final calls = <String>[];

  @override
  Future<bool> onServiceStart() async {
    calls.add('start');
    return true;
  }
}

class _ThrowingServiceListener with ServiceListener {
  var called = false;

  @override
  Future<bool> onServiceStart() async {
    called = true;
    throw StateError('tile listener error');
  }
}

class _MutatingServiceListener with ServiceListener {
  final ServiceListener target;

  _MutatingServiceListener(this.target);

  @override
  Future<bool> onServiceStart() async {
    Service().removeListener(target);
    return false;
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  const channelName = '$packageName/service';
  const codec = StandardMethodCodec();

  Future<bool> emitFromPlatform(String method) async {
    var accepted = false;
    await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .handlePlatformMessage(
          channelName,
          codec.encodeMethodCall(MethodCall(method)),
          (answer) {
            if (answer != null) accepted = codec.decodeEnvelope(answer) == true;
          },
        );
    return accepted;
  }

  test('a missing or failing consumer rejects the offer', () async {
    expect(await emitFromPlatform('start'), isFalse);
    final listener = _ThrowingServiceListener();
    Service().addListener(listener);
    addTearDown(() => Service().removeListener(listener));
    expect(await emitFromPlatform('start'), isFalse);
  });

  test('routes every quick settings action to its listener callback', () async {
    final listener = _RecordingListener();
    Service().addListener(listener);
    addTearDown(() => Service().removeListener(listener));

    expect(await emitFromPlatform('start'), isTrue);

    expect(listener.calls, ['start']);
  });

  test('delivers one action to every registered listener', () async {
    final first = _RecordingListener();
    final second = _RecordingListener();
    Service().addListener(first);
    Service().addListener(second);
    addTearDown(() {
      Service().removeListener(first);
      Service().removeListener(second);
    });

    await emitFromPlatform('start');

    expect(first.calls, ['start']);
    expect(second.calls, ['start']);
  });

  test('a throwing listener does not starve subsequent listeners', () async {
    final throwing = _ThrowingServiceListener();
    final healthy = _RecordingListener();
    Service().addListener(throwing);
    Service().addListener(healthy);
    addTearDown(() {
      Service().removeListener(throwing);
      Service().removeListener(healthy);
    });

    await emitFromPlatform('start');

    expect(throwing.called, isTrue);
    expect(healthy.calls, ['start']);
  });

  test('mutating listeners during dispatch does not throw', () async {
    final second = _RecordingListener();
    final mutating = _MutatingServiceListener(second);
    Service().addListener(mutating);
    Service().addListener(second);
    addTearDown(() {
      Service().removeListener(mutating);
      Service().removeListener(second);
    });

    expect(await emitFromPlatform('start'), isTrue);
    expect(second.calls, ['start']);
  });

  test('ignores an action it does not model', () async {
    final listener = _RecordingListener();
    Service().addListener(listener);
    addTearDown(() => Service().removeListener(listener));

    await emitFromPlatform('somethingElse');

    expect(listener.calls, isEmpty);
  });

  test('a removed listener stops receiving actions', () async {
    final listener = _RecordingListener();
    Service().addListener(listener);
    expect(Service().hasListeners, isTrue);

    Service().removeListener(listener);
    expect(Service().hasListeners, isFalse);
    await emitFromPlatform('start');

    expect(listener.calls, isEmpty);
  });
}
