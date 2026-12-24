import 'dart:async';
import 'dart:io';

import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/pages/error.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:flutter/foundation.dart'
    show TargetPlatform, defaultTargetPlatform;
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:native/native.dart';
import 'package:shared_preferences_platform_interface/shared_preferences_platform_interface.dart';

import 'application.dart';
import 'bootstrap.dart';
import 'plugins/app.dart';
import 'providers/app_data.dart';
import 'common/common.dart';
import 'common/preferences_store.dart';
import 'common/window.dart';
import 'manager/held_escape_guard.dart';
import 'providers/http.dart';
import 'state.dart';

void main() {
  runZonedGuarded(
    () async {
      WidgetsFlutterBinding.ensureInitialized();
      if (Platform.isWindows || Platform.isLinux) {
        SharedPreferencesStorePlatform.instance = AtomicFilePreferencesStore(
          appPath.sharedPreferencesPath,
        );
      }
      FlutterError.onError = (details) {
        Future.microtask(() {
          commonPrint.log(
            'exception: ${details.exception} stack: ${details.stack}',
            logLevel: LogLevel.warning,
          );
        });
      };
      try {
        await RustLib.init();
        final version = await system.init(() => app!.getDeviceInfo());
        final container = await bootstrap.init(version);
        await FlClashHttpOverrides.trustCoreRoots();
        HttpOverrides.global = FlClashHttpOverrides(container);
        request.attach(
          proxyFor: (uri) => FlClashHttpOverrides.findProxyFor(container, uri),
          userAgent: () => globalState.ua,
        );
        runApp(guardedRoot(buildAppRoot(container)));
      } catch (e, s) {
        runApp(guardedRoot(initFailureApp(e, s)));
        unawaited(window?.showInitFailure(onExit: _exitAfterInitFailure));
      }
    },
    (error, stack) {
      FlutterError.reportError(
        FlutterErrorDetails(exception: error, stack: stack),
      );
    },
  );
}

@visibleForTesting
Widget guardedRoot(Widget app) => HeldEscapeGuard(child: app);

@visibleForTesting
Widget buildAppRoot(ProviderContainer container) {
  if (defaultTargetPlatform == TargetPlatform.android ||
      defaultTargetPlatform == TargetPlatform.iOS) {
    final dispatcher = WidgetsBinding.instance.platformDispatcher;
    final view = dispatcher.implicitView ?? dispatcher.views.firstOrNull;
    if (view != null &&
        view.devicePixelRatio > 0 &&
        !view.physicalSize.isEmpty) {
      container.read(viewSizeProvider.notifier).value =
          view.physicalSize / view.devicePixelRatio;
    }
  }
  return UncontrolledProviderScope(
    container: container,
    child: const Application(),
  );
}

@visibleForTesting
Widget initFailureApp(Object error, StackTrace stack) {
  commonPrint.log('Startup failed: $error\n$stack', logLevel: LogLevel.error);
  return InitErrorApp(
    error: error,
    stack: stack,
    onClearData: clearAppData,
    onExit: _exitAfterInitFailure,
  );
}

Future<void> _exitAfterInitFailure() async {
  await system.exit();
  window?.forceExit();
}
