import 'dart:io';

import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/common/launch.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeEntry implements AutostartEntry {
  bool enabled = false;
  final calls = <String>[];

  @override
  Future<bool> isEnabled() async {
    calls.add('isEnabled');
    return enabled;
  }

  @override
  Future<bool> setEnabled(bool enabled) async {
    calls.add(enabled ? 'enable' : 'disable');
    this.enabled = enabled;
    return true;
  }
}

void main() {
  late _FakeEntry entry;
  late AutostartEntry systemEntry;
  late AutoLaunch autoLaunch;

  setUpAll(() {
    systemEntry = AutoLaunch.entry;
  });

  setUp(() {
    entry = _FakeEntry();
    AutoLaunch.entry = entry;
    autoLaunch = AutoLaunch();
  });

  tearDownAll(() {
    AutoLaunch.entry = systemEntry;
  });

  test('AutoLaunch is a singleton', () {
    expect(AutoLaunch(), same(autoLaunch));
  });

  test('each call delegates straight to the entry', () async {
    entry.enabled = true;
    expect(await autoLaunch.isEnable, isTrue);

    expect(await autoLaunch.disable(), isTrue);
    expect(entry.enabled, isFalse);

    expect(await autoLaunch.enable(), isTrue);
    expect(entry.enabled, isTrue);

    expect(entry.calls, ['isEnabled', 'disable', 'enable']);
  });

  test('a debug build never registers autostart', () async {
    expect(
      kDebugMode,
      isTrue,
      reason: 'flutter test runs in debug; the guard below assumes it.',
    );

    await autoLaunch.updateStatus(true);
    await autoLaunch.updateStatus(false);

    expect(
      entry.calls,
      isEmpty,
      reason:
          'updateStatus must return before reading or writing the autostart '
          'entry, or every debug run would register the running binary.',
    );
  });

  test(
    'the Android entry switches the boot receiver through the app channel',
    () async {
      final calls = <MethodCall>[];
      var enabled = false;
      const channel = MethodChannel('$packageName/app');
      TestWidgetsFlutterBinding.ensureInitialized();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, (call) async {
            calls.add(call);
            if (call.method == 'setBootRestore') {
              enabled = call.arguments['enabled'] as bool;
              return true;
            }
            return enabled;
          });
      addTearDown(
        () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(channel, null),
      );
      const androidEntry = AndroidAutostartEntry();

      expect(await androidEntry.isEnabled(), isFalse);
      expect(await androidEntry.setEnabled(true), isTrue);
      expect(await androidEntry.isEnabled(), isTrue);

      expect(calls.map((call) => call.method), [
        'isBootRestoreEnabled',
        'setBootRestore',
        'isBootRestoreEnabled',
      ]);
    },
  );

  test(
    'the Android entry reports a refused platform call as not applied',
    () async {
      const channel = MethodChannel('$packageName/app');
      TestWidgetsFlutterBinding.ensureInitialized();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, (call) async {
            throw PlatformException(code: 'PLATFORM_ERROR');
          });
      addTearDown(
        () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(channel, null),
      );
      const androidEntry = AndroidAutostartEntry();

      expect(await androidEntry.isEnabled(), isFalse);
      expect(await androidEntry.setEnabled(true), isFalse);
    },
  );

  test('the system entry registers by id under a display name', () async {
    final prevIsEnabled = AutoLaunch.isAutostartEnabled;
    final prevSetAutostart = AutoLaunch.setAutostart;
    addTearDown(() {
      AutoLaunch.isAutostartEnabled = prevIsEnabled;
      AutoLaunch.setAutostart = prevSetAutostart;
    });
    final queries = <({String id, String executable})>[];
    final updates =
        <({String id, String displayName, String executable, bool enabled})>[];
    AutoLaunch.isAutostartEnabled =
        ({required String id, required String executable}) async {
          queries.add((id: id, executable: executable));
          return true;
        };
    AutoLaunch.setAutostart =
        ({
          required String id,
          required String displayName,
          required String executable,
          required bool enabled,
        }) async {
          updates.add((
            id: id,
            displayName: displayName,
            executable: executable,
            enabled: enabled,
          ));
          return true;
        };

    final executable = Platform.resolvedExecutable;
    expect(await systemEntry.isEnabled(), isTrue);
    expect(await systemEntry.setEnabled(true), isTrue);

    expect(queries, [(id: appName, executable: executable)]);
    expect(updates, [
      (
        id: appName,
        displayName: appName,
        executable: executable,
        enabled: true,
      ),
    ]);
  });
}
