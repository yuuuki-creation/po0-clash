import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:native/window.dart';

import '../helpers/fake_desktop_window.dart';

class _RecordingListener with WindowListener {
  final List<String> log = <String>[];

  @override
  void onWindowEvent(WindowEvent event) => log.add('event:${event.name}');

  @override
  void onWindowClose() => log.add('close');

  @override
  void onWindowGeometryChanged() => log.add('geometryChanged');

  @override
  void onWindowShouldTerminate() => log.add('shouldTerminate');

  @override
  void onWindowActivate() => log.add('activate');

  @override
  void onWindowScreensUnseen() => log.add('screensUnseen');

  @override
  void onWindowScreensSeen() => log.add('screensSeen');
}

class _SelfRemovingListener with WindowListener {
  int calls = 0;

  @override
  void onWindowMaximize() {
    calls++;
    desktopWindow.removeListener(this);
  }
}

void main() {
  late FakeDesktopWindow window;

  setUp(() => window = FakeDesktopWindow().install());

  test('every native signal is a window event or a lifecycle state', () {
    for (final signal in WindowSignal.values) {
      final lifecycle = lifecycleOfSignal(signal);
      if (lifecycle == null) {
        expect(WindowEvent.values.byName(signal.name).name, signal.name);
      } else {
        expect(
          signal.name,
          'lifecycle${lifecycle.name[0].toUpperCase()}'
          '${lifecycle.name.substring(1)}',
        );
      }
    }
    expect(
      lifecycleOfSignal(WindowSignal.lifecycleHidden),
      AppLifecycleState.hidden,
    );
  });

  test('events reach the generic and the dedicated callback in order', () {
    final listener = _RecordingListener();
    window.addListener(listener);

    window
      ..emit(WindowEvent.close)
      ..emit(WindowEvent.geometryChanged)
      ..emit(WindowEvent.shouldTerminate)
      ..emit(WindowEvent.activate)
      ..emit(WindowEvent.screensUnseen)
      ..emit(WindowEvent.screensSeen);

    expect(listener.log, [
      'event:close',
      'close',
      'event:geometryChanged',
      'geometryChanged',
      'event:shouldTerminate',
      'shouldTerminate',
      'event:activate',
      'activate',
      'event:screensUnseen',
      'screensUnseen',
      'event:screensSeen',
      'screensSeen',
    ]);
  });

  test('a listener removed while dispatching is skipped', () {
    final first = _SelfRemovingListener();
    final second = _RecordingListener();
    window
      ..addListener(first)
      ..addListener(second)
      ..emit(WindowEvent.maximize)
      ..emit(WindowEvent.maximize);

    expect(first.calls, 1);
    expect(second.log, ['event:maximize', 'event:maximize']);
    expect(window.listeners, [second]);
  });

  test(
    'ensureInitialized clears its signal slot before cancelling on failure',
    () async {
      final cancelGate = Completer<void>();
      final firstCancelled = Completer<void>();
      final controllers = <StreamController<WindowSignal>>[];
      var initAttempts = 0;

      final nativeWindow = createNativeDesktopWindowForTesting(
        openSignals: () {
          late final StreamController<WindowSignal> controller;
          controller = StreamController<WindowSignal>(
            onCancel: () {
              if (controllers.length == 1 && !firstCancelled.isCompleted) {
                firstCancelled.complete();
                return cancelGate.future;
              }
              return null;
            },
          );
          controllers.add(controller);
          return controller.stream;
        },
        initNative: () async {
          initAttempts++;
          if (initAttempts == 1) {
            throw StateError('init failed');
          }
        },
      );

      final listener = _RecordingListener();
      nativeWindow.addListener(listener);

      final firstInit = nativeWindow.ensureInitialized();
      await firstCancelled.future;

      await nativeWindow.ensureInitialized();
      expect(controllers, hasLength(2));

      cancelGate.complete();
      await expectLater(firstInit, throwsStateError);

      controllers[1].add(WindowSignal.close);
      await Future<void>.delayed(Duration.zero);
      expect(listener.log, ['event:close', 'close']);

      for (final controller in controllers) {
        await controller.close();
      }
    },
  );

  test(
    'ensureInitialized keeps an existing signal subscription when a later call fails',
    () async {
      var cancelled = false;
      final controller = StreamController<WindowSignal>(
        onCancel: () {
          cancelled = true;
        },
      );
      var initAttempts = 0;

      final nativeWindow = createNativeDesktopWindowForTesting(
        openSignals: () => controller.stream,
        initNative: () async {
          initAttempts++;
          if (initAttempts == 2) {
            throw StateError('second init failed');
          }
        },
      );

      final listener = _RecordingListener();
      nativeWindow.addListener(listener);

      await nativeWindow.ensureInitialized();
      await expectLater(nativeWindow.ensureInitialized(), throwsStateError);

      expect(cancelled, isFalse);
      controller.add(WindowSignal.activate);
      await Future<void>.delayed(Duration.zero);
      expect(listener.log, ['event:activate', 'activate']);

      await controller.close();
    },
  );

  test(
    'concurrent ensureInitialized keeps the shared subscription when only the first call fails',
    () async {
      var cancelled = false;
      final controller = StreamController<WindowSignal>(
        onCancel: () {
          cancelled = true;
        },
      );
      final firstInit = Completer<void>();
      final secondInit = Completer<void>();
      var initAttempts = 0;

      final nativeWindow = createNativeDesktopWindowForTesting(
        openSignals: () => controller.stream,
        initNative: () {
          initAttempts++;
          return initAttempts == 1 ? firstInit.future : secondInit.future;
        },
      );

      final listener = _RecordingListener();
      nativeWindow.addListener(listener);

      final first = nativeWindow.ensureInitialized();
      final second = nativeWindow.ensureInitialized();

      firstInit.completeError(StateError('first init failed'));
      await expectLater(first, throwsStateError);
      expect(cancelled, isFalse);

      secondInit.complete();
      await second;

      controller.add(WindowSignal.close);
      await Future<void>.delayed(Duration.zero);
      expect(listener.log, ['event:close', 'close']);

      await controller.close();
    },
  );

  test(
    'concurrent ensureInitialized cancels the shared subscription when every call fails',
    () async {
      var cancelled = false;
      final controller = StreamController<WindowSignal>(
        onCancel: () {
          cancelled = true;
        },
      );
      final firstInit = Completer<void>();
      final secondInit = Completer<void>();
      var initAttempts = 0;

      final nativeWindow = createNativeDesktopWindowForTesting(
        openSignals: () => controller.stream,
        initNative: () {
          initAttempts++;
          return initAttempts == 1 ? firstInit.future : secondInit.future;
        },
      );

      final first = nativeWindow.ensureInitialized();
      final second = nativeWindow.ensureInitialized();

      firstInit.completeError(StateError('first init failed'));
      await expectLater(first, throwsStateError);
      expect(cancelled, isFalse);

      secondInit.completeError(StateError('second init failed'));
      await expectLater(second, throwsStateError);
      expect(cancelled, isTrue);

      await controller.close();
    },
  );
}
