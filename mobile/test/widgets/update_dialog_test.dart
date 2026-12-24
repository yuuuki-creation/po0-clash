import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:dio/dio.dart';
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/release_asset.dart';
import 'package:fl_clash/plugins/app.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:prism_ui/common_button.dart';

import '../helpers/app_paths.dart';
import '../helpers/test_app.dart';
import '../helpers/host_scaffold.dart';

class _ReleaseAdapter implements HttpClientAdapter {
  _ReleaseAdapter({required this.sums, required this.asset});

  final String sums;
  final ResponseBody Function() asset;

  @override
  Future<ResponseBody> fetch(
    RequestOptions options,
    Stream<Uint8List>? requestStream,
    Future<void>? cancelFuture,
  ) async {
    if (options.uri.path.endsWith('/${updateChecksumsName('v0.8.96')}')) {
      return ResponseBody.fromString(sums, 200);
    }
    return asset();
  }

  @override
  void close({bool force = false}) {}
}

const _runningVersion = '0.8.95';

const _payload =
    '{"schemaVersion":2,"versions":[{"version":"0.8.96","tag":"v0.8.96",'
    '"date":"2026-08-16","prerelease":false,"groups":['
    '{"type":"breaking","entries":[{"id":"af20769","text":'
    '"Re-import backups"}]},'
    '{"type":"feat","entries":[{"id":"1a2b3c4","text":'
    '"Override scripts"}]}]}]}';

const _bulletsOnly =
    '<!-- flclash:changelog:begin -->\n'
    '- Override scripts\n'
    '<!-- flclash:changelog:end -->\n';

String _bodyWith(String payload) =>
    '$_bulletsOnly\n<!-- flclash:changelog:json\n$payload\n-->\n';

class _FeedAdapter implements HttpClientAdapter {
  _FeedAdapter(this.release, {this.gate});

  final Map<String, dynamic> release;
  final Future<void>? gate;
  var requests = 0;

  @override
  Future<ResponseBody> fetch(
    RequestOptions options,
    Stream<Uint8List>? requestStream,
    Future<void>? cancelFuture,
  ) async {
    requests++;
    await gate;
    return ResponseBody.fromString(
      jsonEncode(release),
      200,
      headers: {
        Headers.contentTypeHeader: [Headers.jsonContentType],
      },
    );
  }

  @override
  void close({bool force = false}) {}
}

class _FailingAdapter implements HttpClientAdapter {
  @override
  Future<ResponseBody> fetch(
    RequestOptions options,
    Stream<Uint8List>? requestStream,
    Future<void>? cancelFuture,
  ) async => throw DioException.connectionError(
    requestOptions: options,
    reason: 'offline',
  );

  @override
  void close({bool force = false}) {}
}

/// Answers the release check with a release of this [body]; [tag] defaults to
/// one newer than the running build.
_FeedAdapter _serveRelease(
  String? body, {
  String? tag = 'v0.8.96',
  Future<void>? gate,
}) {
  final previous = request.dio.httpClientAdapter;
  final adapter = _FeedAdapter({'tag_name': ?tag, 'body': body}, gate: gate);
  request.dio.httpClientAdapter = adapter;
  addTearDown(() => request.dio.httpClientAdapter = previous);
  return adapter;
}

Future<UpdateCheckOutcome> checkUpdate(
  ProviderContainer container, {
  bool user = false,
}) => container.read(updateActionProvider.notifier).checkUpdate(user: user);

Future<ProviderContainer> pumpApp(
  WidgetTester tester, {
  Locale? locale,
  bool remote = false,
}) async {
  final container = ProviderContainer();
  addTearDown(container.dispose);
  globalState.container = container;
  // appSettingProvider is autoDispose; in the app `configProvider` keeps it
  // alive, so the test has to hold a listener or edits are dropped.
  container.listen(appSettingProvider, (_, _) {}, fireImmediately: true);
  container
      .read(viewSizeProvider.notifier)
      .update((_) => const Size(1200, 800));

  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: TestApp(
        locale: locale,
        remoteFocus: remote,
        child: const HostScaffold(body: SizedBox.shrink()),
      ),
    ),
  );
  await tester.pump();
  return container;
}

String? focusedButtonLabel() {
  final button = FocusManager.instance.primaryFocus?.context
      ?.findAncestorWidgetOfExactType<TextButton>();
  if (button == null) return null;
  final label = find.descendant(
    of: find.byWidget(button),
    matching: find.byType(Text),
  );
  return (label.evaluate().single.widget as Text).data;
}

/// The dialog blocks until the user answers, so tests must close it before
/// awaiting the call that opened it.
Future<void> tapCancel(WidgetTester tester) async {
  await tester.tap(find.byType(TextButton).first);
  await tester.pumpAndSettle();
}

void main() {
  setUpAll(() {
    globalState.packageInfo = PackageInfo(
      appName: 'FlClash',
      packageName: 'com.follow.clash',
      version: _runningVersion,
      buildNumber: '1',
    );
  });

  testWidgets('renders the grouped notes carried by the release', (
    tester,
  ) async {
    final container = await pumpApp(tester);

    _serveRelease(_bodyWith(_payload));
    final shown = checkUpdate(container);
    await tester.pumpAndSettle();

    expect(find.textContaining('v0.8.96'), findsOneWidget);
    expect(find.textContaining('Re-import backups'), findsOneWidget);
    expect(find.textContaining('Override scripts'), findsOneWidget);
    expect(find.textContaining('Breaking changes'), findsOneWidget);

    await tapCancel(tester);
    await shown;
  });

  testWidgets('localizes the group titles but not the entries', (tester) async {
    final container = await pumpApp(tester, locale: const Locale('zh', 'CN'));

    _serveRelease(_bodyWith(_payload));
    final shown = checkUpdate(container);
    await tester.pumpAndSettle();

    // Entry copy comes from the release payload and is English only; the group
    // headings still follow the app locale.
    expect(find.textContaining('新功能'), findsOneWidget);
    expect(find.textContaining('Override scripts'), findsOneWidget);

    await tapCancel(tester);
    await shown;
  });

  testWidgets('falls back to the bullets of a release without a payload', (
    tester,
  ) async {
    final container = await pumpApp(tester);

    _serveRelease(_bulletsOnly);
    final shown = checkUpdate(container);
    await tester.pumpAndSettle();

    expect(find.textContaining('- Override scripts'), findsOneWidget);

    await tapCancel(tester);
    await shown;
  });

  testWidgets('stops reminding when an automatic check is dismissed', (
    tester,
  ) async {
    final container = await pumpApp(tester);

    _serveRelease(_bodyWith(_payload));
    final shown = checkUpdate(container);
    await tester.pumpAndSettle();
    await tapCancel(tester);
    await shown;

    expect(container.read(appSettingProvider).autoCheckUpdate, isFalse);
  });

  testWidgets('on a remote, the automatic prompt opens on its confirm action', (
    tester,
  ) async {
    final resolve = resolveSelfUpdateAsset;
    resolveSelfUpdateAsset = () => null;
    addTearDown(() => resolveSelfUpdateAsset = resolve);
    // English labels stack in the test font, which puts confirm first anyway.
    final container = await pumpApp(
      tester,
      locale: const Locale('zh', 'CN'),
      remote: true,
    );

    _serveRelease(_bulletsOnly);
    final shown = checkUpdate(container);
    await tester.pumpAndSettle();

    expect(focusedButtonLabel(), currentAppLocalizations.goDownload);

    await tapCancel(tester);
    await shown;
  });

  group('the update check', () {
    const title = 'New version found';
    const noLongerRemind = "Don't remind me again";

    UpdateState stateOf(ProviderContainer container) =>
        container.read(appUpdateStateProvider);

    testWidgets('moves from checking to prompted and back to idle', (
      tester,
    ) async {
      final container = await pumpApp(tester);
      final gate = Completer<void>();
      final feed = _serveRelease(_bulletsOnly, gate: gate.future);

      final shown = checkUpdate(container);

      expect(stateOf(container), isA<UpdateChecking>());

      gate.complete();
      await tester.pumpAndSettle();

      expect(stateOf(container), isA<UpdatePrompted>());
      expect(find.text(title), findsOneWidget);
      expect(
        await checkUpdate(container, user: true),
        UpdateCheckOutcome.settled,
      );
      expect(feed.requests, 1);

      await tapCancel(tester);
      await shown;

      expect(stateOf(container), isA<UpdateIdle>());
    });

    testWidgets('serves checks that overlap with one request and one prompt', (
      tester,
    ) async {
      final container = await pumpApp(tester);
      final gate = Completer<void>();
      final feed = _serveRelease(_bulletsOnly, gate: gate.future);

      final automatic = checkUpdate(container);
      final manual = checkUpdate(container, user: true);
      final again = checkUpdate(container, user: true);
      gate.complete();
      await tester.pumpAndSettle();

      expect(feed.requests, 1);
      expect(find.text(title), findsOneWidget);
      var answered = false;
      unawaited(again.then((_) => answered = true));
      await tester.pump();
      expect(answered, isTrue, reason: 'a second ask has nothing to wait for');

      await tapCancel(tester);
      expect(await automatic, UpdateCheckOutcome.settled);
      expect(await manual, UpdateCheckOutcome.settled);
    });

    testWidgets('prompts as the person asked when they join an automatic one', (
      tester,
    ) async {
      final container = await pumpApp(tester);
      final gate = Completer<void>();
      _serveRelease(_bulletsOnly, gate: gate.future);

      final shown = checkUpdate(container);
      unawaited(checkUpdate(container, user: true));
      gate.complete();
      await tester.pumpAndSettle();

      expect(find.text(title), findsOneWidget);
      expect(find.text(noLongerRemind), findsNothing);

      await tapCancel(tester);
      await shown;
      expect(container.read(appSettingProvider).autoCheckUpdate, isTrue);
    });

    testWidgets('prompts again for a check made after the prompt closed', (
      tester,
    ) async {
      final container = await pumpApp(tester);
      _serveRelease(_bulletsOnly);

      final first = checkUpdate(container, user: true);
      await tester.pumpAndSettle();
      await tapCancel(tester);
      await first;
      final second = checkUpdate(container, user: true);
      await tester.pumpAndSettle();

      expect(find.text(title), findsOneWidget);

      await tapCancel(tester);
      await second;
    });

    testWidgets('leaves the network alone when automatic checks are off', (
      tester,
    ) async {
      final container = await pumpApp(tester);
      container
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(autoCheckUpdate: false));
      final feed = _serveRelease(_bulletsOnly);

      expect(await checkUpdate(container), UpdateCheckOutcome.settled);
      await tester.pumpAndSettle();

      expect(feed.requests, 0);
      expect(find.text(title), findsNothing);
      expect(stateOf(container), isA<UpdateIdle>());
    });

    for (final download in <UpdateDownload>[
      const UpdateDownloading('v0.8.96'),
      const UpdateReady('v0.8.96', '/tmp/update'),
    ]) {
      testWidgets('shows a person the ${download.runtimeType} instead', (
        tester,
      ) async {
        final container = await pumpApp(tester);
        container.read(appUpdateStateProvider.notifier).value = download;
        final feed = _serveRelease(_bulletsOnly);

        expect(
          await checkUpdate(container, user: true),
          UpdateCheckOutcome.downloading,
        );
        expect(await checkUpdate(container), UpdateCheckOutcome.settled);
        await tester.pumpAndSettle();

        expect(feed.requests, 0);
        expect(find.text(title), findsNothing);
        expect(stateOf(container), same(download));
      });
    }
  });

  group('a build that updates itself', () {
    const asset = 'FlClash-0.8.96-android-arm64.apk';
    final package = utf8.encode('package');
    final digest = sha256.convert(package).toString();
    late Directory home;
    late SelfUpdateAsset? Function() resolveAsset;
    late HttpClientAdapter adapter;
    late Future<bool> Function(Uri) launch;
    late List<Uri> launched;

    setUp(() async {
      home = await Directory.systemTemp.createTemp('self_update');
      await useAppPaths(home);
      resolveAsset = resolveSelfUpdateAsset;
      adapter = request.releaseDio.httpClientAdapter;
      launch = launchReleasePage;
      launched = [];
      launchReleasePage = (uri) async {
        launched.add(uri);
        return true;
      };
      resolveSelfUpdateAsset = () => (
        os: ReleaseOs.android,
        arch: ReleaseArch.arm64,
        form: null,
        extension: 'apk',
      );
    });

    tearDown(() async {
      resolveSelfUpdateAsset = resolveAsset;
      request.releaseDio.httpClientAdapter = adapter;
      launchReleasePage = launch;
      await home.delete(recursive: true);
    });

    /// Downloading touches the disk and an isolate, which only make progress
    /// outside the fake-async zone.
    Future<void> settleUntil(WidgetTester tester, bool Function() done) async {
      for (var i = 0; i < 50 && !done(); i++) {
        await tester.runAsync(
          () => Future<void>.delayed(const Duration(milliseconds: 20)),
        );
        await tester.pump(const Duration(milliseconds: 100));
      }
    }

    bool shows(String text) => find.text(text).evaluate().isNotEmpty;

    Future<ProviderContainer> startUpdate(WidgetTester tester) async {
      final container = await pumpApp(tester);
      _serveRelease(_bulletsOnly);
      final shown = checkUpdate(container, user: true);
      await tester.pumpAndSettle();
      await tester.tap(find.widgetWithText(TextButton, 'Update'));
      await tester.pump();
      await shown;
      return container;
    }

    testWidgets('reports a file that fails its check', (tester) async {
      request.releaseDio.httpClientAdapter = _ReleaseAdapter(
        sums: '$digest  $asset\n',
        asset: () => ResponseBody.fromBytes(utf8.encode('tampered'), 200),
      );

      final container = await startUpdate(tester);
      expect(container.read(appUpdateStateProvider), isA<UpdateDownloading>());
      await settleUntil(tester, () => shows('Update failed'));
      await tester.pumpAndSettle();

      expect(
        find.text('The downloaded update could not be verified.'),
        findsOneWidget,
      );
      expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
      expect(File('${home.path}/update/$asset').existsSync(), isFalse);

      await tapCancel(tester);
    });

    testWidgets('opens the release page for a file the release lacks', (
      tester,
    ) async {
      request.releaseDio.httpClientAdapter = _ReleaseAdapter(
        sums: '$digest  FlClash-0.8.96-android-armv7.apk\n',
        asset: () => ResponseBody.fromBytes(package, 200),
      );

      final printed = <String>[];
      final previousPrint = debugPrint;
      debugPrint = (message, {wrapWidth}) => printed.add(message ?? '');
      addTearDown(() => debugPrint = previousPrint);

      final container = await startUpdate(tester);
      await settleUntil(tester, () => launched.isNotEmpty);
      await tester.pump();

      expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
      expect(launched, [
        Uri.parse('https://github.com/$repository/releases/tag/v0.8.96'),
      ]);
      expect(
        printed,
        contains(
          '[APP] banner: The update file is not in the release. '
          'Download it from the release page.',
        ),
      );
      expect(shows('Update failed'), isFalse);
      await tester.pump(const Duration(seconds: 10));
    });

    testWidgets('downloads without blocking and waits to install', (
      tester,
    ) async {
      request.releaseDio.httpClientAdapter = _ReleaseAdapter(
        sums: '$digest  $asset\n',
        asset: () => ResponseBody.fromBytes(package, 200),
      );

      final container = await startUpdate(tester);
      expect(find.byType(ModalRoute), findsNothing);
      await settleUntil(
        tester,
        () => container.read(appUpdateStateProvider) is UpdateReady,
      );

      final ready = container.read(appUpdateStateProvider) as UpdateReady;
      expect(ready.tag, 'v0.8.96');
      expect(File(ready.path).readAsBytesSync(), package);
      expect(shows('Update failed'), isFalse);

      await tester.runAsync(
        container.read(updateActionProvider.notifier).discard,
      );
      expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
      expect(File(ready.path).existsSync(), isFalse);
      await tester.pump(const Duration(seconds: 10));
    });

    group('installing the APK', () {
      const channel = MethodChannel('$packageName/app');
      const title = 'Permission needed';
      late App? Function() resolveInstaller;
      late List<String> calls;
      late bool allowed;
      late bool settingsOpen;
      late int status;
      Completer<int>? session;
      String? throwing;

      setUp(() {
        calls = [];
        session = null;
        throwing = null;
        allowed = true;
        settingsOpen = true;
        status = 0;
        resolveInstaller = resolveApkInstaller;
        resolveApkInstaller = App.new;
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(channel, (call) async {
              calls.add(call.method);
              if (call.method == throwing) {
                throw PlatformException(code: 'PLATFORM_ERROR');
              }
              return switch (call.method) {
                'canRequestPackageInstalls' => allowed,
                'openInstallPermissionSettings' => settingsOpen,
                'installPackage' => await session?.future ?? status,
                _ => null,
              };
            });
      });

      tearDown(() {
        resolveApkInstaller = resolveInstaller;
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(channel, null);
      });

      Future<(ProviderContainer, UpdateReady)> downloaded(
        WidgetTester tester, {
        Locale? locale,
        bool remote = false,
      }) async {
        final container = await pumpApp(tester, locale: locale, remote: remote);
        final file = File('${home.path}/update/$asset')
          ..createSync(recursive: true)
          ..writeAsBytesSync(package);
        final ready = UpdateReady('v0.8.96', file.path);
        container.read(appUpdateStateProvider.notifier).value = ready;
        return (container, ready);
      }

      Future<void> install(
        WidgetTester tester,
        ProviderContainer container,
        bool Function() until,
      ) async {
        unawaited(container.read(updateActionProvider.notifier).install());
        await settleUntil(tester, until);
        await tester.pumpAndSettle();
      }

      testWidgets('asks for the permission before opening a session', (
        tester,
      ) async {
        allowed = false;
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => shows(title));

        expect(find.text(title), findsOneWidget);
        expect(calls, isNot(contains('installPackage')));
        expect(calls, isNot(contains('openInstallPermissionSettings')));

        await tester.tap(find.widgetWithText(TextButton, 'Open settings'));
        await tester.pumpAndSettle();

        expect(calls, contains('openInstallPermissionSettings'));
        expect(calls, isNot(contains('installPackage')));
        expect(container.read(appUpdateStateProvider), same(ready));
        expect(File(ready.path).existsSync(), isTrue);
      });

      testWidgets('a declined prompt changes nothing', (tester) async {
        allowed = false;
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => shows(title));

        await tapCancel(tester);

        expect(calls, isNot(contains('openInstallPermissionSettings')));
        expect(calls, isNot(contains('installPackage')));
        expect(container.read(appUpdateStateProvider), same(ready));
        expect(File(ready.path).existsSync(), isTrue);
      });

      testWidgets('settings that do not open offer the release page', (
        tester,
      ) async {
        allowed = false;
        settingsOpen = false;
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => shows(title));

        await tester.tap(find.widgetWithText(TextButton, 'Open settings'));
        await tester.pumpAndSettle();

        expect(find.text('Update failed'), findsOneWidget);
        expect(container.read(appUpdateStateProvider), same(ready));
        expect(File(ready.path).existsSync(), isTrue);
        await tapCancel(tester);
      });

      testWidgets('on a remote, both prompts open on their confirm action', (
        tester,
      ) async {
        allowed = false;
        settingsOpen = false;
        final (container, _) = await downloaded(
          tester,
          locale: const Locale('zh', 'CN'),
          remote: true,
        );
        final l = currentAppLocalizations;
        await install(
          tester,
          container,
          () => shows(l.updateInstallPermissionRequired),
        );

        expect(focusedButtonLabel(), l.openSettings);

        await tester.sendKeyEvent(LogicalKeyboardKey.select);
        await tester.pumpAndSettle();

        expect(calls, contains('openInstallPermissionSettings'));
        expect(find.text(l.updateFailed), findsOneWidget);
        expect(focusedButtonLabel(), l.goDownload);
        await tapCancel(tester);
      });

      testWidgets('an aborted session keeps the package ready to install', (
        tester,
      ) async {
        status = 3;
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => false);

        expect(calls, contains('installPackage'));
        expect(container.read(appUpdateStateProvider), same(ready));
        expect(File(ready.path).existsSync(), isTrue);
        expect(shows('Update failed'), isFalse);
      });

      testWidgets('a failed session drops the package and says so', (
        tester,
      ) async {
        status = 1;
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => shows('Update failed'));

        expect(find.text('Update failed'), findsOneWidget);
        expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
        expect(File(ready.path).existsSync(), isFalse);
        await tapCancel(tester);
      });

      Future<(ProviderContainer, UpdateReady)> installing(
        WidgetTester tester,
      ) async {
        session = Completer<int>();
        final (container, ready) = await downloaded(tester);
        unawaited(container.read(updateActionProvider.notifier).install());
        await settleUntil(tester, () => calls.contains('installPackage'));
        expect(calls, contains('installPackage'));
        return (container, ready);
      }

      Future<void> abort(WidgetTester tester) async {
        session!.complete(3);
        await settleUntil(tester, () => false);
      }

      for (final user in [true, false]) {
        final kind = user ? 'a manual' : 'an automatic';
        testWidgets('$kind check during the session cannot take the package', (
          tester,
        ) async {
          final (container, ready) = await installing(tester);
          final gate = Completer<void>();
          final feed = _serveRelease(
            _bulletsOnly,
            tag: 'v$_runningVersion',
            gate: gate.future,
          );

          final check = checkUpdate(container, user: user);
          await tester.pump();
          await abort(tester);
          gate.complete();
          await tester.pumpAndSettle();
          await check;

          expect(feed.requests, 0);
          expect(container.read(appUpdateStateProvider), same(ready));
          expect(File(ready.path).existsSync(), isTrue);
        });
      }

      testWidgets('a download test during the session does not start', (
        tester,
      ) async {
        final (container, ready) = await installing(tester);
        final feed = _serveRelease(_bulletsOnly, tag: null);

        unawaited(container.read(updateActionProvider.notifier).testDownload());
        await tester.pumpAndSettle();

        expect(feed.requests, 0);
        await abort(tester);
        expect(container.read(appUpdateStateProvider), same(ready));
      });

      testWidgets('a discard during the session leaves the package', (
        tester,
      ) async {
        final (container, ready) = await installing(tester);

        await tester.runAsync(
          container.read(updateActionProvider.notifier).discard,
        );

        expect(File(ready.path).existsSync(), isTrue);
        await abort(tester);
        expect(container.read(appUpdateStateProvider), same(ready));
      });

      testWidgets('a second install during the session opens nothing', (
        tester,
      ) async {
        final (container, ready) = await installing(tester);

        unawaited(container.read(updateActionProvider.notifier).install());
        await settleUntil(tester, () => false);

        expect(calls.where((call) => call == 'installPackage'), hasLength(1));
        await abort(tester);
        expect(container.read(appUpdateStateProvider), same(ready));
      });

      testWidgets('a discard during the permission prompt leaves the package', (
        tester,
      ) async {
        allowed = false;
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => shows(title));

        await tester.runAsync(
          container.read(updateActionProvider.notifier).discard,
        );

        expect(File(ready.path).existsSync(), isTrue);
        await tapCancel(tester);
        expect(container.read(appUpdateStateProvider), same(ready));
      });

      testWidgets('a second install during the permission prompt asks once', (
        tester,
      ) async {
        allowed = false;
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => shows(title));

        unawaited(container.read(updateActionProvider.notifier).install());
        await tester.pumpAndSettle();

        expect(
          calls.where((call) => call == 'canRequestPackageInstalls'),
          hasLength(1),
        );
        expect(find.text(title), findsOneWidget);
        await tapCancel(tester);
        expect(container.read(appUpdateStateProvider), same(ready));
      });

      for (final (name, code) in [('finished', 0), ('failed', 1)]) {
        testWidgets('a $name session drops the package before it lets go', (
          tester,
        ) async {
          status = code;
          final (container, ready) = await downloaded(tester);
          bool? presentAtIdle;
          container.listen(appUpdateStateProvider, (_, next) {
            if (next is UpdateIdle) {
              presentAtIdle ??= File(ready.path).existsSync();
            }
          });

          await install(tester, container, () => presentAtIdle != null);

          expect(presentAtIdle, isFalse);
          if (code != 0) await tapCancel(tester);
        });
      }

      testWidgets('a session that throws drops the package and says so', (
        tester,
      ) async {
        throwing = 'installPackage';
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => shows('Update failed'));

        expect(find.text('Update failed'), findsOneWidget);
        expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
        expect(File(ready.path).existsSync(), isFalse);
        await tapCancel(tester);
      });

      testWidgets('a permission query that throws keeps the package', (
        tester,
      ) async {
        throwing = 'canRequestPackageInstalls';
        final (container, ready) = await downloaded(tester);
        await install(tester, container, () => shows('Update failed'));

        expect(find.text('Update failed'), findsOneWidget);
        expect(calls, isNot(contains('installPackage')));
        expect(container.read(appUpdateStateProvider), same(ready));
        expect(File(ready.path).existsSync(), isTrue);
        await tapCancel(tester);
      });
    });

    testWidgets('cancelling the download reports nothing', (tester) async {
      final partial = '${home.path}/update/$asset';
      final body = StreamController<Uint8List>();
      addTearDown(body.close);
      request.releaseDio.httpClientAdapter = _ReleaseAdapter(
        sums: '$digest  $asset\n',
        asset: () => ResponseBody(body.stream, 200),
      );

      final container = await startUpdate(tester);
      await settleUntil(tester, () => File(partial).existsSync());
      container.read(updateActionProvider.notifier).cancelDownload();
      await settleUntil(
        tester,
        () => container.read(appUpdateStateProvider) is UpdateIdle,
      );
      await tester.pumpAndSettle();

      expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
      expect(shows('Update failed'), isFalse);
    });
  });

  testWidgets(
    'a manual check of a current build says so and keeps the setting',
    (tester) async {
      final container = await pumpApp(tester);
      _serveRelease(_bulletsOnly, tag: 'v$_runningVersion');

      final shown = checkUpdate(container, user: true);
      await tester.pumpAndSettle();

      expect(find.text('Check for updates'), findsOneWidget);
      expect(find.text('The app is already up to date'), findsOneWidget);

      await tapCancel(tester);
      await shown;
      expect(container.read(appSettingProvider).autoCheckUpdate, isTrue);
      expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
    },
  );

  testWidgets('a download test of a release without a tag settles', (
    tester,
  ) async {
    final container = await pumpApp(tester);
    final resolve = resolveSelfUpdateAsset;
    resolveSelfUpdateAsset = () => (
      os: ReleaseOs.android,
      arch: ReleaseArch.arm64,
      form: null,
      extension: 'apk',
    );
    addTearDown(() => resolveSelfUpdateAsset = resolve);
    _serveRelease(_bulletsOnly, tag: null);

    final test = container.read(updateActionProvider.notifier).testDownload();
    await tester.pumpAndSettle();
    await tapCancel(tester);
    await test;

    expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
    final feed = _serveRelease(_bulletsOnly);
    final shown = checkUpdate(container, user: true);
    await tester.pumpAndSettle();
    expect(feed.requests, 1);
    await tapCancel(tester);
    await shown;
  });

  testWidgets('a failed manual check reports the failure and settles', (
    tester,
  ) async {
    final container = await pumpApp(tester);
    final previous = request.dio.httpClientAdapter;
    request.dio.httpClientAdapter = _FailingAdapter();
    addTearDown(() => request.dio.httpClientAdapter = previous);

    final shown = checkUpdate(container, user: true);
    await tester.pumpAndSettle();

    expect(find.text('Check for updates'), findsOneWidget);

    await tapCancel(tester);
    await shown;
    expect(container.read(appUpdateStateProvider), isA<UpdateIdle>());
  });
}
