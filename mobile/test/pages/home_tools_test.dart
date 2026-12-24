import 'package:fl_clash/common/app_ports.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/pages/home.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/config/general.dart';
import 'package:fl_clash/views/navigation.dart';
import 'package:fl_clash/views/tools.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/glyph_finders.dart';
import '../helpers/mitm_fakes.dart';
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';

Finder _glyph(Glyph glyph) => find.byGlyph(glyph);

void main() {
  setUp(() {
    navigationPort = navigation;
    addTearDown(() => navigationPort = null);
  });

  testWidgets(
    'list content stays valid while resizing through the breakpoint',
    (tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final container = ProviderContainer(
        overrides: [
          noMitmCertificate,
          navigationItemsStateProvider.overrideWithValue(
            NavigationItemsState(
              value: [
                NavigationItem(
                  glyph: AppGlyphs.dashboard,
                  label: PageLabel.dashboard,
                  builder: (_) => const ToolsView(),
                ),
                NavigationItem(
                  glyph: AppGlyphs.tools,
                  label: PageLabel.tools,
                  builder: (_) => const SizedBox.shrink(),
                ),
              ],
            ),
          ),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container.read(viewSizeProvider.notifier).value = const Size(1200, 800);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(includeNavigatorKey: false, child: HomePage()),
        ),
      );
      await tester.pump();

      for (var width = 1180.0; width >= 380; width -= 20) {
        tester.view.physicalSize = Size(width, 800);
        container.read(viewSizeProvider.notifier).value = Size(width, 800);
        await tester.pump(const Duration(milliseconds: 16));
        expect(tester.takeException(), isNull, reason: 'width: $width');
      }
    },
  );

  testWidgets(
    'tools page survives widening past the breakpoint with more items',
    (tester) async {
      tester.view.physicalSize = const Size(500, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final container = ProviderContainer(
        overrides: [
          noMitmCertificate,
          navigationItemsStateProvider.overrideWithValue(
            NavigationItemsState(
              value: [
                NavigationItem(
                  glyph: AppGlyphs.dashboard,
                  label: PageLabel.dashboard,
                  builder: (_) => const SizedBox.shrink(),
                ),
                NavigationItem(
                  glyph: AppGlyphs.proxies,
                  label: PageLabel.logs,
                  modes: const [
                    NavigationItemMode.desktop,
                    NavigationItemMode.more,
                  ],
                  builder: (_) => const SizedBox.shrink(),
                ),
                NavigationItem(
                  glyph: AppGlyphs.connections,
                  label: PageLabel.requests,
                  modes: const [
                    NavigationItemMode.desktop,
                    NavigationItemMode.more,
                  ],
                  builder: (_) => const SizedBox.shrink(),
                ),
                NavigationItem(
                  glyph: AppGlyphs.tools,
                  label: PageLabel.tools,
                  builder: (_) => const ToolsView(),
                ),
              ],
            ),
          ),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container.read(viewSizeProvider.notifier).value = const Size(500, 800);
      container.read(currentPageLabelProvider.notifier).toPage(PageLabel.tools);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(includeNavigatorKey: false, child: HomePage()),
        ),
      );
      await tester.pump();
      expect(find.byType(ToolsView), findsOneWidget);
      expect(find.byType(FloatingNavigationBar), findsOneWidget);

      for (var width = 520.0; width <= 1200; width += 20) {
        tester.view.physicalSize = Size(width, 800);
        container.read(viewSizeProvider.notifier).value = Size(width, 800);
        await tester.pump(const Duration(milliseconds: 16));
        expect(tester.takeException(), isNull, reason: 'width: $width');
      }
      await tester.pump(const Duration(milliseconds: 301));
      expect(tester.takeException(), isNull);
      expect(find.byType(ToolsView), findsOneWidget);
      expect(find.byType(NavigationSidebar), findsOneWidget);
      expect(container.read(currentPageLabelProvider), PageLabel.tools);

      for (var width = 1180.0; width >= 500; width -= 20) {
        tester.view.physicalSize = Size(width, 800);
        container.read(viewSizeProvider.notifier).value = Size(width, 800);
        await tester.pump(const Duration(milliseconds: 16));
        expect(tester.takeException(), isNull, reason: 'width: $width');
      }
      await tester.pump(const Duration(milliseconds: 301));
      expect(tester.takeException(), isNull);
      expect(find.byType(ToolsView), findsOneWidget);
      expect(container.read(currentPageLabelProvider), PageLabel.tools);
    },
  );

  testWidgets(
    'desktop navigation keeps the tools route when logs are enabled',
    (tester) async {
      tester.view.physicalSize = const Size(1400, 1000);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final container = ProviderContainer(overrides: [noMitmCertificate]);
      addTearDown(container.dispose);
      globalState.container = container;
      container.read(viewSizeProvider.notifier).value = const Size(1400, 1000);
      container.read(currentPageLabelProvider.notifier).toPage(PageLabel.tools);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(includeNavigatorKey: false, child: HomePage()),
        ),
      );
      await tester.pump();

      final generalItem = find.text('General');
      await tester.scrollUntilVisible(
        generalItem,
        500,
        scrollable: find.byType(Scrollable).first,
      );
      await tester.ensureVisible(generalItem);
      await tester.pump();
      await tester.tap(generalItem);
      await tester.pumpAndSettle();
      expect(find.byType(GeneralView), findsOneWidget);

      final logItem = find.text('Logcat');
      await tester.scrollUntilVisible(
        logItem,
        500,
        scrollable: find
            .descendant(
              of: find.byType(GeneralView),
              matching: find.byType(Scrollable),
            )
            .first,
      );
      await tester.pump();
      await tester.tap(logItem);
      await tester.pumpAndSettle();

      expect(container.read(appSettingProvider).openLogs, isTrue);
      expect(find.byType(GeneralView), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  for (final animation in TabAnimation.values) {
    testWidgets('tools opens at the top with fractional safe areas during a '
        '${animation.name} tab switch and retains user scrolling', (
      tester,
    ) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.android;
      addTearDown(() => debugDefaultTargetPlatformOverride = null);
      tester.view.physicalSize = const Size(1184, 2560);
      tester.view.devicePixelRatio = 3;
      tester.view.padding = const FakeViewPadding(top: 85.2, bottom: 60);
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      addTearDown(tester.view.resetPadding);

      final container = ProviderContainer(
        overrides: [
          noMitmCertificate,
          profilesProvider.overrideWith(TestProfiles.new),
          navigationItemsStateProvider.overrideWithValue(
            NavigationItemsState(
              value: navigation
                  .getItems(openLogs: true, hasProxies: true)
                  .map(
                    (item) => item.label == PageLabel.tools
                        ? item
                        : item.copyWith(
                            builder: (_) => const SizedBox.shrink(),
                          ),
                  )
                  .toList(),
            ),
          ),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container.read(viewSizeProvider.notifier).value = const Size(
        1184 / 3,
        2560 / 3,
      );
      container
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(tabAnimation: animation));
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(includeNavigatorKey: false, child: HomePage()),
        ),
      );
      await tester.pump();

      final scrollable = find.descendant(
        of: find.byType(ToolsView),
        matching: find.byType(Scrollable),
      );
      ScrollPosition position() =>
          tester.state<ScrollableState>(scrollable).position;
      await tester.tap(_glyph(AppGlyphs.tools));
      await tester.pump();
      for (var frame = 0; frame < 40; frame++) {
        await tester.pump(const Duration(milliseconds: 16));
        if (scrollable.evaluate().isNotEmpty) {
          expect(position().pixels, 0, reason: 'frame $frame');
        }
      }
      await tester.pumpAndSettle();
      expect(scrollable, findsOneWidget);
      expect(position().pixels, 0);
      expect(position().maxScrollExtent, greaterThan(0));

      await tester.drag(find.byType(PrismListView), const Offset(0, -80));
      await tester.pumpAndSettle();
      final savedOffset = position().pixels;
      expect(savedOffset, greaterThan(0));
      await tester.tap(_glyph(AppGlyphs.dashboard));
      await tester.pumpAndSettle();
      await tester.tap(_glyph(AppGlyphs.tools));
      await tester.pumpAndSettle();

      expect(position().pixels, savedOffset);
      expect(tester.takeException(), isNull);
    });
  }
}
