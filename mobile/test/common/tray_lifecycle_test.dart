import 'dart:io';

import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/common/tray.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:riverpod/riverpod.dart';
import 'package:native/tray.dart';

import '../helpers/fake_tray_host.dart';

TrayState _trayState({bool isStart = false}) {
  return TrayState(
    mode: Mode.rule,
    port: 7890,
    autoLaunch: false,
    systemProxy: false,
    tunEnable: false,
    tunActive: false,
    isStart: isStart,
    groups: const [],
    showTrayTitle: false,
    developerBuild: false,
  );
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late FakeTrayHost host;
  late ProviderContainer container;

  setUpAll(() async {
    loadAppLocalizations(const Locale('en'));
  });

  setUp(() {
    debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
    host = FakeTrayHost();
    container = ProviderContainer();
    Tray.instance.resetForTesting(host);
  });

  tearDown(() {
    container.dispose();
    debugDefaultTargetPlatformOverride = null;
  });

  test(
    'TUN failure keeps the menu checked but changes the color icon',
    () async {
      final tray = AppTray.forPlatform(isMacOS: true, isWindows: false);
      container.read(runTimeProvider.notifier).value = 1;
      container
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(monochromeTrayIcon: false));
      container
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith.tun(enable: true));

      Future<void> expectIcon(int status) async {
        await tray.update(
          trayState: container.read(trayStateProvider),
          traffic: const Traffic(),
          read: container.read,
        );
        final content = host.lastShown!;
        final tun = content.menu.singleWhere(
          (item) => item.label == currentAppLocalizations.tun,
        );
        expect(tun.checked, isTrue);
        expect(
          content.image.pngs.first,
          File('assets/images/tray/unix/status_$status.png').readAsBytesSync(),
        );
      }

      await expectIcon(3);
      container.read(tunAuthorizationStateProvider.notifier).value =
          const TunDisabled();
      await expectIcon(2);
    },
  );

  test('shutdown stops any later update from resurrecting the tray', () async {
    final tray = AppTray.forPlatform(isMacOS: false, isWindows: false);
    await tray.update(
      trayState: _trayState(),
      traffic: const Traffic(),
      read: container.read,
    );
    expect(host.shown, hasLength(1));

    await tray.shutdown();
    expect(host.hideCount, 1);

    host.clear();
    await tray.update(
      trayState: _trayState(isStart: true),
      traffic: const Traffic(),
      read: container.read,
    );
    await tray.updateTitle(showTrayTitle: true, traffic: const Traffic());

    expect(host.callCount, 0);
  });

  test('macOS shutdown leaves the status item to the process', () async {
    final tray = AppTray.forPlatform(isMacOS: true, isWindows: false);
    await tray.update(
      trayState: _trayState(),
      traffic: const Traffic(),
      read: container.read,
    );

    await tray.shutdown();
    expect(host.hideCount, 0);

    host.clear();
    await tray.update(
      trayState: _trayState(isStart: true),
      traffic: const Traffic(),
      read: container.read,
    );

    expect(host.callCount, 0);
  });
}
