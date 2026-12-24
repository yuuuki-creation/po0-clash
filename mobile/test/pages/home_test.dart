import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:code_forge/code_forge.dart';
import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/common/app_ports.dart';
import 'package:fl_clash/common/path.dart';
import 'package:fl_clash/core/api/dto.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/nested_form_sheet.dart';
import 'package:fl_clash/features/form/quick_edit.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/manager/app_manager.dart';
import 'package:fl_clash/manager/hotkey_manager.dart';
import 'package:fl_clash/manager/theme_manager.dart';
import 'package:fl_clash/manager/window_manager.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/pages/home.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/dashboard/dashboard.dart';
import 'package:fl_clash/views/navigation.dart';
import 'package:fl_clash/views/profiles/edit.dart';
import 'package:fl_clash/views/tools.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart' show when;
import 'package:riverpod/misc.dart' show Override;

import '../helpers/app_paths.dart';
import '../helpers/core_mocks.dart';
import '../helpers/fake_desktop_window.dart';
import '../helpers/glyph_finders.dart';
import '../helpers/host_scaffold.dart';
import '../helpers/mitm_fakes.dart';
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';
import '../plugins/code_forge/support.dart';

Finder _glyph(Glyph glyph) => find.byGlyph(glyph);

void main() {
  setUp(() {
    navigationPort = navigation;
    addTearDown(() => navigationPort = null);
  });

  testWidgets('initial desktop layout does not animate mobile navigation out', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => const SizedBox.shrink(),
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
    expect(container.read(viewSizeProvider), Size.zero);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const _ThemeManagedTestApp(),
      ),
    );

    expect(globalState.navigatorKey.currentContext, isNotNull);
    expect(container.read(viewSizeProvider), const Size(1200, 800));
    expect(find.byType(FloatingNavigationBar), findsNothing);

    await tester.pump();

    expect(find.byType(NavigationSidebar), findsOneWidget);
    expect(find.byType(FloatingNavigationBar), findsNothing);

    await tester.pump(const Duration(milliseconds: 150));

    expect(find.byType(FloatingNavigationBar), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the frame before the view size is known paints the page', (
    tester,
  ) async {
    final container = ProviderContainer();
    addTearDown(container.dispose);
    globalState.container = container;

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const _ThemeManagedTestApp(),
      ),
    );

    final home = find.byType(HomePage);
    final fill = tester.widget<ColoredBox>(
      find.descendant(of: home, matching: find.byType(ColoredBox)).first,
    );
    expect(
      fill.color,
      SurfaceLevel.page.colorOf(tester.element(home).colorScheme),
    );
  });

  testWidgets(
    'screen-size transition preserves current content and animates navigation',
    (tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final container = ProviderContainer(
        overrides: [
          navigationItemsStateProvider.overrideWithValue(
            NavigationItemsState(
              value: [
                NavigationItem(
                  glyph: AppGlyphs.dashboard,
                  label: PageLabel.dashboard,
                  builder: (_) => const _StatefulContent(),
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

      final sidebarBackground = find.descendant(
        of: find.byType(AppSidebarContainer),
        matching: find.byWidgetPredicate(
          (widget) => widget is Container && widget.child is Row,
        ),
      );
      final sidebarContainer = tester.widget<Container>(
        sidebarBackground.first,
      );
      final colorScheme = Theme.of(
        tester.element(find.byType(AppSidebarContainer)),
      ).colorScheme;
      expect(sidebarContainer.color, SurfaceLevel.page.colorOf(colorScheme));
      final sidebarSurface = tester.widget<Surface>(
        find
            .ancestor(
              of: find.byType(NavigationSidebar),
              matching: find.byType(Surface),
            )
            .first,
      );
      expect(sidebarSurface.color, colorScheme.chromeSurface);
      expect(sidebarSurface.color, isNot(sidebarContainer.color));
      expect(
        (sidebarSurface.shape! as BorderDirectional).end,
        Divider.createBorderSide(
          tester.element(find.byType(NavigationSidebar)),
        ),
      );

      await tester.tap(find.text('count: 0'));
      await tester.pump();
      expect(find.text('count: 1'), findsOneWidget);
      expect(find.byType(NavigationSidebar), findsOneWidget);
      expect(find.byType(FloatingNavigationBar), findsNothing);

      for (var width = 1180.0; width >= 500; width -= 20) {
        tester.view.physicalSize = Size(width, 800);
        container.read(viewSizeProvider.notifier).value = Size(width, 800);
        await tester.pump(const Duration(milliseconds: 16));
        expect(tester.takeException(), isNull, reason: 'width: $width');
      }

      expect(find.text('count: 1'), findsOneWidget);
      expect(find.byType(NavigationSidebar), findsOneWidget);
      expect(find.byType(FloatingNavigationBar), findsOneWidget);
      await tester.pump(const Duration(milliseconds: 150));
      expect(tester.takeException(), isNull);

      final outgoingTools = find.descendant(
        of: find.byType(NavigationSidebar),
        matching: _glyph(AppGlyphs.tools),
      );
      await tester.tap(outgoingTools, warnIfMissed: false);
      await tester.pump();
      expect(container.read(currentPageLabelProvider), PageLabel.dashboard);

      await tester.pump(const Duration(milliseconds: 301));
      expect(find.byType(NavigationSidebar), findsNothing);
      expect(find.byType(FloatingNavigationBar), findsOneWidget);

      tester.view.physicalSize = const Size(1200, 800);
      container.read(viewSizeProvider.notifier).value = const Size(1200, 800);
      await tester.pump();

      expect(find.text('count: 1'), findsOneWidget);
      expect(find.byType(NavigationSidebar), findsOneWidget);
      expect(find.byType(FloatingNavigationBar), findsOneWidget);

      await tester.pump(const Duration(milliseconds: 301));
      expect(find.byType(NavigationSidebar), findsOneWidget);
      expect(find.byType(FloatingNavigationBar), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('the sidebar widens in place only at desktop width', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => const SizedBox.shrink(),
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
    await tester.pump(const Duration(milliseconds: 300));
    final sidebar = find.byType(NavigationSidebar);
    expect(tester.getSize(sidebar).width, 220);

    await tester.tap(find.byTooltip('Collapse'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(container.read(appSettingProvider).sidebarExpanded, isFalse);
    expect(tester.getSize(sidebar).width, 48);

    await tester.tap(find.byTooltip('Expand'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(tester.getSize(sidebar).width, 220);

    tester.view.physicalSize = const Size(800, 800);
    container.read(viewSizeProvider.notifier).value = const Size(800, 800);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(tester.getSize(sidebar).width, 48);

    await tester.tap(find.byTooltip('Expand'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    expect(tester.getSize(sidebar).width, 48);
    expect(find.text('Tools'), findsNWidgets(2));
    expect(container.read(appSettingProvider).sidebarExpanded, isTrue);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'profile trailing controls stay valid while a maximized window restores',
    (tester) async {
      FakeDesktopWindow().install();
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final profile = Profile.normal();
      final container = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => _HomeTestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          versionProvider.overrideWithBuild((_, _) => 15),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container
          .read(currentPageLabelProvider.notifier)
          .toPage(PageLabel.profiles);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(
            includeNavigatorKey: false,
            child: ThemeManager(
              child: WindowHeaderContainer(child: HomePage()),
            ),
          ),
        ),
      );
      await tester.pump();
      await tester.pump();
      expect(tester.takeException(), isNull);

      tester.view.physicalSize = const Size(380, 900);
      await tester.pump(const Duration(milliseconds: 16));
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'desktop navigation keeps arrow traversal after keyboard page changes',
    (tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final container = ProviderContainer(
        overrides: [
          navigationItemsStateProvider.overrideWithValue(
            NavigationItemsState(
              value: [
                NavigationItem(
                  glyph: AppGlyphs.dashboard,
                  label: PageLabel.dashboard,
                  builder: (_) => Align(
                    alignment: Alignment.topLeft,
                    child: IconButton(
                      onPressed: () {},
                      icon: const SizedBox.square(dimension: 24),
                    ),
                  ),
                ),
                NavigationItem(
                  glyph: AppGlyphs.proxies,
                  label: PageLabel.proxies,
                  builder: (_) => Align(
                    alignment: Alignment.topLeft,
                    child: IconButton(
                      onPressed: () {},
                      icon: const SizedBox.square(dimension: 24),
                    ),
                  ),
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
      expect(find.byType(NavigationSidebar), findsOneWidget);

      bool focusInSidebar() {
        final context = FocusManager.instance.primaryFocus?.context;
        return context?.findAncestorWidgetOfExactType<NavigationSidebar>() !=
            null;
      }

      Glyph? focusedSidebarIcon() {
        final focusNode = FocusManager.instance.primaryFocus;
        if (!focusInSidebar() || focusNode == null) {
          return null;
        }
        for (final glyph in [AppGlyphs.dashboard, AppGlyphs.proxies]) {
          if (focusNode.rect.contains(tester.getCenter(_glyph(glyph)))) {
            return glyph;
          }
        }
        return null;
      }

      for (var i = 0; i < 30 && focusedSidebarIcon() == null; i++) {
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pump();
      }
      expect(focusedSidebarIcon(), AppGlyphs.dashboard);

      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump();
      expect(focusedSidebarIcon(), AppGlyphs.proxies);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();

      expect(container.read(currentPageLabelProvider), PageLabel.proxies);
      final sidebar = tester.widget<NavigationSidebar>(
        find.byType(NavigationSidebar),
      );
      expect(sidebar.selectedIndex, 1);
      expect(focusedSidebarIcon(), AppGlyphs.proxies);

      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      await tester.pump();
      expect(focusedSidebarIcon(), AppGlyphs.dashboard);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();

      expect(container.read(currentPageLabelProvider), PageLabel.dashboard);
      expect(focusedSidebarIcon(), AppGlyphs.dashboard);

      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump();

      expect(focusedSidebarIcon(), AppGlyphs.proxies);
      expect(container.read(currentPageLabelProvider), PageLabel.dashboard);
    },
  );

  testWidgets('mobile bottom navigation keeps page and highlight consistent', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(500, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    Widget page(String label) {
      return Stack(
        clipBehavior: Clip.none,
        children: [
          Text('page:$label'),
          Positioned(
            left: 200,
            bottom: 0,
            child: Builder(
              builder: (context) => Padding(
                padding: EdgeInsets.only(bottom: BottomInsetScope.of(context)),
                child: IconButton(
                  key: const ValueKey('content-action'),
                  onPressed: () {},
                  icon: const SizedBox.square(dimension: 24),
                ),
              ),
            ),
          ),
        ],
      );
    }

    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => page('dashboard'),
              ),
              NavigationItem(
                glyph: AppGlyphs.profiles,
                label: PageLabel.profiles,
                builder: (_) => page('profiles'),
              ),
              NavigationItem(
                glyph: AppGlyphs.tools,
                label: PageLabel.tools,
                builder: (_) => page('tools'),
              ),
              NavigationItem(
                glyph: AppGlyphs.proxies,
                label: PageLabel.logs,
                builder: (_) => page('logs'),
              ),
            ],
          ),
        ),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pump();
    expect(find.byType(FloatingNavigationBar), findsOneWidget);

    FloatingNavigationBar navBar() => tester.widget<FloatingNavigationBar>(
      find.byType(FloatingNavigationBar),
    );

    await tester.tap(_glyph(AppGlyphs.tools));
    await tester.pumpAndSettle();
    expect(container.read(currentPageLabelProvider), PageLabel.tools);
    expect(navBar().selectedIndex, 2);
    expect(find.text('page:tools'), findsOneWidget);

    bool focusInNav() {
      final context = FocusManager.instance.primaryFocus?.context;
      return context?.findAncestorWidgetOfExactType<FloatingNavigationBar>() !=
          null;
    }

    for (var i = 0; i < 20 && !focusInNav(); i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
    }
    expect(focusInNav(), isTrue);

    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(container.read(currentPageLabelProvider), PageLabel.profiles);
    expect(navBar().selectedIndex, 1);
    expect(find.text('page:profiles'), findsOneWidget);

    await tester.tap(_glyph(AppGlyphs.tools));
    await tester.pump(const Duration(milliseconds: 100));
    await tester.tap(_glyph(AppGlyphs.proxies));
    await tester.pump(const Duration(milliseconds: 100));
    await tester.tap(_glyph(AppGlyphs.profiles));
    await tester.pumpAndSettle();
    expect(container.read(currentPageLabelProvider), PageLabel.profiles);
    expect(navBar().selectedIndex, 1);
    expect(find.text('page:profiles'), findsOneWidget);
    expect(focusInNav(), isTrue);

    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pump();
    final focusedIconButton = FocusManager.instance.primaryFocus?.context
        ?.findAncestorWidgetOfExactType<IconButton>();
    expect(
      focusedIconButton?.key,
      const ValueKey('content-action'),
      reason: 'up from the bottom bar must enter the current page',
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('a page that leaves the navigation hands the screen to the '
      'first one until it returns', (tester) async {
    tester.view.physicalSize = const Size(500, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    NavigationItem item(Glyph glyph, PageLabel label) => NavigationItem(
      glyph: glyph,
      label: label,
      builder: (_) => Builder(
        builder: (context) => Text(
          'page:${label.name} active:${PageActivityScope.isActiveOf(context)}',
        ),
      ),
    );
    final dashboard = item(AppGlyphs.dashboard, PageLabel.dashboard);
    final proxies = item(AppGlyphs.proxies, PageLabel.proxies);
    final profiles = item(AppGlyphs.profiles, PageLabel.profiles);
    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWith(
          (ref) =>
              NavigationItemsState(value: ref.watch(_navigationItemsProvider)),
        ),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);
    final items = container.read(_navigationItemsProvider.notifier)
      ..set([dashboard, proxies, profiles]);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pump();
    await tester.tap(_glyph(AppGlyphs.proxies));
    await tester.pumpAndSettle();

    int selectedIndex() => tester
        .widget<FloatingNavigationBar>(find.byType(FloatingNavigationBar))
        .selectedIndex;

    expect(selectedIndex(), 1);
    expect(find.text('page:proxies active:true'), findsOneWidget);

    items.set([dashboard, profiles]);
    await tester.pumpAndSettle();
    expect(selectedIndex(), 0);
    expect(find.text('page:dashboard active:true'), findsOneWidget);
    expect(find.textContaining('page:profiles'), findsNothing);
    expect(container.read(currentPageLabelProvider), PageLabel.proxies);

    items.set([dashboard, proxies, profiles]);
    await tester.pumpAndSettle();
    expect(selectedIndex(), 1);
    expect(find.text('page:proxies active:true'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a page inserted before the current one leaves it on screen', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(500, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    NavigationItem item(Glyph glyph, PageLabel label) => NavigationItem(
      glyph: glyph,
      label: label,
      builder: (_) => Center(child: Text('page:${label.name}')),
    );
    final dashboard = item(AppGlyphs.dashboard, PageLabel.dashboard);
    final proxies = item(AppGlyphs.proxies, PageLabel.proxies);
    final profiles = item(AppGlyphs.profiles, PageLabel.profiles);
    final tools = item(AppGlyphs.tools, PageLabel.tools);
    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWith(
          (ref) =>
              NavigationItemsState(value: ref.watch(_navigationItemsProvider)),
        ),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(tabAnimation: TabAnimation.fade));
    final items = container.read(_navigationItemsProvider.notifier)
      ..set([dashboard, profiles, tools]);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pump();
    await tester.tap(_glyph(AppGlyphs.tools));
    await tester.pumpAndSettle();

    items.set([dashboard, proxies, profiles, tools]);
    await tester.pumpAndSettle();

    final page = find.text('page:tools');
    expect(page.hitTestable(), findsOneWidget);
    expect(
      (tester
                  .widget<SnapshotWidget>(
                    find
                        .ancestor(
                          of: page,
                          matching: find.byType(SnapshotWidget),
                        )
                        .first,
                  )
                  .painter
              as FadeSnapshotPainter)
          .opacity,
      1,
    );
    expect(tester.getCenter(page).dx, 250);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'the page on screen keeps its state when capture moves its item',
    (tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      List<NavigationItem> items({required bool capturing}) => [
        for (final item in navigation.getItems(
          hasProxies: true,
          capturing: capturing,
        ))
          item.copyWith(
            builder: (_) => Center(child: _TapCounter(label: item.label)),
          ),
      ];
      final container = ProviderContainer(
        overrides: [
          navigationItemsStateProvider.overrideWith(
            (ref) => NavigationItemsState(
              value: ref.watch(_navigationItemsProvider),
            ),
          ),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container.read(viewSizeProvider.notifier).value = const Size(1200, 800);
      final shown = container.read(_navigationItemsProvider.notifier)
        ..set(items(capturing: false));
      container
          .read(currentPageLabelProvider.notifier)
          .toPage(PageLabel.requests);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(includeNavigatorKey: false, child: HomePage()),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('requests:0'));
      await tester.pump();

      for (final capturing in [true, false]) {
        shown.set(items(capturing: capturing));
        await tester.pumpAndSettle();
        expect(
          find.text('requests:1').hitTestable(),
          findsOneWidget,
          reason: 'capturing: $capturing',
        );
        expect(tester.takeException(), isNull);
      }
    },
  );

  testWidgets('a non-floating bottom bar leaves the page no bottom inset', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(500, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    Widget page(String label) {
      return Builder(
        builder: (context) =>
            Text('page:$label inset:${BottomInsetScope.of(context)}'),
      );
    }

    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => page('dashboard'),
              ),
              NavigationItem(
                glyph: AppGlyphs.tools,
                label: PageLabel.tools,
                builder: (_) => page('tools'),
              ),
            ],
          ),
        ),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(floatingNavigationBar: false));

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pump();
    expect(find.byType(FloatingNavigationBar), findsNothing);
    expect(find.byType(NavigationBar), findsOneWidget);
    expect(find.text('page:dashboard inset:0.0'), findsOneWidget);

    await tester.tap(_glyph(AppGlyphs.tools));
    await tester.pumpAndSettle();
    expect(container.read(currentPageLabelProvider), PageLabel.tools);
    expect(
      tester.widget<NavigationBar>(find.byType(NavigationBar)).selectedIndex,
      1,
    );

    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(floatingNavigationBar: true));
    await tester.pumpAndSettle();
    expect(find.byType(NavigationBar), findsNothing);
    expect(find.byType(FloatingNavigationBar), findsOneWidget);
    expect(find.textContaining('page:tools inset:'), findsOneWidget);
    expect(find.text('page:tools inset:0.0'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the dock over the system bar leaves the content one clearance', (
    tester,
  ) async {
    tester.view
      ..physicalSize = const Size(500, 800)
      ..devicePixelRatio = 1
      ..padding = const FakeViewPadding(bottom: 24);
    addTearDown(tester.view.reset);

    double? inset;
    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              for (final (glyph, label) in [
                (AppGlyphs.dashboard, PageLabel.dashboard),
                (AppGlyphs.tools, PageLabel.tools),
              ])
                NavigationItem(
                  glyph: glyph,
                  label: label,
                  builder: (_) => Scaffold(
                    title: label.name,
                    body: Builder(
                      builder: (context) {
                        inset = context.bottomInset;
                        return const SizedBox.expand(key: ValueKey('body'));
                      },
                    ),
                  ),
                ),
            ],
          ),
        ),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pump();

    final dockInset = NavigationDock.insetOf(
      tester.element(find.byType(NavigationDock)),
    );
    final bodyBottom = tester
        .getRect(find.byKey(const ValueKey('body')))
        .bottom;
    expect(bodyBottom, 800);
    expect(bodyBottom - inset!, 800 - dockInset);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the fade tab switch cross-fades the pages in place', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(500, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => const Text('page:dashboard'),
              ),
              NavigationItem(
                glyph: AppGlyphs.tools,
                label: PageLabel.tools,
                builder: (_) => const Text('page:tools'),
              ),
            ],
          ),
        ),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(tabAnimation: TabAnimation.fade));

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pump();
    final start = tester.getTopLeft(find.text('page:dashboard')).dx;

    container.read(currentPageLabelProvider.notifier).toPage(PageLabel.tools);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 60));

    double opacityOf(String text) =>
        (tester
                    .widget<SnapshotWidget>(
                      find
                          .ancestor(
                            of: find.text(text),
                            matching: find.byType(SnapshotWidget),
                          )
                          .first,
                    )
                    .painter
                as FadeSnapshotPainter)
            .opacity;
    expect(tester.getTopLeft(find.text('page:dashboard')).dx, start);
    expect(tester.getTopLeft(find.text('page:tools')).dx, start);
    expect(opacityOf('page:dashboard'), inExclusiveRange(0, 1));
    expect(
      opacityOf('page:dashboard') + opacityOf('page:tools'),
      moreOrLessEquals(1),
    );
    expect(
      find.ancestor(
        of: find
            .ancestor(
              of: find.text('page:dashboard'),
              matching: find.byType(SnapshotWidget),
            )
            .first,
        matching: find.byType(Opacity),
      ),
      findsNothing,
    );

    var opacityLayers = 0;
    void walkLayers(Layer? layer) {
      if (layer == null) return;
      if (layer is OpacityLayer) opacityLayers++;
      if (layer is ContainerLayer) {
        for (
          var child = layer.firstChild;
          child != null;
          child = child.nextSibling
        ) {
          walkLayers(child);
        }
      }
    }

    final pageBoundaries = find
        .descendant(
          of: find.byType(PageView),
          matching: find.byType(RepaintBoundary),
        )
        .evaluate();
    expect(pageBoundaries, isNotEmpty);
    for (final boundary in pageBoundaries) {
      walkLayers(boundary.renderObject!.debugLayer);
    }
    expect(opacityLayers, 0);

    await tester.pumpAndSettle();
    expect(container.read(currentPageLabelProvider), PageLabel.tools);
    expect(tester.getTopLeft(find.text('page:tools')).dx, start);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'FadeSnapshotPainter blends snapshots without OpacityLayer and falls back live',
    (tester) async {
      final controller = SnapshotController(allowSnapshotting: true);
      final painter = FadeSnapshotPainter()..opacity = 0.5;
      addTearDown(controller.dispose);
      addTearDown(painter.dispose);

      const boundaryKey = ValueKey('fade-snapshot-boundary');
      await tester.pumpWidget(
        Directionality(
          textDirection: TextDirection.ltr,
          child: Center(
            child: RepaintBoundary(
              key: boundaryKey,
              child: ColoredBox(
                color: const Color(0xFF000000),
                child: SizedBox(
                  width: 40,
                  height: 40,
                  child: SnapshotWidget(
                    controller: controller,
                    painter: painter,
                    child: const ColoredBox(color: Color(0xFFFF0000)),
                  ),
                ),
              ),
            ),
          ),
        ),
      );

      int countOpacityLayers() {
        var count = 0;
        void walk(Layer? layer) {
          if (layer == null) return;
          if (layer is OpacityLayer) count++;
          if (layer is ContainerLayer) {
            for (
              var child = layer.firstChild;
              child != null;
              child = child.nextSibling
            ) {
              walk(child);
            }
          }
        }

        walk(tester.renderObject(find.byKey(boundaryKey)).debugLayer);
        return count;
      }

      Future<int> centerRed() async {
        final boundary =
            tester.renderObject(find.byKey(boundaryKey))
                as RenderRepaintBoundary;
        return (await tester.runAsync(() async {
          final image = await boundary.toImage();
          try {
            final data = await image.toByteData(
              format: ui.ImageByteFormat.rawRgba,
            );
            final x = image.width ~/ 2;
            final y = image.height ~/ 2;
            return data!.getUint8((y * image.width + x) * 4);
          } finally {
            image.dispose();
          }
        }))!;
      }

      expect(countOpacityLayers(), 0);
      expect(await centerRed(), inInclusiveRange(124, 132));

      painter.opacity = 0;
      await tester.pump();
      expect(countOpacityLayers(), 0);
      expect(await centerRed(), 0);

      controller.allowSnapshotting = false;
      painter.opacity = 0.5;
      await tester.pump();
      expect(countOpacityLayers(), 1);
      expect(await centerRed(), inInclusiveRange(124, 132));

      painter.opacity = 1;
      await tester.pump();
      expect(countOpacityLayers(), 0);
      expect(await centerRed(), 255);
    },
  );

  for (final animation in TabAnimation.values) {
    testWidgets('a ${animation.name} tab switch draws moving pages from '
        'snapshots and resting ones live', (tester) async {
      tester.view.physicalSize = const Size(500, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final container = ProviderContainer(
        overrides: [
          navigationItemsStateProvider.overrideWithValue(
            NavigationItemsState(
              value: [
                NavigationItem(
                  glyph: AppGlyphs.dashboard,
                  label: PageLabel.dashboard,
                  builder: (_) => const Text('page:dashboard'),
                ),
                NavigationItem(
                  glyph: AppGlyphs.tools,
                  label: PageLabel.tools,
                  builder: (_) => const Text('page:tools'),
                ),
              ],
            ),
          ),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container.read(viewSizeProvider.notifier).value = const Size(500, 800);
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

      bool snapshots(String text) => tester
          .widget<SnapshotWidget>(
            find
                .ancestor(
                  of: find.text(text),
                  matching: find.byType(SnapshotWidget),
                )
                .first,
          )
          .controller
          .allowSnapshotting;

      expect(snapshots('page:dashboard'), isFalse);

      container.read(currentPageLabelProvider.notifier).toPage(PageLabel.tools);
      await tester.pump();
      expect(tester.getTopLeft(find.text('page:dashboard')).dx, 0);
      expect(snapshots('page:dashboard'), isTrue);

      await tester.pump(const Duration(milliseconds: 60));
      expect(snapshots('page:dashboard'), isTrue);
      expect(snapshots('page:tools'), isTrue);

      await tester.pumpAndSettle();
      expect(snapshots('page:tools'), isFalse);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('mobile pages scroll on controllers of their own, not the '
      'route\'s primary one they would share', (tester) async {
    tester.view.physicalSize = const Size(400, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final container = ProviderContainer(
      overrides: [
        noMitmCertificate,
        profilesProvider.overrideWith(TestProfiles.new),
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) =>
                    const DashboardView(platform: SupportPlatform.Android),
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
    container.read(viewSizeProvider.notifier).value = const Size(400, 800);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pump();
    container.read(currentPageLabelProvider.notifier).toPage(PageLabel.tools);
    await tester.pumpAndSettle();

    final primary = PrimaryScrollController.of(
      tester.element(find.byType(ToolsView)),
    );
    expect(find.byType(DashboardView, skipOffstage: false), findsOneWidget);
    expect(primary.hasClients, isFalse);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('a far mobile page switch builds no page in between', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(500, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final inits = <PageLabel>[];
    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              for (final (glyph, label) in [
                (AppGlyphs.dashboard, PageLabel.dashboard),
                (AppGlyphs.proxies, PageLabel.proxies),
                (AppGlyphs.profiles, PageLabel.profiles),
                (AppGlyphs.tools, PageLabel.tools),
              ])
                NavigationItem(
                  glyph: glyph,
                  label: label,
                  builder: (_) => _InitRecorder(label: label, inits: inits),
                ),
            ],
          ),
        ),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(_glyph(AppGlyphs.tools));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
    expect(find.text('page:dashboard'), findsOneWidget);
    expect(find.text('page:tools'), findsOneWidget);

    await tester.pumpAndSettle();
    expect(find.text('page:dashboard'), findsNothing);
    expect(find.text('page:tools'), findsOneWidget);

    await tester.tap(_glyph(AppGlyphs.dashboard));
    await tester.pumpAndSettle();
    expect(find.text('page:dashboard'), findsOneWidget);
    expect(inits.toSet(), {PageLabel.dashboard, PageLabel.tools});
    expect(tester.takeException(), isNull);
  });

  testWidgets('switching home pages exits a generic search layer', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(500, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var query = '';
    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => Scaffold(
                  title: 'Search page',
                  searchState: AppBarSearchState(
                    onSearch: (value) {
                      query = value;
                    },
                  ),
                  body: const SizedBox(),
                ),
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
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(includeNavigatorKey: false, child: HomePage()),
      ),
    );
    await tester.pump();

    await tester.tap(find.byGlyph(AppGlyphs.search));
    await tester.pumpAndSettle();
    expect(find.byType(TextField), findsOneWidget);
    await tester.enterText(find.byType(TextField), 'needle');
    expect(query, 'needle');

    await tester.tap(_glyph(AppGlyphs.tools));
    await tester.pumpAndSettle();
    expect(query, isEmpty);
    await tester.tap(_glyph(AppGlyphs.dashboard));
    await tester.pumpAndSettle();

    expect(find.byType(TextField), findsNothing);
  });

  testWidgets('a keyboard over a home page leaves the container around it', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(1170, 2532);
    tester.view.devicePixelRatio = 3;
    addTearDown(tester.view.reset);
    final focusNode = FocusNode();
    addTearDown(focusNode.dispose);
    final controller = TextEditingController();
    addTearDown(controller.dispose);
    var pageBuilds = 0;
    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => Builder(
                  builder: (context) {
                    MediaQuery.viewInsetsOf(context);
                    pageBuilds++;
                    return EditableText(
                      controller: controller,
                      focusNode: focusNode,
                      style: const TextStyle(),
                      cursorColor: const Color(0xFF000000),
                      backgroundCursorColor: const Color(0xFF000000),
                    );
                  },
                ),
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
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const _ThemeManagedTestApp(),
      ),
    );
    await tester.pump();
    focusNode.requestFocus();
    await tester.pump();

    var containerBuilds = 0;
    pageBuilds = 0;
    debugOnRebuildDirtyWidget = (element, _) {
      if (element.widget is AppSidebarContainer) {
        containerBuilds++;
      }
    };
    addTearDown(() => debugOnRebuildDirtyWidget = null);
    for (var frame = 1; frame <= 10; frame++) {
      tester.view.viewInsets = FakeViewPadding(bottom: 90.0 * frame);
      await tester.pump(const Duration(milliseconds: 16));
    }
    debugOnRebuildDirtyWidget = null;

    expect(
      (container: containerBuilds, page: pageBuilds),
      (container: 0, page: 10),
    );
  });

  testWidgets('a page kept alive off screen stops asking for frames', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => const SizedBox.shrink(),
              ),
              NavigationItem(
                glyph: AppGlyphs.profiles,
                label: PageLabel.profiles,
                builder: (_) => const Center(child: ActivityIndicator()),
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

    Finder railIcon(Glyph glyph) => find.descendant(
      of: find.byType(NavigationSidebar),
      matching: _glyph(glyph),
    );

    await tester.tap(railIcon(AppGlyphs.profiles));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    expect(tester.binding.hasScheduledFrame, isTrue);

    await tester.tap(railIcon(AppGlyphs.dashboard));
    await tester.pumpAndSettle();

    expect(find.byType(ActivityIndicator, skipOffstage: false), findsOneWidget);
    expect(tester.binding.hasScheduledFrame, isFalse);
  });

  testWidgets('desktop nested route inherits home page activity', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(1200, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var query = '';
    final container = ProviderContainer(
      overrides: [
        navigationItemsStateProvider.overrideWithValue(
          NavigationItemsState(
            value: [
              NavigationItem(
                glyph: AppGlyphs.dashboard,
                label: PageLabel.dashboard,
                builder: (_) => _NestedSearchLauncher(
                  onSearch: (value) {
                    query = value;
                  },
                ),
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

    await tester.tap(find.text('Open nested search'));
    await tester.pumpAndSettle();
    await tester.tap(find.byGlyph(AppGlyphs.search));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'needle');
    expect(query, 'needle');

    final navigationRail = find.byType(NavigationSidebar);
    await tester.tap(
      find.descendant(of: navigationRail, matching: _glyph(AppGlyphs.tools)),
    );
    await tester.pumpAndSettle();
    expect(query, isEmpty);

    await tester.tap(
      find.descendant(
        of: navigationRail,
        matching: _glyph(AppGlyphs.dashboard),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Nested search'), findsOneWidget);
    expect(find.byType(TextField), findsNothing);
  });

  group('a desktop page across the mobile breakpoint', () {
    Future<ProviderContainer> pumpOpener(
      WidgetTester tester,
      Future<void> Function(BuildContext context) open, {
      NavigationItem? desktopItem,
      Widget home = const HomePage(),
      List<Override> overrides = const [],
    }) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      final container = ProviderContainer(
        overrides: [
          ...overrides,
          navigationItemsStateProvider.overrideWithValue(
            NavigationItemsState(
              value: [
                NavigationItem(
                  glyph: AppGlyphs.dashboard,
                  label: PageLabel.dashboard,
                  builder: (_) => Center(
                    child: Builder(
                      builder: (context) => FilledButton(
                        onPressed: () => open(context),
                        child: const Text('Open page'),
                      ),
                    ),
                  ),
                ),
                ?desktopItem,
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
          child: TestApp(child: home),
        ),
      );
      await tester.pump();
      await tester.tap(find.text('Open page'));
      await tester.pumpAndSettle();
      return container;
    }

    Future<void> resize(
      WidgetTester tester,
      ProviderContainer container,
      double width,
    ) async {
      tester.view.physicalSize = Size(width, 800);
      container.read(viewSizeProvider.notifier).value = Size(width, 800);
      await tester.pumpAndSettle();
    }

    setUpAll(initEditorNative);

    group('profile file back', () {
      const profile = Profile(
        id: 42,
        type: ProfileType.url,
        label: 'Subscription',
        url: 'https://example.com/sub',
        autoUpdateDuration: Duration(days: 1),
      );
      const source = 'mode: rule';
      const change = '\n# fhn-unsaved';
      late File file;
      setUpAll(() async {
        final home = Directory.systemTemp.createTempSync('profile_file');
        addTearDown(() => home.deleteSync(recursive: true));
        await useAppPaths(home);
        file = File(await appPath.getProfilePath(profile.id.toString()));
        file.createSync(recursive: true);
      });
      setUp(() => file.writeAsStringSync(source));

      CodeForgeController editor(WidgetTester tester) =>
          tester.widget<CodeForge>(find.byType(CodeForge)).controller;

      Future<void> openFile(WidgetTester tester) async {
        final row = find.text(currentAppLocalizations.profile);
        await tester.tap(row);
        await settle(tester, 22);
        expect(find.byType(CodeForge).hitTestable(), findsOneWidget);
      }

      const first = '$source\n# first';
      const second = '\n# second';

      Future<void> shortcut(WidgetTester tester) async {
        await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
        await tester.sendKeyEvent(LogicalKeyboardKey.keyS);
        await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      }

      Future<CodeForgeController> openDraft(
        WidgetTester tester,
        _ProfileValidation validation, {
        List<Override> overrides = const [],
      }) async {
        final subscription = profile.copyWith(autoUpdate: false);
        await pumpOpener(
          tester,
          (context) => showEditProfile(context, subscription),
          overrides: [
            setupActionProvider.overrideWith(_NoopSetupAction.new),
            profilesProvider.overrideWith(() => TestProfiles([subscription])),
            profilesActionProvider.overrideWith(() => validation),
            ...overrides,
          ],
        );
        await settle(tester);
        await tester.pumpAndSettle();
        await openFile(tester);
        final controller = editor(tester);
        controller.focusNode!.requestFocus();
        controller.selection = TextSelection.collapsed(
          offset: controller.length,
        );
        await settle(tester, 2);
        return controller;
      }

      Future<void> editFirst(
        WidgetTester tester,
        _ProfileValidation validation, {
        String initial = source,
        List<Override> overrides = const [],
      }) async {
        final controller = await openDraft(
          tester,
          validation,
          overrides: overrides,
        );
        await typeText(tester, controller, '\n# first');
        expect(controller.text == '$initial\n# first', isTrue);
      }

      for (final result in ['success', 'failure']) {
        testWidgets('saving blocks an existing completion on $result', (
          tester,
        ) async {
          const prefix = '$source\nrules:\n  - MATCH,';
          const draft = '${prefix}REJECT';
          file.writeAsStringSync('${prefix}DIRECT');
          final pending = Completer<String?>();
          final validation = _ProfileValidation()
            ..validate = () => pending.future;
          final controller = await openDraft(tester, validation);
          controller.selection = TextSelection(
            baseOffset: prefix.length,
            extentOffset: controller.length,
          );
          await tester.pump();
          await typeText(tester, controller, 'REJECT');
          await settle(tester, 8);
          expect(controller.text, draft);
          const label = 'REJECT-DROP';
          expect(find.text(label), findsOneWidget);
          final choices = controller.suggestions!;
          final index = choices.indexWhere((entry) => entry.label == label);
          expect(index, isNonNegative);
          for (var i = 0; i < index; i++) {
            await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
          }
          expect(controller.selectedSuggestionNotifier.value, index);
          await shortcut(tester);
          await settle(tester, 12);
          expect(validation.attempts, [draft]);
          expect(controller.readOnly, isTrue);
          expect(controller.focusNode!.hasFocus, isTrue);
          expect(controller.suggestions![index].label, label);
          await tester.sendKeyEvent(LogicalKeyboardKey.enter);
          expect(controller.text, draft);
          pending.complete(result == 'success' ? null : 'invalid');
          await settle(tester, 16);
          if (result == 'success') {
            await openFile(tester);
            expect(editor(tester).text, draft);
          } else {
            await tester.tap(find.text(currentAppLocalizations.confirm));
            await settle(tester, 12);
            controller.focusNode!.requestFocus();
            await tester.pump();
            await typeText(tester, controller, '-D');
            expect(controller.text, '$draft-D');
            await settle(tester, 8);
            expect(find.text(label), findsOneWidget);
            await tester.sendKeyEvent(LogicalKeyboardKey.enter);
            expect(controller.text, '$draft-DROP');
          }
        }, variant: const TargetPlatformVariant({TargetPlatform.linux}));
      }

      Future<String> startBackgroundReplace(
        WidgetTester tester,
        _ProfileValidation validation,
      ) async {
        final initial = source + '\n# alpha' * 17000;
        final before = '$initial\n# first';
        file.writeAsStringSync(initial);
        await editFirst(tester, validation, initial: initial);
        final controller = editor(tester);
        final finder = tester
            .widget<CodeForge>(find.byType(CodeForge))
            .findController!;
        finder.show(replace: true);
        finder.findInputController.text = 'alpha';
        finder.replaceInputController.text = 'beta-long';
        for (var i = 0; i < 100 && finder.matchCount == 0; i++) {
          await settle(tester, 1);
        }
        expect(finder.matchCount, 17000);
        await settle(tester, 8);
        final l = currentAppLocalizations;
        await tester.tap(find.text(l.replaceAll));
        finder.hide();
        controller.focusNode!.requestFocus();
        await tester.pump();
        expect(controller.focusNode!.hasFocus, isTrue);
        expect(controller.text == before, isTrue);
        return before;
      }

      testWidgets('background replace keeps a later composition', (
        tester,
      ) async {
        await startBackgroundReplace(tester, _ProfileValidation());
        await replaceRuleDuringEdit(tester, editor(tester));
      }, variant: const TargetPlatformVariant({TargetPlatform.linux}));

      testWidgets('background replace before composition', (tester) async {
        final validation = _ProfileValidation();
        final before = await startBackgroundReplace(tester, validation);
        final controller = editor(tester);
        await composeDuringEdit(
          tester,
          controller,
          offset: source.length,
          text: 's',
        );
        final composed = before.replaceFirst('rule', 'rules');
        expect(
          controller.text == composed,
          isTrue,
          reason: 'replaceAll lost composition',
        );
        final history = controller.undoController!;
        expect(history.undo(), isTrue);
        expect(controller.text == before, isTrue);
        expect(history.redo(), isTrue);
        expect(controller.text == composed, isTrue);
        await shortcut(tester);
        await settle(tester, 18);
        expect(validation.attempts.single == composed, isTrue);
        await openFile(tester);
        expect(editor(tester).text == composed, isTrue);
      }, variant: const TargetPlatformVariant({TargetPlatform.linux}));

      for (final outcome in ['success', 'invalid', 'cancel']) {
        testWidgets('background replace before $outcome', (tester) async {
          final pending = Completer<String?>();
          final validation = _ProfileValidation()
            ..validate = () => pending.future;
          final before = await startBackgroundReplace(tester, validation);
          final controller = editor(tester);
          final after = before.replaceAll('alpha', 'beta-long');
          final l = currentAppLocalizations;
          if (outcome == 'cancel') {
            await tester.binding.handlePopRoute();
          } else {
            await shortcut(tester);
          }
          for (var i = 0; i < 100; i++) {
            await settle(tester, 1);
            if (controller.text == after &&
                (outcome == 'cancel' || validation.attempts.isNotEmpty)) {
              break;
            }
          }
          expect(controller.text == after, isTrue);
          await settle(tester, 12);
          if (outcome == 'cancel') {
            expect(find.byType(AlertDialog), findsOneWidget);
            await tester.binding.handlePopRoute();
          } else {
            expect(validation.attempts.single == after, isTrue);
            pending.complete(outcome == 'invalid' ? 'invalid' : null);
            await settle(tester, 16);
            if (outcome == 'success') {
              await openFile(tester);
              expect(
                editor(tester).text == after,
                isTrue,
                reason: 'reopened the old file',
              );
              return;
            }
            await tester.tap(find.text(l.confirm));
          }
          await settle(tester, 12);
          final history = controller.undoController!;
          expect(history.undo(), isTrue);
          expect(
            controller.text == before,
            isTrue,
            reason: 'undo skipped replaceAll',
          );
          expect(history.redo(), isTrue);
          expect(controller.text == after, isTrue);
        }, variant: const TargetPlatformVariant({TargetPlatform.linux}));
      }

      for (final entry in ['shortcut', 'button', 'back']) {
        testWidgets('pending editor save via $entry', (tester) async {
          final pending = Completer<String?>();
          final validation = _ProfileValidation()
            ..validate = () => pending.future;
          await editFirst(tester, validation);
          final l = currentAppLocalizations;
          switch (entry) {
            case 'shortcut':
              await shortcut(tester);
            case 'button':
              await tester.tap(find.byTooltip(l.save));
            case 'back':
              await tester.binding.handlePopRoute();
              await tester.pumpAndSettle();
              await tester.tap(find.text(l.confirm));
          }
          await settle(tester, 12);
          expect(validation.attempts, [first]);
          await typeText(tester, editor(tester), second);
          expect(editor(tester).text, first);
          await shortcut(tester);
          await tester.binding.handlePopRoute();
          await settle(tester);
          expect(find.byType(AlertDialog), findsNothing);
          expect(validation.attempts, [first]);
          pending.complete(null);
          await settle(tester, 16);
          expect(find.byType(CodeForge), findsNothing);
          await openFile(tester);
          expect(editor(tester).text, first);
        }, variant: const TargetPlatformVariant({TargetPlatform.linux}));
      }

      testWidgets('a covered editor returns the validated profile draft', (
        tester,
      ) async {
        final pending = Completer<String?>();
        final validation = _ProfileValidation()
          ..validate = () => pending.future;
        await editFirst(tester, validation);
        await shortcut(tester);
        await settle(tester, 12);
        expect(validation.attempts, [first]);
        final context = tester.element(find.byType(CodeForge));
        final route = ModalRoute.of(context)!;
        unawaited(BaseNavigator.push<void>(context, const Text('Cover')));
        await settle(tester, 16);
        expect(route.isCurrent, isFalse);
        pending.complete(null);
        await settle(tester, 16);
        expect(find.text('Cover'), findsOneWidget);
        expect(route.isActive, isFalse);
        await tester.binding.handlePopRoute();
        await settle(tester, 16);
        await openFile(tester);
        expect(editor(tester).text, first);
      }, variant: const TargetPlatformVariant({TargetPlatform.linux}));

      testWidgets('failed editor save restores typing and retry', (
        tester,
      ) async {
        final validation = _ProfileValidation()..validate = () => 'invalid';
        await editFirst(tester, validation);
        await shortcut(tester);
        await settle(tester, 12);
        await tester.tap(find.text(currentAppLocalizations.confirm));
        await settle(tester, 12);
        final controller = editor(tester);
        controller.focusNode!.requestFocus();
        await tester.pump();
        await typeText(tester, controller, second);
        expect(controller.text, first + second);
        validation.validate = () => null;
        await shortcut(tester);
        await settle(tester, 16);
        expect(validation.attempts, [first, first + second]);
        await openFile(tester);
        expect(editor(tester).text, first + second);
      }, variant: const TargetPlatformVariant({TargetPlatform.linux}));

      Future<void> stageFile(WidgetTester tester, CoreMocks mocks) async {
        await editFirst(
          tester,
          _ProfileValidation(),
          overrides: [coreHandlerProvider.overrideWithValue(mocks.controller)],
        );
        await tester.tap(find.byTooltip(currentAppLocalizations.save));
        await settle(tester, 16);
        expect(find.byType(CodeForge), findsNothing);
        expect(file.readAsStringSync(), source);
      }

      testWidgets('pending profile save blocks reentry and back', (
        tester,
      ) async {
        final pending = Completer<void>();
        final mocks = coreMocks();
        var calls = 0;
        when(() => mocks.api.checkFile()).thenAnswer((_) async {
          calls++;
          await pending.future;
          return const ProfilePreview();
        });
        await stageFile(tester, mocks);
        final l = currentAppLocalizations;
        final save = tester.getCenter(find.byTooltip(l.save));
        await tester.tapAt(save);
        await tester.tapAt(save);
        await tester.tapAt(tester.getCenter(find.text(l.profile)));
        await settle(tester, 12);
        expect(calls, 1);
        expect(find.byType(CodeForge), findsNothing);
        await tester.tapAt(tester.getCenter(find.text(l.profile)));
        await settle(tester, 22);
        expect(find.byType(CodeForge), findsNothing);
        await tester.tapAt(tester.getCenter(find.byTooltip(l.close)));
        await tester.tapAt(const Offset(400, 400));
        await tester.binding.handlePopRoute();
        await settle(tester, 12);
        expect(find.byType(AlertDialog), findsNothing);
        expect(find.byType(EditProfileView), findsOneWidget);
        pending.complete();
        await settle(tester, 24);
        expect(calls, 1);
        expect(file.readAsStringSync(), first);
        expect(find.byType(EditProfileView), findsNothing);
      });

      testWidgets('profile save after back only closes its own route', (
        tester,
      ) async {
        final pending = Completer<void>();
        final mocks = coreMocks();
        var calls = 0;
        when(() => mocks.api.checkFile()).thenAnswer((_) async {
          calls++;
          await pending.future;
          return const ProfilePreview();
        });
        await stageFile(tester, mocks);
        await tester.binding.handlePopRoute();
        await tester.pumpAndSettle();
        await tester.tap(find.text(currentAppLocalizations.confirm));
        await settle(tester, 12);
        expect(calls, 1);
        final context = tester.element(find.byType(EditProfileView));
        unawaited(BaseNavigator.push<void>(context, const Text('Cover')));
        await tester.pumpAndSettle();
        pending.complete();
        await settle(tester, 24);
        expect(file.readAsStringSync(), first);
        expect(find.text('Cover'), findsOneWidget);
        expect(find.byType(EditProfileView, skipOffstage: false), findsNothing);
        await tester.binding.handlePopRoute();
        await tester.pumpAndSettle();
        expect(find.text('Open page'), findsOneWidget);
      });

      testWidgets('failed profile save keeps the draft and allows retry', (
        tester,
      ) async {
        final mocks = coreMocks();
        var calls = 0;
        when(() => mocks.api.checkFile()).thenAnswer((_) async {
          if (++calls == 1) throw const FormatException('invalid');
          return const ProfilePreview();
        });
        await stageFile(tester, mocks);
        final save = find.byTooltip(currentAppLocalizations.save);
        await tester.tap(save);
        await settle(tester, 24);
        expect(calls, 1);
        expect(file.readAsStringSync(), source);
        await openFile(tester);
        expect(editor(tester).text, first);
        await tester.binding.handlePopRoute();
        await tester.pumpAndSettle();
        await tester.tap(save);
        await settle(tester, 24);
        expect(calls, 2);
        expect(file.readAsStringSync(), first);
        expect(find.byType(EditProfileView), findsNothing);
      });

      for (final width in [1200.0, 500.0]) {
        for (final method in [
          'toolbar',
          'system',
          'escape',
          if (width == 1200) 'root',
        ]) {
          testWidgets('$width $method', (tester) async {
            final validation = _ProfileValidation();
            final container = await pumpOpener(
              tester,
              (context) => showEditProfile(
                method == 'root' ? rootNavigatorKey.currentContext! : context,
                profile,
              ),
              home: const HotKeyManager(child: HomePage()),
              overrides: [
                isDeveloperBuildProvider.overrideWithValue(true),
                setupActionProvider.overrideWith(_NoopSetupAction.new),
                profilesActionProvider.overrideWith(() => validation),
              ],
            );
            await settle(tester);
            await tester.pumpAndSettle();
            await openFile(tester);
            final controller = editor(tester);
            final route = ModalRoute.of(
              tester.element(find.byType(CodeForge)),
            )!;
            final results = <Object?>[];
            unawaited(route.popped.then(results.add));
            expect(controller.text, source);
            controller.replaceRange(
              controller.length,
              controller.length,
              change,
            );
            await tester.pump();
            if (width == 500) await resize(tester, container, width);
            expect(editor(tester).text, source + change);
            final l = currentAppLocalizations;
            Future<void> back({bool close = false}) async {
              if (method == 'toolbar') {
                await tester.tap(
                  find.byTooltip(close ? l.close : l.back).hitTestable(),
                );
              } else if (method == 'escape') {
                await tester.sendKeyEvent(LogicalKeyboardKey.escape);
              } else {
                await tester.binding.handlePopRoute();
              }
              await tester.pumpAndSettle();
              expect(find.byType(AlertDialog), findsOneWidget);
              expect(find.text(l.no), findsOneWidget);
            }

            Future<void> answer([String? button]) async {
              if (button == null) {
                await tester.binding.handlePopRoute();
              } else {
                await tester.tap(find.text(button));
              }
              await settle(tester);
              await tester.pumpAndSettle();
            }

            await back();
            await answer();
            expect(results, isEmpty);
            expect(editor(tester).text, source + change);
            expect(validation.attempts, isEmpty);

            if (width == 1200 && method != 'root') {
              await back();
              await answer(l.no);
              expect(results, [null]);
              expect(find.byType(CodeForge), findsNothing);
              expect(validation.attempts, isEmpty);
              await openFile(tester);
              expect(editor(tester).text, source);
              return;
            }

            validation.validate = method == 'root'
                ? () => throw const FormatException('invalid')
                : () => 'invalid';
            await back();
            await answer(l.confirm);
            expect(find.byType(AlertDialog), findsOneWidget);
            await answer(l.confirm);
            expect(results, isEmpty);
            expect(editor(tester).text, source + change);
            expect(validation.attempts, [source + change]);

            validation.validate = () => null;
            if (method == 'toolbar') {
              await tester.tap(find.byTooltip(l.save).hitTestable());
              await settle(tester);
              await tester.pumpAndSettle();
            } else {
              await back();
              await answer(l.confirm);
            }
            expect(find.byType(CodeForge), findsNothing);
            expect(results, [(source + change).codeUnits]);
            expect(validation.attempts, [source + change, source + change]);
            expect(file.readAsStringSync(), source);

            await back(close: true);
            await answer();
            expect(find.byType(EditProfileView), findsOneWidget);
            await openFile(tester);
            expect(editor(tester).text, source + change);
            await tester.binding.handlePopRoute();
            await tester.pumpAndSettle();
            await back(close: true);
            await answer(l.no);
            expect(find.byType(EditProfileView), findsNothing);
            expect(validation.attempts, hasLength(2));
            expect(file.readAsStringSync(), source);
          });
        }
      }
    });

    testWidgets('a quick edit', (tester) async {
      final applied = <String>[];
      final container = await pumpOpener(
        tester,
        (context) => showQuickEdit(
          context,
          title: 'PAC',
          content: 'function FindProxyForURL() {}',
          language: Language.javaScript,
          apply: applied.add,
        ),
      );
      CodeForgeController editor() =>
          tester.widget<CodeForge>(find.byType(CodeForge)).controller;
      await settle(tester);
      const draft = 'function FindProxyForURL() {}\n// fpb-draft';
      editor().replaceRange(editor().length, editor().length, '\n// fpb-draft');
      await tester.pump();

      await resize(tester, container, 500);
      expect(find.byType(CodeForge), findsOneWidget);
      expect(editor().text, draft);
      expect(applied, isEmpty);

      await resize(tester, container, 1200);
      expect(find.byType(CodeForge), findsOneWidget);
      expect(editor().text, draft);
      expect(applied, isEmpty);

      await Navigator.of(tester.element(find.byType(CodeForge))).maybePop();
      await tester.pumpAndSettle();
      expect(find.byType(CodeForge), findsNothing);
      expect(applied, [draft]);
      expect(tester.takeException(), isNull);
    });

    testWidgets('a nested form', (tester) async {
      final container = await pumpOpener(
        tester,
        (context) => showNestedFormSheet<String>(
          context: context,
          profileId: null,
          overrides: const [],
          currentOf: (_) => 'origin',
          formBuilder: (_) =>
              const HostScaffold(body: TextField(key: ValueKey('draft'))),
        ),
      );
      final field = find.byKey(const ValueKey('draft'));
      await tester.enterText(field, 'typed');
      await tester.pump();

      await resize(tester, container, 500);
      expect(field, findsOneWidget);
      expect(tester.widget<TextField>(field).controller, isNull);
      expect(find.text('typed'), findsOneWidget);

      await resize(tester, container, 1200);
      expect(field, findsOneWidget);
      expect(find.text('typed'), findsOneWidget);
      expect(tester.takeException(), isNull);
    });

    testWidgets('a pushed page', (tester) async {
      final results = <String?>[];
      final container = await pumpOpener(
        tester,
        (context) async => results.add(
          await pushNestedPage<String>(
            context,
            const HostScaffold(body: TextField(key: ValueKey('draft'))),
          ),
        ),
      );
      final field = find.byKey(const ValueKey('draft'));
      await tester.enterText(field, 'typed');
      await tester.pump();

      await resize(tester, container, 500);
      expect(field, findsOneWidget);
      expect(find.text('typed'), findsOneWidget);

      await resize(tester, container, 1200);
      expect(field, findsOneWidget);
      expect(find.text('typed'), findsOneWidget);
      expect(results, isEmpty);

      Navigator.of(tester.element(field)).pop('done');
      await tester.pumpAndSettle();
      expect(field, findsNothing);
      expect(results, ['done']);
      expect(tester.takeException(), isNull);
    });

    for (final floating in [true, false]) {
      testWidgets('keeps the Fade route above the bar (floating: $floating)', (
        tester,
      ) async {
        tester.view.padding = const FakeViewPadding(left: 10, bottom: 24);
        addTearDown(tester.view.resetPadding);
        final results = <String?>[];
        final container = await pumpOpener(tester, (context) async {
          results.add(
            await BaseNavigator.push<String>(
              context,
              const HostScaffold(body: Center(child: Text('Sub page'))),
            ),
          );
        });
        container
            .read(appSettingProvider.notifier)
            .update((state) => state.copyWith(floatingNavigationBar: floating));
        final page = find.text('Sub page');
        final route = ModalRoute.of(tester.element(page));
        expect(route, isA<FadePageRoute<String>>());
        for (final width in [601.0, 600.0, 500.0]) {
          await resize(tester, container, width);
          expect(page, findsOneWidget);
          final kept = tester.element(page);
          expect(ModalRoute.of(kept), same(route));
          expect(BottomInsetScope.of(kept), 0);
          expect(
            MediaQuery.paddingOf(kept),
            EdgeInsets.only(left: width <= 600 ? 10 : 0, bottom: 24),
          );
          expect(find.byType(FloatingNavigationBar), findsNothing);
          expect(find.byType(NavigationBar), findsNothing);
          expect(results, isEmpty);
        }

        Navigator.of(tester.element(page)).pop('done');
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 50));
        expect(find.byType(NavigationDock), findsNothing);
        expect(find.byType(NavigationBar), findsNothing);
        await tester.pumpAndSettle();
        expect(page, findsNothing);
        expect(results, ['done']);
        expect(
          find.byType(floating ? FloatingNavigationBar : NavigationBar),
          findsOneWidget,
        );
        final opener = tester.element(find.text('Open page'));
        expect(
          BottomInsetScope.of(opener),
          floating ? greaterThan(0) : equals(0),
        );
        expect(MediaQuery.paddingOf(opener).bottom, 0);
        await tester.tap(find.text('Open page'));
        await tester.pumpAndSettle();
        final mobile = tester.element(page);
        expect(ModalRoute.of(mobile), isA<CardPageRoute<String>>());
        expect(
          Navigator.of(mobile),
          same(Navigator.of(mobile, rootNavigator: true)),
        );
        expect(results, ['done']);
        expect(tester.takeException(), isNull);
      });
    }

    testWidgets('root back respects quick edit and the form below it', (
      tester,
    ) async {
      var value = 'original';
      var attempts = 0;
      var saves = 0;
      final container = await pumpOpener(
        tester,
        (context) => showNestedFormSheet<String>(
          context: context,
          profileId: null,
          overrides: const [],
          currentOf: (_) => value,
          formBuilder: (context) {
            NestedFormSheet.bindSave(context, () {
              saves++;
            });
            return HostScaffold(
              body: Column(
                children: [
                  TextField(onChanged: (text) => value = text),
                  FilledButton(
                    onPressed: () => showQuickEdit(
                      context,
                      title: 'Draft',
                      content: value,
                      language: Language.text,
                      apply: (_) {
                        if (++attempts == 1) throw const QuickEditCancelled();
                        throw const FormatException('invalid');
                      },
                    ),
                    child: const Text('Edit'),
                  ),
                ],
              ),
            );
          },
        ),
      );
      await tester.enterText(find.byType(TextField), 'typed');
      await tester.tap(find.text('Edit'));
      await tester.pumpAndSettle();
      await settle(tester);
      final editor = tester
          .widget<CodeForge>(find.byType(CodeForge))
          .controller;
      editor.replaceRange(0, editor.length, 'draft');
      await tester.pump();
      await resize(tester, container, 500);
      await tester.binding.handlePopRoute();
      await settle(tester);
      expect(attempts, 1);
      expect(find.byType(CodeForge), findsOneWidget);
      expect(editor.text, 'draft');
      await tester.binding.handlePopRoute();
      await settle(tester);
      final l = currentAppLocalizations;
      await tester.tap(find.text(l.confirm));
      await tester.pumpAndSettle();
      expect(attempts, 2);
      expect(find.byType(CodeForge), findsNothing);
      expect(find.text('typed'), findsOneWidget);
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      expect(find.text(l.saveChanges), findsOneWidget);
      Navigator.of(tester.element(find.byType(AlertDialog))).pop();
      await tester.pumpAndSettle();
      expect(find.text('typed'), findsOneWidget);
      expect(saves, 0);
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      await tester.tap(find.text(l.confirm));
      await tester.pumpAndSettle();
      expect(saves, 1);
      expect(find.text('typed'), findsOneWidget);
      expect(tester.takeException(), isNull);
    });

    testWidgets('a desktop-only stack survives independently of the bar', (
      tester,
    ) async {
      final results = <String?>[];
      Future<void> open(BuildContext context) async {
        results.add(
          await BaseNavigator.push<String>(
            context,
            const HostScaffold(body: TextField()),
          ),
        );
      }

      final container = await pumpOpener(
        tester,
        open,
        desktopItem: NavigationItem(
          glyph: AppGlyphs.logs,
          label: PageLabel.logs,
          modes: const [NavigationItemMode.desktop, NavigationItemMode.more],
          builder: (_) => Builder(
            builder: (context) => FilledButton(
              onPressed: () => open(context),
              child: const Text('Logs page'),
            ),
          ),
        ),
      );
      final field = find.byType(TextField);
      await tester.enterText(field, 'first');
      final first = tester.element(field);
      final focus = tester
          .widget<EditableText>(find.byType(EditableText))
          .focusNode;
      final labels = container.read(currentPageLabelProvider.notifier);
      labels.toPage(PageLabel.logs);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Logs page'));
      await tester.pumpAndSettle();
      await tester.enterText(field, 'second');
      await resize(tester, container, 500);
      expect(container.read(shownPageLabelProvider), PageLabel.logs);
      expect(
        container
            .read(currentNavigationItemsStateProvider)
            .value
            .map((item) => item.label),
        [PageLabel.dashboard, PageLabel.tools],
      );
      expect(find.text('second').hitTestable(), findsOneWidget);
      expect(focus.canRequestFocus, isFalse);
      expect(TickerMode.valuesOf(first).enabled, isFalse);
      expect(tester.binding.hasScheduledFrame, isFalse);
      await resize(tester, container, 1200);
      labels.toPage(PageLabel.dashboard);
      await tester.pumpAndSettle();
      expect(find.text('first'), findsOneWidget);
      expect(results, isEmpty);
      Navigator.of(first).pop('one');
      await tester.pumpAndSettle();
      await resize(tester, container, 500);
      expect(find.byType(FloatingNavigationBar), findsOneWidget);
      await resize(tester, container, 1200);
      labels.toPage(PageLabel.logs);
      await tester.pumpAndSettle();
      expect(find.text('second'), findsOneWidget);
      await resize(tester, container, 500);
      Navigator.of(tester.element(field)).pop('two');
      await tester.pumpAndSettle();
      expect(results, ['one', 'two']);
      expect(container.read(shownPageLabelProvider), PageLabel.dashboard);
      expect(find.text('Open page').hitTestable(), findsOneWidget);
      expect(tester.takeException(), isNull);
    });

    testWidgets('a snap sheet changes shape without releasing its stack', (
      tester,
    ) async {
      final results = <String?>[];
      final container = await pumpOpener(tester, (context) async {
        results.add(
          await showSnapSheet<String>(
            context,
            builder: (context, controller) => Align(
              alignment: Alignment.bottomCenter,
              child: FilledButton(
                onPressed: () => Navigator.of(context).pop('done'),
                child: const Text('Finish'),
              ),
            ),
          ),
        );
      });
      final finish = find.text('Finish');
      final destination = Navigator.of(tester.element(finish));
      expect(find.byType(SideSheet), findsOneWidget);
      await resize(tester, container, 500);
      expect(
        ModalRoute.of(tester.element(finish)),
        isA<SnapSheetRoute<String>>(),
      );
      final covered = showFloatingDialog<void>(
        context: tester.element(finish),
        child: const Text('Cover'),
      );
      await tester.pumpAndSettle();
      await resize(tester, container, 1200);
      expect(
        ModalRoute.of(tester.element(finish)),
        isA<SnapSheetRoute<String>>(),
      );
      Navigator.of(tester.element(find.text('Cover'))).pop();
      await covered;
      await tester.pumpAndSettle();
      expect(find.byType(SideSheet), findsOneWidget);
      await resize(tester, container, 500);
      expect(tester.getCenter(finish).dy, greaterThan(720));
      expect(Navigator.of(tester.element(finish)), same(destination));
      await tester.tap(finish);
      await tester.pumpAndSettle();
      expect(results, ['done']);
      expect(find.byType(FloatingNavigationBar), findsOneWidget);
    });

    testWidgets('a new page pushed during exit keeps the destination', (
      tester,
    ) async {
      final container = await pumpOpener(
        tester,
        (context) => BaseNavigator.push<void>(
          context,
          const HostScaffold(body: Text('first')),
        ),
      );
      await resize(tester, container, 500);
      final navigator = Navigator.of(tester.element(find.text('first')));
      navigator.pop();
      await tester.pump();
      navigator.push(HostPageRoute(builder: (_) => const Text('next')));
      await tester.pumpAndSettle();
      expect(find.text('next'), findsOneWidget);
      expect(Navigator.of(tester.element(find.text('next'))), same(navigator));
      expect(find.byType(FloatingNavigationBar), findsNothing);
      navigator.pop();
      await resize(tester, container, 1200);
      expect(
        Navigator.of(tester.element(find.text('Open page'))),
        same(navigator),
      );
    });

    testWidgets('local history alone leaves the mobile bar usable', (
      tester,
    ) async {
      final container = await pumpOpener(tester, (context) async {
        ModalRoute.of(context)!.addLocalHistoryEntry(LocalHistoryEntry());
      });
      expect(
        Navigator.of(tester.element(find.text('Open page'))).canPop(),
        isTrue,
      );
      await resize(tester, container, 500);
      expect(find.byType(FloatingNavigationBar), findsOneWidget);
      await tester.tap(_glyph(AppGlyphs.tools));
      await tester.pumpAndSettle();
      expect(container.read(shownPageLabelProvider), PageLabel.tools);
    });
  });

  testWidgets(
    'desktop tabbing past page content does not scroll the PageView',
    (tester) async {
      tester.view.physicalSize = const Size(1200, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      Widget pageContent(String label) {
        return Center(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text('page:$label'),
              const SizedBox(height: 16),
              TextButton(onPressed: () {}, child: const Text('button')),
            ],
          ),
        );
      }

      final container = ProviderContainer(
        overrides: [
          navigationItemsStateProvider.overrideWithValue(
            NavigationItemsState(
              value: [
                NavigationItem(
                  glyph: AppGlyphs.dashboard,
                  label: PageLabel.dashboard,
                  builder: (_) => pageContent('dashboard'),
                ),
                NavigationItem(
                  glyph: AppGlyphs.profiles,
                  label: PageLabel.profiles,
                  builder: (_) => pageContent('profiles'),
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
      expect(find.byType(NavigationSidebar), findsOneWidget);

      Finder railIcon(Glyph glyph) => find.descendant(
        of: find.byType(NavigationSidebar),
        matching: _glyph(glyph),
      );

      // Visit another page so its content stays alive in the PageView cache.
      await tester.tap(railIcon(AppGlyphs.profiles));
      await tester.pumpAndSettle();
      expect(container.read(currentPageLabelProvider), PageLabel.profiles);
      await tester.tap(railIcon(AppGlyphs.dashboard));
      await tester.pumpAndSettle();
      expect(container.read(currentPageLabelProvider), PageLabel.dashboard);

      bool focusInSidebar() {
        final context = FocusManager.instance.primaryFocus?.context;
        return context?.findAncestorWidgetOfExactType<NavigationSidebar>() !=
            null;
      }

      for (var i = 0; i < 40 && !focusInSidebar(); i++) {
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pump();
        expect(
          container.read(currentPageLabelProvider),
          PageLabel.dashboard,
          reason: 'tab $i flipped the page',
        );
      }
      expect(focusInSidebar(), isTrue);
      expect(
        find.text('page:profiles').hitTestable(),
        findsNothing,
        reason: 'focus traversal scrolled the PageView to another page',
      );
      expect(tester.takeException(), isNull);
    },
  );
}

class _ThemeManagedTestApp extends StatelessWidget {
  const _ThemeManagedTestApp();

  @override
  Widget build(BuildContext context) {
    return PrismApp(
      navigatorKey: globalState.navigatorKey,
      localizationsDelegates: const [
        appLocalizationsDelegate,
        AppUiLocalizations.delegate,
        GlobalWidgetsLocalizations.delegate,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      builder: (_, child) => ThemeManager(child: child!),
      home: const HomePage(),
    );
  }
}

class _StatefulContent extends StatefulWidget {
  const _StatefulContent();

  @override
  State<_StatefulContent> createState() => _StatefulContentState();
}

class _StatefulContentState extends State<_StatefulContent> {
  var _count = 0;

  @override
  Widget build(BuildContext context) {
    return TestRow(
      contentPadding: const EdgeInsets.symmetric(horizontal: 16),
      leading: const SizedBox(width: 80),
      title: TextButton(
        onPressed: () {
          setState(() {
            _count++;
          });
        },
        child: Text('count: $_count'),
      ),
    );
  }
}

class _NestedSearchLauncher extends StatelessWidget {
  final ValueChanged<String> onSearch;

  const _NestedSearchLauncher({required this.onSearch});

  @override
  Widget build(BuildContext context) {
    return Center(
      child: FilledButton(
        onPressed: () {
          Navigator.of(context).push(
            HostPageRoute(
              builder: (_) => Scaffold(
                title: 'Nested search',
                searchState: AppBarSearchState(onSearch: onSearch),
                body: const SizedBox(),
              ),
            ),
          );
        },
        child: const Text('Open nested search'),
      ),
    );
  }
}

final _navigationItemsProvider =
    NotifierProvider<_NavigationItems, List<NavigationItem>>(
      _NavigationItems.new,
    );

class _NavigationItems extends Notifier<List<NavigationItem>> {
  @override
  List<NavigationItem> build() => const [];

  void set(List<NavigationItem> items) => state = items;
}

class _HomeTestProfiles extends Profiles {
  final List<Profile> initial;

  _HomeTestProfiles(this.initial);

  @override
  List<Profile> build() => initial;
}

class _InitRecorder extends StatefulWidget {
  const _InitRecorder({required this.label, required this.inits});

  final PageLabel label;
  final List<PageLabel> inits;

  @override
  State<_InitRecorder> createState() => _InitRecorderState();
}

class _InitRecorderState extends State<_InitRecorder> {
  @override
  void initState() {
    super.initState();
    widget.inits.add(widget.label);
  }

  @override
  Widget build(BuildContext context) => Text('page:${widget.label.name}');
}

class _TapCounter extends StatefulWidget {
  const _TapCounter({required this.label});

  final PageLabel label;

  @override
  State<_TapCounter> createState() => _TapCounterState();
}

class _TapCounterState extends State<_TapCounter> {
  var _taps = 0;

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      onTap: () => setState(() => _taps++),
      child: Text('${widget.label.name}:$_taps'),
    );
  }
}

class _NoopSetupAction extends SetupAction {
  @override
  void autoApplyProfile() {}
}

class _ProfileValidation extends ProfilesAction {
  final attempts = <String>[];
  FutureOr<String?> Function() validate = () => null;

  @override
  Future<String?> validateConfigWithData(List<int> data) async {
    attempts.add(String.fromCharCodes(data));
    return validate();
  }
}
