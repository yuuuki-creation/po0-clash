import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/proxies/card.dart';
import 'package:fl_clash/views/proxies/list.dart';
import 'package:fl_clash/views/views.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/context.dart';
import 'package:prism_ui/scaffold.dart';

import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';

void main() {
  Future<ProviderContainer> pumpExpanded(
    WidgetTester tester, {
    bool ready = false,
    int precedingGroups = 0,
  }) async {
    tester.view.physicalSize = const Size(500, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final profile = Profile.normal().copyWith(
      currentGroupName: 'Selector',
      selectedMap: {'Selector': 'Proxy 1'},
      unfoldSet: {'Selector'},
    );
    final group = Group(
      name: 'Selector',
      type: GroupType.Selector,
      hidden: false,
      now: 'Proxy 1',
      all: List.generate(
        160,
        (index) => Proxy(name: 'Proxy $index', type: 'Direct'),
      ),
    );
    final groups = [
      for (var i = 0; i < precedingGroups; i++)
        group.copyWith(name: 'Group $i'),
      group,
    ];
    final container = ProviderContainer(
      overrides: [
        if (ready) initProvider.overrideWithBuild((_, _) => true),
        proxiesStyleSettingProvider.overrideWithBuild(
          (_, _) => const ProxiesStyleProps(type: ProxiesType.list),
        ),
        profilesProvider.overrideWith(() => TestProfiles([profile])),
        currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
        currentGroupsStateProvider.overrideWithValue(
          GroupsState(value: groups),
        ),
        groupsProvider.overrideWithValue(groups),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container
        .read(viewSizeProvider.notifier)
        .update((_) => const Size(500, 1000));

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(child: ProxiesView()),
      ),
    );
    return container;
  }

  testWidgets('clearing an empty search while the previous list fades '
      'keeps each scrollbar on its own list', (tester) async {
    final container = await pumpExpanded(tester, ready: true);
    await tester.pumpAndSettle();
    await tester.tap(
      find.byTooltip(currentAppLocalizations.search).hitTestable().first,
    );
    await tester.pumpAndSettle();
    final field = find.byType(EditableText);
    final lists = find.byKey(proxiesListStoreKey);
    tester.widget<CustomScrollView>(lists).controller!.jumpTo(250);
    await tester.pumpAndSettle();

    await tester.enterText(field, 'no such proxy');
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    expect(container.read(proxiesListStateProvider).groups, isEmpty);
    await tester.enterText(field, '');
    await tester.pump();

    final views = tester.widgetList<CustomScrollView>(lists);
    expect(views, hasLength(2));
    for (final view in views) {
      expect(view.controller!.positions, hasLength(1));
    }
    await tester.pumpAndSettle();
    expect(tester.widget<CustomScrollView>(lists).controller!.offset, 250);
    expect(find.byType(ProxyCard), findsWidgets);
    expect(container.read(unfoldSetProvider), {'Selector'});
  });

  Future<(ProviderContainer, ScrollController)> pumpLeavingList(
    WidgetTester tester,
  ) async {
    final container = await pumpExpanded(
      tester,
      ready: true,
      precedingGroups: 6,
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.byTooltip(currentAppLocalizations.search).hitTestable().first,
    );
    await tester.pumpAndSettle();
    final controller = tester
        .widget<CustomScrollView>(find.byKey(proxiesListStoreKey))
        .controller!;
    final headers = find.byType(ListHeader);
    final offset =
        tester.getTopLeft(headers.last).dy -
        tester.getTopLeft(headers.first).dy;
    controller.jumpTo(offset - 32);
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(EditableText), 'no such proxy');
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    expect(container.read(proxiesListStateProvider).groups, isEmpty);
    expect(controller.offset, greaterThan(0));
    return (container, controller);
  }

  testWidgets('a fading list keeps the tapped header in place', (tester) async {
    final (container, controller) = await pumpLeavingList(tester);
    final offset = controller.offset;
    final header = find.byWidgetPredicate(
      (widget) => widget is ListHeader && widget.group.name == 'Selector',
    );
    await tester.tap(
      find
          .descendant(of: header, matching: find.text('Selector'))
          .hitTestable(),
    );
    await tester.pump();

    expect(container.read(unfoldSetProvider), isEmpty);
    expect(controller.offset, offset);
    await tester.pumpAndSettle();
  });

  testWidgets('a fading list locates its own selected proxy', (tester) async {
    final (_, controller) = await pumpLeavingList(tester);
    final offset = controller.offset;
    await tester.tap(
      find.byTooltip(currentAppLocalizations.scrollToSelected).hitTestable(),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 30));

    expect(controller.offset, greaterThan(offset));
    await tester.pumpAndSettle();
  });

  testWidgets('the list caches offscreen cards only after arrival', (
    tester,
  ) async {
    final container = await pumpExpanded(tester, ready: true);
    final list = find.descendant(
      of: find.byType(ProxiesListView),
      matching: find.byType(CustomScrollView),
    );
    final viewport = tester.getRect(list);
    final cards = find.byType(ProxyCard, skipOffstage: false);
    final initial = cards.evaluate().toSet();
    expect(initial, isNotEmpty);
    final hidden = initial.where((element) {
      final card = find.byWidget(element.widget, skipOffstage: false);
      return !viewport.overlaps(tester.getRect(card));
    });
    expect(hidden.length, 0);

    final position = tester.widget<CustomScrollView>(list).controller!.position;
    final extent = position.maxScrollExtent;
    var rebuilds = 0;
    final previous = debugOnRebuildDirtyWidget;
    debugOnRebuildDirtyWidget = (element, _) {
      if (initial.contains(element)) rebuilds++;
    };
    addTearDown(() => debugOnRebuildDirtyWidget = previous);
    await tester.pump();
    final partlyCached = cards.evaluate().length;
    expect(partlyCached, greaterThan(initial.length));
    await tester.pumpAndSettle();
    expect(cards.evaluate().length, greaterThan(partlyCached));
    expect(cards.evaluate().toSet(), containsAll(initial));
    expect(rebuilds, 0);
    expect(position.maxScrollExtent, extent);
    expect(position.pixels, 0);
    expect(container.read(unfoldSetProvider), {'Selector'});
  });

  testWidgets('the list scrolls its rows under the bar, pinning the header '
      'at its foot', (tester) async {
    await pumpExpanded(tester);
    await tester.pump();

    final barBottom = tester.getRect(find.byType(AppBar)).bottom;
    final contentTop = tester
        .element(find.byType(ListHeader))
        .contentTopPadding;
    expect(tester.getRect(find.byType(ListHeader)).top, contentTop);

    await tester.drag(find.byType(ProxyCard).first, const Offset(0, -300));
    await tester.pump();

    expect(tester.getRect(find.byType(ListHeader)).top, contentTop);
    expect(
      find
          .byType(ProxyCard)
          .evaluate()
          .map((element) => tester.getRect(find.byWidget(element.widget))),
      contains(
        predicate<Rect>(
          (rect) => rect.top < barBottom && rect.bottom > 0,
          'a card under the bar',
        ),
      ),
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('builds only the headers near the view and pins a far one '
      'once its rows reach the bar', (tester) async {
    tester.view.physicalSize = const Size(500, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final profile = Profile.normal().copyWith(unfoldSet: {'Far'});
    final groups = [
      for (var index = 0; index < 40; index++)
        Group(name: 'G$index', type: GroupType.Selector, hidden: false),
      Group(
        name: 'Far',
        type: GroupType.Selector,
        hidden: false,
        all: List.generate(
          160,
          (index) => Proxy(name: 'Proxy $index', type: 'Direct'),
        ),
      ),
    ];
    final container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(() => TestProfiles([profile])),
        currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
        currentGroupsStateProvider.overrideWithValue(
          GroupsState(value: groups),
        ),
        groupsProvider.overrideWithValue(groups),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container
        .read(viewSizeProvider.notifier)
        .update((_) => const Size(500, 1000));

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(child: ProxiesView()),
      ),
    );
    container
        .read(proxiesStyleSettingProvider.notifier)
        .update((state) => state.copyWith(type: ProxiesType.list));
    await tester.pump();

    expect(
      find.byType(ListHeader, skipOffstage: false).evaluate().length,
      lessThan(groups.length ~/ 2),
    );
    final pinned = find.byType(PinnedHeaderSliver, skipOffstage: false);
    expect(pinned.evaluate().length, lessThan(groups.length ~/ 2));

    final position = tester
        .state<ScrollableState>(find.byType(Scrollable).first)
        .position;
    final extent = position.maxScrollExtent;
    final first = tester.getRect(find.text('G0'));
    position.jumpTo(position.maxScrollExtent - 1000);
    await tester.pump();

    final far = find.ancestor(
      of: find.text('Far'),
      matching: find.byType(ListHeader),
    );
    expect(tester.getRect(far).top, tester.element(far).contentTopPadding);
    expect(find.text('G0', skipOffstage: false), findsNothing);
    expect(pinned.evaluate().length, lessThan(groups.length ~/ 2));
    expect(position.maxScrollExtent, extent);
    position.jumpTo(0);
    await tester.pump();
    expect(tester.getRect(find.text('G0')), first);
    expect(position.maxScrollExtent, extent);
    expect(tester.takeException(), isNull);
  });
}
