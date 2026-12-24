import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/main.dart';
import 'package:fl_clash/pages/error.dart';
import 'package:fl_clash/pages/home.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/dashboard/dashboard.dart';
import 'package:fl_clash/views/navigation.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'helpers/core_mocks.dart';
import 'helpers/test_app.dart';
import 'helpers/test_profiles.dart';

void main() {
  test('a startup failure is logged with its stack trace', () {
    final printed = <String>[];
    final original = debugPrint;
    debugPrint = (message, {wrapWidth}) => printed.add(message ?? '');
    addTearDown(() => debugPrint = original);
    final error = StateError('boot failed');
    final stack = StackTrace.fromString(
      '#0 boot (package:fl_clash/main.dart:1)',
    );

    final app = initFailureApp(error, stack);

    expect(app, isA<InitErrorApp>().having((app) => app.error, 'error', error));
    expect(printed, [
      allOf(
        startsWith('[APP] Startup failed: $error'),
        contains('package:fl_clash/main.dart:1'),
      ),
    ]);
  });

  testWidgets(
    'buildAppRoot seeds viewSize on mobile and leaves desktop to ThemeManager',
    (tester) async {
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      addTearDown(() => debugDefaultTargetPlatformOverride = null);
      navigationPort = navigation;
      addTearDown(() => navigationPort = null);

      tester.view.physicalSize = const Size(2400, 1600);
      tester.view.devicePixelRatio = 2;

      for (final desktop in const [
        TargetPlatform.windows,
        TargetPlatform.macOS,
        TargetPlatform.linux,
      ]) {
        debugDefaultTargetPlatformOverride = desktop;
        final desktopContainer = ProviderContainer();
        addTearDown(desktopContainer.dispose);
        buildAppRoot(desktopContainer);
        expect(
          desktopContainer.read(viewSizeProvider),
          Size.zero,
          reason: desktop.name,
        );
      }

      debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
      final iosContainer = ProviderContainer();
      addTearDown(iosContainer.dispose);
      buildAppRoot(iosContainer);
      expect(iosContainer.read(viewSizeProvider), const Size(1200, 800));

      debugDefaultTargetPlatformOverride = TargetPlatform.android;
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(coreMocks().controller),
          profilesProvider.overrideWith(TestProfiles.new),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;

      final root = buildAppRoot(container);
      expect(root, isA<UncontrolledProviderScope>());
      expect(container.read(viewSizeProvider), const Size(1200, 800));

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(child: HomePage()),
        ),
      );
      expect(find.byType(DashboardView), findsOneWidget);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump(const Duration(seconds: 2));

      tester.view.physicalSize = Size.zero;
      final emptyContainer = ProviderContainer();
      addTearDown(emptyContainer.dispose);
      buildAppRoot(emptyContainer);
      expect(emptyContainer.read(viewSizeProvider), Size.zero);
    },
  );
}
