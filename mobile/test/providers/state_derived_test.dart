import 'dart:convert';

import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/common/app_ports.dart';
import 'package:fl_clash/common/cidr.dart';
import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/common/mitm_network.dart';
import 'package:fl_clash/common/system.dart';
import 'package:fl_clash/common/tray.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:fl_clash/views/navigation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:freezed_annotation/freezed_annotation.dart'
    show EqualUnmodifiableListView;
import 'package:prism_ui/prism_ui.dart';
import 'package:riverpod/riverpod.dart';

import '../helpers/test_profiles.dart';

void main() {
  late ProviderContainer container;

  setUp(() {
    navigationPort = navigation;
    addTearDown(() => navigationPort = null);
    container = ProviderContainer(
      overrides: [profilesProvider.overrideWith(TestProfiles.new)],
    );
  });

  tearDown(() {
    container.dispose();
  });

  test('group derivation sanitizes runtime state and respects clash mode', () {
    final groups = [
      const Group(
        name: 'Visible',
        type: GroupType.Selector,
        now: 'Selected',
        hidden: false,
        all: [Proxy(name: 'Selected', type: 'Direct', now: 'runtime')],
      ),
      const Group(name: 'Hidden', type: GroupType.Selector, hidden: true),
      Group(
        name: GroupName.GLOBAL.name,
        type: GroupType.Selector,
        hidden: true,
      ),
    ];
    container.read(groupsProvider.notifier).update((_) => groups);
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));

    final ruleGroups = container.read(currentGroupsStateProvider).value;
    expect(ruleGroups.map((group) => group.name), ['Visible']);
    expect(ruleGroups.single.now, isEmpty);
    expect(ruleGroups.single.all.single.now, isEmpty);

    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.global));
    expect(container.read(currentGroupsStateProvider).value, hasLength(3));

    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.direct));
    expect(container.read(currentGroupsStateProvider).value, isEmpty);
  });

  test('a GLOBAL group of the profile\'s own shows in rule mode', () {
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => [
            Group(
              name: GroupName.GLOBAL.name,
              type: GroupType.Selector,
              hidden: false,
            ),
          ],
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));

    expect(
      container
          .read(currentGroupsStateProvider)
          .value
          .map((group) => group.name),
      [GroupName.GLOBAL.name],
    );
  });

  test('group derivation ignores a change of selection only', () {
    Group group(String now, String nestedNow) => Group(
      name: 'Visible',
      type: GroupType.Selector,
      now: now,
      hidden: false,
      all: [
        const Proxy(name: 'Node', type: 'Direct'),
        Proxy(name: 'Auto', type: 'URLTest', now: nestedNow),
      ],
    );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    container.read(groupsProvider.notifier).update((_) => [group('Node', 'a')]);
    var notified = 0;
    container.listen(currentGroupsStateProvider, (_, _) => notified++);

    container.read(groupsProvider.notifier).update((_) => [group('Auto', 'b')]);
    container.read(currentGroupsStateProvider);

    expect(notified, 0);
  });

  test('hiding timed-out nodes leaves the rest of the group alone', () {
    const testUrl = 'https://default.test';
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => [
            const Group(
              name: 'Visible',
              type: GroupType.Selector,
              hidden: false,
              all: [
                Proxy(name: 'fast', type: 'ss'),
                Proxy(name: 'slow', type: 'ss'),
              ],
            ),
          ],
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(testUrl: testUrl));
    container
        .read(delayDataSourceProvider.notifier)
        .setDelay(const Delay(url: testUrl, name: 'slow', value: -1));

    expect(
      container.read(visibleGroupsStateProvider).value.single.all,
      hasLength(2),
    );

    container
        .read(proxiesStyleSettingProvider.notifier)
        .update((state) => state.copyWith(hideTimeoutProxies: true));
    expect(
      container
          .read(visibleGroupsStateProvider)
          .value
          .single
          .all
          .map((proxy) => proxy.name),
      ['fast'],
    );
  });

  test('hidden timed-out nodes follow test batches and cleared delays', () {
    const testUrl = 'https://default.test';
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(testUrl: testUrl));
    container
        .read(proxiesStyleSettingProvider.notifier)
        .update((state) => state.copyWith(hideTimeoutProxies: true));
    void setGroup(String now) {
      container
          .read(groupsProvider.notifier)
          .update(
            (_) => [
              Group(
                name: 'Visible',
                type: GroupType.Selector,
                now: now,
                hidden: false,
                all: const [
                  Proxy(name: 'a', type: 'ss'),
                  Proxy(name: 'b', type: 'ss'),
                  Proxy(name: 'c', type: 'ss'),
                ],
              ),
            ],
          );
    }

    Iterable<String> visibleNames() => container
        .read(visibleGroupsStateProvider)
        .value
        .single
        .all
        .map((proxy) => proxy.name);

    setGroup('a');
    expect(visibleNames(), ['a', 'b', 'c']);

    container
        .read(delayDataSourceProvider.notifier)
        .setDelay(const Delay(url: testUrl, name: 'b', value: -1));
    setGroup('c');
    expect(visibleNames(), ['a', 'b', 'c']);

    container.read(sortNumProvider.notifier).add();
    expect(visibleNames(), ['a', 'c']);

    container
        .read(delayDataSourceProvider.notifier)
        .setDelay(const Delay(url: testUrl, name: 'c', value: -1));
    setGroup('a');
    expect(visibleNames(), ['a', 'c']);

    container.read(delayDataSourceProvider.notifier).value = {};
    expect(visibleNames(), ['a', 'b', 'c']);
  });

  test('hiding timed-out nodes keeps the core pick, never empties a group', () {
    const testUrl = 'https://default.test';
    const nodes = [Proxy(name: 'a', type: 'ss'), Proxy(name: 'b', type: 'ss')];
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => [
            const Group(
              name: 'Auto',
              type: GroupType.URLTest,
              now: 'b',
              hidden: false,
              all: nodes,
            ),
            const Group(
              name: 'Balance',
              type: GroupType.LoadBalance,
              hidden: false,
              all: nodes,
            ),
          ],
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(testUrl: testUrl));
    for (final node in nodes) {
      container
          .read(delayDataSourceProvider.notifier)
          .setDelay(Delay(url: testUrl, name: node.name, value: -1));
    }
    container
        .read(proxiesStyleSettingProvider.notifier)
        .update((state) => state.copyWith(hideTimeoutProxies: true));

    final groups = container.read(visibleGroupsStateProvider).value;
    expect(groups.first.all.map((proxy) => proxy.name), ['b']);
    expect(groups.last.all.map((proxy) => proxy.name), ['a', 'b']);
  });

  test('hiding timed-out nodes keeps a group listed in another', () {
    const testUrl = 'https://default.test';
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => const [
            Group(
              name: 'Proxy',
              type: GroupType.Selector,
              now: 'a',
              hidden: false,
              all: [
                Proxy(name: 'a', type: 'ss'),
                Proxy(name: 'HK', type: 'Selector'),
              ],
            ),
            Group(
              name: 'HK',
              type: GroupType.Selector,
              now: 'b',
              hidden: true,
              all: [Proxy(name: 'b', type: 'ss')],
            ),
          ],
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(testUrl: testUrl));
    container
        .read(delayDataSourceProvider.notifier)
        .setDelay(const Delay(url: testUrl, name: 'b', value: -1));
    container
        .read(proxiesStyleSettingProvider.notifier)
        .update((state) => state.copyWith(hideTimeoutProxies: true));

    expect(
      container
          .read(visibleGroupsStateProvider)
          .value
          .single
          .all
          .map((proxy) => proxy.name),
      ['a', 'HK'],
    );
  });

  test('a search whose matches all timed out keeps them and their group', () {
    const testUrl = 'https://default.test';
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => const [
            Group(
              name: 'Proxy',
              type: GroupType.Selector,
              now: 'JP',
              hidden: false,
              all: [
                Proxy(name: 'HK 01', type: 'ss'),
                Proxy(name: 'HK 02', type: 'ss'),
                Proxy(name: 'JP', type: 'ss'),
              ],
            ),
          ],
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(testUrl: testUrl));
    container
        .read(proxiesStyleSettingProvider.notifier)
        .update((state) => state.copyWith(hideTimeoutProxies: true));
    final delays = container.read(delayDataSourceProvider.notifier);
    delays.setDelay(const Delay(url: testUrl, name: 'HK 01', value: -1));
    delays.setDelay(const Delay(url: testUrl, name: 'HK 02', value: -1));

    List<String> names(String query) => [
      for (final proxy
          in container.read(filterGroupsStateProvider(query)).value.single.all)
        proxy.name,
    ];

    expect(names(''), ['JP']);
    expect(names('hk'), ['HK 01', 'HK 02']);

    delays.setDelay(const Delay(url: testUrl, name: 'HK 02', value: 80));
    container.read(sortNumProvider.notifier).add();
    expect(names('hk'), ['HK 02']);
  });

  test('search narrows, widens, and refreshes when groups change', () {
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => const [
            Group(
              name: 'Proxy',
              type: GroupType.Selector,
              hidden: false,
              all: [
                Proxy(name: 'HK 01', type: 'ss'),
                Proxy(name: 'HK 02', type: 'vmess'),
                Proxy(name: 'JP', type: 'ss'),
              ],
            ),
          ],
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));

    List<String> names(String query) => [
      for (final proxy
          in container.read(filterGroupsStateProvider(query)).value.single.all)
        proxy.name,
    ];

    expect(names('h'), ['HK 01', 'HK 02']);
    expect(names('HK'), ['HK 01', 'HK 02']);
    expect(names('hk vmess'), ['HK 02']);
    expect(names('hk'), ['HK 01', 'HK 02']);

    container
        .read(groupsProvider.notifier)
        .update(
          (_) => const [
            Group(
              name: 'Proxy',
              type: GroupType.Selector,
              hidden: false,
              all: [Proxy(name: 'HK 09', type: 'ss')],
            ),
          ],
        );
    expect(names('hk'), ['HK 09']);
  });

  test('currentGroupsState preserves stable list identity across reads', () {
    final shared = EqualUnmodifiableListView<Proxy>(const [
      Proxy(name: 'Leaf A', type: 'ss'),
      Proxy(name: 'Leaf B', type: 'ss'),
    ]);
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => [
            Group(
              name: 'Proxy',
              type: GroupType.Selector,
              hidden: false,
              now: 'Leaf A',
              all: shared,
            ),
          ],
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));

    final state = container.read(currentGroupsStateProvider);
    expect(identical(state.value, state.value), isTrue);
    expect(identical(state.value.single.all, shared), isTrue);
  });

  test('the navigation learns of proxies without keeping the groups shown', () {
    container.read(initProvider.notifier).value = true;
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => const [
            Group(name: 'Hidden', type: GroupType.Selector, hidden: true),
          ],
        );
    final subscription = container.listen(
      navigationItemsStateProvider,
      (_, _) {},
    );
    addTearDown(subscription.close);
    bool listsProxies() => subscription.read().value.any(
      (item) => item.label == PageLabel.proxies && item.modes.isNotEmpty,
    );

    expect(listsProxies(), isFalse);
    container
        .read(groupsProvider.notifier)
        .update(
          (groups) => [
            ...groups,
            const Group(name: 'Shown', type: GroupType.Selector, hidden: false),
          ],
        );
    expect(listsProxies(), isTrue);
    expect(container.read(currentGroupsStateProvider.exists), isFalse);
  });

  group('the dock while the app starts', () {
    Group group(String name, {bool hidden = false}) =>
        Group(name: name, type: GroupType.Selector, hidden: hidden);

    ({ProviderContainer container, List<List<PageLabel>> dock}) startUp({
      Mode mode = Mode.rule,
    }) {
      final started = ProviderContainer(
        overrides: [
          ...buildConfigOverrides(
            Config(
              themeProps: const ThemeProps(),
              appSettingProps: const AppSettingProps(openLogs: true),
              patchClashConfig: defaultClashConfig.copyWith(mode: mode),
            ),
          ),
          profilesProvider.overrideWith(
            () => TestProfiles([Profile.normal(label: 'saved')]),
          ),
        ],
      );
      addTearDown(started.dispose);
      started.read(viewSizeProvider.notifier).value = const Size(400, 800);
      final dock = <List<PageLabel>>[];
      started.listen(currentNavigationItemsStateProvider, (_, next) {
        dock.add([for (final item in next.value) item.label]);
      }, fireImmediately: true);
      return (container: started, dock: dock);
    }

    test('keeps the proxies item from the saved profile until init ends, by '
        'which time the groups are in', () async {
      final run = startUp();
      expect(run.dock.single, contains(PageLabel.proxies));

      await pumpEventQueue();
      run.container.read(groupsProvider.notifier).value = [group('Proxy')];
      await pumpEventQueue();
      run.container.read(initProvider.notifier).value = true;
      await pumpEventQueue();

      expect(
        run.dock.every((items) => items.contains(PageLabel.proxies)),
        isTrue,
      );
      expect(run.dock.last, run.dock.first);
    });

    test('drops the proxies item when init ends without any group', () async {
      final run = startUp();

      await pumpEventQueue();
      run.container.read(initProvider.notifier).value = true;
      await pumpEventQueue();

      expect(run.dock.map((items) => items.contains(PageLabel.proxies)), [
        true,
        false,
      ]);
    });

    test('never shows the proxies item in direct mode', () async {
      final run = startUp(mode: Mode.direct);

      await pumpEventQueue();
      run.container.read(initProvider.notifier).value = true;
      await pumpEventQueue();
      run.container.read(groupsProvider.notifier).value = [group('Proxy')];
      await pumpEventQueue();

      expect(
        run.dock.any((items) => items.contains(PageLabel.proxies)),
        isFalse,
      );
    });

    test('a rejected config, for which the core reports only the hidden '
        'GLOBAL, hides the proxies item in rule mode once init ends', () async {
      final run = startUp();

      await pumpEventQueue();
      run.container.read(groupsProvider.notifier).value = [
        group('GLOBAL', hidden: true),
      ];
      await pumpEventQueue();
      expect(run.dock.last, contains(PageLabel.proxies));
      run.container.read(initProvider.notifier).value = true;
      await pumpEventQueue();

      expect(run.dock.map((items) => items.contains(PageLabel.proxies)), [
        true,
        false,
      ]);
    });

    for (final (mode, kept) in [(Mode.rule, false), (Mode.global, true)]) {
      test('switching to a config without groups, for which the core reports '
          'only GLOBAL, ${kept ? 'keeps' : 'drops'} the proxies item in '
          '${mode.name} mode', () async {
        final run = startUp(mode: mode);
        run.container.read(initProvider.notifier).value = true;
        run.container.read(groupsProvider.notifier).value = [group('Proxy')];
        await pumpEventQueue();
        expect(run.dock.last, contains(PageLabel.proxies));
        run.dock.clear();

        run.container.read(groupsProvider.notifier).value = [
          group('GLOBAL', hidden: true),
        ];
        await pumpEventQueue();

        expect(
          run.dock.map((items) => items.contains(PageLabel.proxies)),
          kept ? isEmpty : [false],
        );
        expect(
          run.container
              .read(currentNavigationItemsStateProvider)
              .value
              .any((item) => item.label == PageLabel.proxies),
          kept,
        );
      });
    }
  });

  test('navigation providers select items for width and current page', () {
    container
        .read(viewSizeProvider.notifier)
        .update((_) => Size(maxMobileWidth.toDouble(), 800));
    final mobile = container.read(currentNavigationItemsStateProvider).value;
    expect(
      mobile.map((item) => item.label),
      containsAll([PageLabel.dashboard, PageLabel.profiles, PageLabel.tools]),
    );
    expect(
      mobile.map((item) => item.label),
      isNot(contains(PageLabel.requests)),
    );

    container
        .read(viewSizeProvider.notifier)
        .update((_) => const Size(1200, 800));
    container
        .read(currentPageLabelProvider.notifier)
        .toPage(PageLabel.requests);
    final desktop = container.read(navigationStateProvider);
    expect(desktop.viewMode, ViewMode.desktop);
    expect(desktop.currentIndex, greaterThan(0));
    expect(
      desktop.navigationItems[desktop.currentIndex].label,
      PageLabel.requests,
    );

    container
        .read(currentPageLabelProvider.notifier)
        .toPage(PageLabel.resources);
    expect(container.read(navigationStateProvider).currentIndex, 0);
  });

  test('home pages keep desktop stacks only while the destination exists', () {
    container.listen(homePagesProvider, (_, _) {});
    final stacks = container.read(stackedDestinationsProvider.notifier);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(openLogs: true));
    stacks.setStacked(PageLabel.logs, true);
    stacks.setStacked(PageLabel.tools, true);
    container.read(viewSizeProvider.notifier).value = const Size(500, 800);
    List<PageLabel> pages() => [
      for (final item in container.read(homePagesProvider).value) item.label,
    ];
    expect(pages(), contains(PageLabel.logs));
    expect(pages().where((label) => label == PageLabel.tools), hasLength(1));
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(openLogs: false));
    expect(pages(), isNot(contains(PageLabel.logs)));
    expect(container.read(stackedDestinationsProvider), {PageLabel.tools});
  });

  test('requests joins the mobile bar only while HTTP is captured, and '
      'stays in the desktop sidebar either way', () {
    container
        .read(currentPageLabelProvider.notifier)
        .toPage(PageLabel.requests);
    List<PageLabel> bar() => [
      for (final item
          in container.read(currentNavigationItemsStateProvider).value)
        item.label,
    ];
    List<PageLabel> tools() => [
      for (final item
          in container.read(moreToolsSelectorStateProvider).navigationItems)
        item.label,
    ];

    for (final enable in [false, true]) {
      for (final capture in [false, true]) {
        container
            .read(patchClashConfigProvider.notifier)
            .update(
              (state) => state.copyWith(
                mitm: state.mitm.copyWith(enable: enable, capture: capture),
              ),
            );
        final reason = 'decrypting: $enable, capturing: $capture';
        final joinsBar = enable && capture;

        container
            .read(viewSizeProvider.notifier)
            .update((_) => Size(maxMobileWidth.toDouble(), 800));
        expect(bar().contains(PageLabel.requests), joinsBar, reason: reason);
        expect(tools().contains(PageLabel.requests), !joinsBar, reason: reason);
        expect(
          container.read(shownPageLabelProvider),
          joinsBar ? PageLabel.requests : bar().first,
          reason: reason,
        );

        container
            .read(viewSizeProvider.notifier)
            .update((_) => const Size(1200, 800));
        expect(bar(), contains(PageLabel.requests), reason: reason);
        expect(
          container.read(shownPageLabelProvider),
          PageLabel.requests,
          reason: reason,
        );
      }
    }
  });

  test('usage leaves the desktop sidebar for the tools list while traffic '
      'statistics are off', () {
    final subscription = container.listen(
      currentNavigationItemsStateProvider,
      (_, _) {},
    );
    addTearDown(subscription.close);
    List<PageLabel> bar() => [
      for (final item in subscription.read().value) item.label,
    ];
    List<PageLabel> tools() => [
      for (final item
          in container.read(moreToolsSelectorStateProvider).navigationItems)
        item.label,
    ];
    container.read(currentPageLabelProvider.notifier).toPage(PageLabel.usage);

    for (final recording in [true, false, true]) {
      container
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(trafficStatistics: recording));
      final reason = 'recording: $recording';

      container
          .read(viewSizeProvider.notifier)
          .update((_) => const Size(1200, 800));
      expect(bar().contains(PageLabel.usage), recording, reason: reason);
      expect(tools().contains(PageLabel.usage), !recording, reason: reason);
      expect(
        container.read(shownPageLabelProvider),
        recording ? PageLabel.usage : PageLabel.dashboard,
        reason: reason,
      );

      container
          .read(viewSizeProvider.notifier)
          .update((_) => Size(maxMobileWidth.toDouble(), 800));
      expect(bar(), isNot(contains(PageLabel.usage)), reason: reason);
      expect(tools(), contains(PageLabel.usage), reason: reason);
    }
  });

  test('layout and page state providers compose their dependencies', () {
    final profile = Profile.normal(label: 'Primary');
    _profiles(container).replace([profile]);
    container.read(currentProfileIdProvider.notifier).update((_) => profile.id);
    container
        .read(viewSizeProvider.notifier)
        .update((_) => const Size(1000, 800));
    container.read(sideWidthProvider.notifier).update((_) => 200);

    final profiles = container.read(profilesStateProvider);
    expect(profiles.profiles.single.label, 'Primary');
    expect(profiles.currentProfileId, profile.id);

    final dashboard = container.read(dashboardStateProvider);
    expect(dashboard.dashboardWidgets, isNotEmpty);
  });

  test(
    'proxy list and tab providers filter groups and preserve selections',
    () {
      final profile = Profile.normal().copyWith(
        currentGroupName: 'Group B',
        unfoldSet: {'Group A'},
      );
      final groups = [
        const Group(
          name: 'Group A',
          type: GroupType.Selector,
          hidden: false,
          all: [
            Proxy(name: 'Alpha', type: 'Direct'),
            Proxy(name: 'Beta', type: 'Direct'),
          ],
        ),
        const Group(
          name: 'Group B',
          type: GroupType.URLTest,
          hidden: false,
          testUrl: 'https://group.test',
          all: [Proxy(name: 'Gamma', type: 'Direct')],
        ),
      ];
      _profiles(container).replace([profile]);
      container
          .read(currentProfileIdProvider.notifier)
          .update((_) => profile.id);
      container.read(groupsProvider.notifier).update((_) => groups);
      container
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith(mode: Mode.rule));
      container
          .read(viewSizeProvider.notifier)
          .update((_) => const Size(900, 800));

      expect(container.read(filterGroupsStateProvider('')).value, hasLength(2));
      final filtered = container.read(filterGroupsStateProvider('ALP')).value;
      expect(filtered, hasLength(1));
      expect(filtered.single.all.single.name, 'Alpha');

      container
          .read(queryProvider(QueryTag.proxies).notifier)
          .update((_) => 'ga');
      final list = container.read(proxiesListStateProvider);
      expect(list.groups.single.name, 'Group B');
      expect(list.currentUnfoldSet, {'Group A'});

      final tab = container.read(proxiesTabStateProvider);
      expect(tab.currentGroupName, 'Group B');
      expect(tab.groups.single.all.single.name, 'Gamma');
      final controller = container.read(proxiesTabControllerStateProvider);
      expect(controller.groupNames, ['Group B']);
      expect(controller.currentGroupName, 'Group B');
    },
  );

  test('proxy search matches the proxy type and needs every term', () {
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => const [
            Group(
              name: 'Group A',
              type: GroupType.Selector,
              hidden: false,
              all: [
                Proxy(name: 'HK 01', type: 'Vmess'),
                Proxy(name: 'HK 02', type: 'Trojan'),
                Proxy(name: 'JP 01', type: 'Trojan'),
              ],
            ),
          ],
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));

    List<String> names(String query) => [
      for (final proxy
          in container.read(filterGroupsStateProvider(query)).value.single.all)
        proxy.name,
    ];

    expect(names('trojan'), ['HK 02', 'JP 01']);
    expect(names('hk TROJAN'), ['HK 02']);
    expect(container.read(filterGroupsStateProvider('hk jp')).value, isEmpty);
  });

  test('runtime, VPN, and tray states follow live state', () async {
    container
        .read(runTimeProvider.notifier)
        .update((_) => DateTime(2026).millisecondsSinceEpoch);
    container
        .read(networkSettingProvider.notifier)
        .update(
          (state) => state.copyWith(
            systemProxy: false,
            bypassDomain: const ['localhost'],
          ),
        );
    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(
            mixedPort: 8899,
            mode: Mode.global,
            tun: state.tun.copyWith(enable: true),
          ),
        );
    container
        .read(tunAuthorizationStateProvider.notifier)
        .update((_) => TunGrant(null));

    final proxy = container.read(proxyStateProvider);
    expect(proxy.isStart, isTrue);
    expect(proxy.systemProxy, isFalse);
    expect(proxy.bassDomain, ['localhost']);
    expect(proxy.port, 8899);
    expect(container.read(isStartProvider), isTrue);

    final tray = container.read(trayStateProvider);
    expect(tray.mode, Mode.global);
    expect(tray.port, 8899);
    expect(tray.tunEnable, isTrue);
    expect(tray.isStart, isTrue);

    container
        .read(tunAuthorizationStateProvider.notifier)
        .update((_) => const TunDisabled());
    expect(container.read(trayStateProvider).tunEnable, isTrue);
    expect(container.read(patchClashConfigProvider).tun.enable, isTrue);

    final vpn = await container.read(vpnOptionsProvider.future);
    expect(vpn.port, 8899);
    expect(vpn.bypassDomain, ['localhost']);

    container.read(excludeSSIDsProvider.notifier).update((_) => ['Office']);
    container.read(currentSSIDProvider.notifier).update((_) => 'Office');
    expect(container.read(suspendProvider), isTrue);
    expect(container.read(proxyStateProvider).isStart, isFalse);
  });

  test('a Developer build keeps every host integration off', () async {
    loadAppLocalizations(const Locale('en'));
    final scoped = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        isDeveloperBuildProvider.overrideWithValue(true),
      ],
    );
    addTearDown(scoped.dispose);
    scoped.listen(sharedStateProvider, (_, _) {});
    scoped.read(runTimeProvider.notifier).update((_) => 1);
    scoped
        .read(networkSettingProvider.notifier)
        .update((state) => state.copyWith(systemProxy: true));
    scoped
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(tun: state.tun.copyWith(enable: true)),
        );
    scoped
        .read(tunAuthorizationStateProvider.notifier)
        .update((_) => TunGrant(null));
    scoped
        .read(vpnSettingProvider.notifier)
        .update((state) => state.copyWith(enable: true, systemProxy: true));

    scoped
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(showTrayTitle: true));
    scoped.listen(trayStateProvider, (_, _) {});
    scoped
        .read(hotKeyActionsProvider.notifier)
        .update(
          (_) => const [
            HotKeyAction(
              action: HotAction.view,
              key: 1,
              modifiers: {KeyboardModifier.control},
            ),
          ],
        );

    final tray = scoped.read(trayStateProvider);
    expect(tray.developerBuild, isTrue);
    expect(tray.showTrayTitle, isTrue);
    expect(tray.hotKeys.keys, [HotAction.view]);
    expect(scoped.read(trayTitleStateProvider).showTrayTitle, isTrue);
    await scoped.read(vpnOptionsProvider.future);
    final vpnOptions = scoped.read(sharedStateProvider).vpnOptions!;
    expect(vpnOptions.enable, isFalse);
    expect(vpnOptions.systemProxy, isFalse);
  });

  test('the shared state carries the controller a native start replays, '
      'and a Developer build keeps it closed', () {
    loadAppLocalizations(const Locale('en'));
    ProviderContainer scopedWith({required bool developerBuild}) {
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          isDeveloperBuildProvider.overrideWithValue(developerBuild),
          hostCredentialProvider.overrideWithValue('h:s'),
        ],
      );
      addTearDown(scoped.dispose);
      scoped.listen(sharedStateProvider, (_, _) {});
      scoped
          .read(patchClashConfigProvider.notifier)
          .update(
            (state) => state.copyWith(
              externalController: ExternalControllerStatus.open,
              externalControllerCors: true,
              secret: 's',
            ),
          );
      return scoped;
    }

    final open = scopedWith(developerBuild: false).read(sharedStateProvider);
    expect(open.externalController, '127.0.0.1:9090');
    expect(open.externalControllerCors, isTrue);
    expect(open.toJson(), isNot(contains('secret')));
    final safe = scopedWith(developerBuild: true).read(sharedStateProvider);
    expect(safe.externalController, '');
  });

  test('the shared state tells the service whether MITM is on', () {
    loadAppLocalizations(const Locale('en'));
    final scoped = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        mitmModuleNetworkProvider.overrideWith(
          (ref) async => const MitmNetwork(),
        ),
      ],
    );
    addTearDown(scoped.dispose);
    scoped.listen(sharedStateProvider, (_, _) {});
    expect(scoped.read(sharedStateProvider).mitm, isFalse);

    scoped
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(mitm: state.mitm.copyWith(enable: true)),
        );
    expect(scoped.read(sharedStateProvider).mitm, isTrue);
    expect(scoped.read(sharedStateProvider).toJson()['mitm'], isTrue);
  });

  test('selection and delay providers resolve groups and profile state', () {
    final profile = Profile.normal().copyWith(
      selectedMap: {'Selector': 'Leaf'},
      unfoldSet: {'Selector'},
    );
    const groups = [
      Group(
        name: 'Selector',
        type: GroupType.Selector,
        all: [Proxy(name: 'Leaf', type: 'Direct')],
      ),
    ];
    _profiles(container).replace([profile]);
    container.read(currentProfileIdProvider.notifier).update((_) => profile.id);
    container.read(groupsProvider.notifier).update((_) => groups);
    container
        .read(delayDataSourceProvider.notifier)
        .setDelay(
          const Delay(
            name: 'Leaf',
            url: 'https://www.gstatic.com/generate_204',
            value: 42,
          ),
        );

    expect(container.read(selectedMapProvider), {'Selector': 'Leaf'});
    expect(container.read(unfoldSetProvider), {'Selector'});
    expect(container.read(proxyNameProvider('Selector')), 'Leaf');
    expect(container.read(selectedProxyNameProvider('Selector')), 'Leaf');
    expect(
      container.read(realSelectedProxyStateProvider('Selector')).proxyName,
      'Leaf',
    );
    expect(container.read(delayProvider(proxyName: 'Selector')), 42);
  });

  test('tray delays follow the listed groups and their test URLs', () {
    const probeUrl = 'https://probe.example/204';
    container
        .read(groupsProvider.notifier)
        .update(
          (_) => const [
            Group(
              name: 'Selector',
              type: GroupType.Selector,
              hidden: false,
              all: [
                Proxy(name: 'Leaf', type: 'Direct'),
                Proxy(name: 'Idle', type: 'Direct'),
              ],
            ),
            Group(
              name: 'Probe',
              type: GroupType.URLTest,
              hidden: false,
              testUrl: probeUrl,
              all: [Proxy(name: 'Leaf', type: 'Direct')],
            ),
          ],
        );
    container.read(delayDataSourceProvider.notifier)
      ..setDelay(const Delay(name: 'Leaf', url: defaultTestUrl, value: 42))
      ..setDelay(const Delay(name: 'Leaf', url: probeUrl, value: -1));

    final delays = container.read(trayDelaysProvider);
    expect(delays.of('Selector'), {'Leaf': 42});
    expect(delays.of('Probe'), {'Leaf': -1});
  });

  test('tray delays resolve nested groups and ignore orphan entries', () {
    const autoUrl = 'https://auto.test';
    final container = ProviderContainer(
      overrides: [profilesProvider.overrideWith(TestProfiles.new)],
    );
    addTearDown(container.dispose);
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    container.read(groupsProvider.notifier).value = const [
      Group(
        name: 'Main',
        type: GroupType.Selector,
        hidden: false,
        all: [
          Proxy(name: 'Auto', type: 'URLTest'),
          Proxy(name: 'DirectLeaf', type: 'Direct'),
          Proxy(name: 'ZeroLeaf', type: 'Direct'),
        ],
      ),
      Group(
        name: 'Auto',
        type: GroupType.URLTest,
        hidden: true,
        now: 'FastNode',
        testUrl: autoUrl,
        all: [Proxy(name: 'FastNode', type: 'ss')],
      ),
    ];
    container.read(delayDataSourceProvider.notifier)
      ..setDelay(
        const Delay(name: 'DirectLeaf', url: defaultTestUrl, value: 33),
      )
      ..setDelay(const Delay(name: 'ZeroLeaf', url: defaultTestUrl, value: 0))
      ..setDelay(const Delay(name: 'Orphan', url: defaultTestUrl, value: 77))
      ..setDelay(const Delay(name: 'Auto', url: defaultTestUrl, value: 999))
      ..setDelay(const Delay(name: 'FastNode', url: autoUrl, value: 18));

    final delays = container.read(trayDelaysProvider);
    expect(delays.of('Main'), {'DirectLeaf': 33, 'Auto': 18});
  });

  test('tray delays match across both sparse and orphan-heavy delay maps', () {
    const autoUrl = 'https://auto.test';
    final container = ProviderContainer(
      overrides: [profilesProvider.overrideWith(TestProfiles.new)],
    );
    addTearDown(container.dispose);
    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: Mode.rule));
    final sparseMembers = [
      const Proxy(name: 'Auto', type: 'URLTest'),
      const Proxy(name: 'UnmeasuredAuto', type: 'URLTest'),
      const Proxy(name: 'DirectLeaf', type: 'Direct'),
      const Proxy(name: 'ZeroLeaf', type: 'Direct'),
      for (var i = 0; i < 20; i++) Proxy(name: 'Node-$i', type: 'ss'),
    ];
    container.read(groupsProvider.notifier).value = [
      Group(
        name: 'Main',
        type: GroupType.Selector,
        hidden: false,
        all: sparseMembers,
      ),
      const Group(
        name: 'Secondary',
        type: GroupType.Selector,
        hidden: false,
        all: [Proxy(name: 'SecondLeaf', type: 'ss')],
      ),
      const Group(
        name: 'Auto',
        type: GroupType.URLTest,
        hidden: true,
        now: 'FastNode',
        testUrl: autoUrl,
        all: [Proxy(name: 'FastNode', type: 'ss')],
      ),
      const Group(
        name: 'UnmeasuredAuto',
        type: GroupType.URLTest,
        hidden: true,
        now: 'UnknownNode',
        testUrl: autoUrl,
        all: [Proxy(name: 'UnknownNode', type: 'ss')],
      ),
    ];

    container.read(delayDataSourceProvider.notifier).value = {
      defaultTestUrl: {
        'DirectLeaf': 33,
        'SecondLeaf': 55,
        'ZeroLeaf': 0,
        'Orphan-0': 77,
        'Auto': 999,
        'UnmeasuredAuto': 888,
      },
      autoUrl: {'FastNode': 18},
    };
    final sparse = container.read(trayDelaysProvider);
    expect(sparse.of('Main'), {'DirectLeaf': 33, 'SecondLeaf': 55, 'Auto': 18});

    container.read(delayDataSourceProvider.notifier).value = {
      defaultTestUrl: {
        'DirectLeaf': 33,
        'SecondLeaf': 55,
        'ZeroLeaf': 0,
        'Auto': 999,
        'UnmeasuredAuto': 888,
        for (var i = 0; i < 200; i++) 'Orphan-$i': 77 + i,
      },
      autoUrl: {'FastNode': 18},
    };
    container.invalidate(trayDelaysProvider);
    final orphanHeavy = container.read(trayDelaysProvider);
    expect(orphanHeavy.of('Main'), sparse.of('Main'));
    expect(orphanHeavy.of('Secondary'), sparse.of('Secondary'));
  });

  test('tray delays keep one table per test URL', () {
    final container = ProviderContainer(
      overrides: [profilesProvider.overrideWith(TestProfiles.new)],
    );
    addTearDown(container.dispose);
    const nodes = [Proxy(name: 'A', type: 'Direct')];
    container.read(groupsProvider.notifier).value = const [
      Group(name: 'G1', type: GroupType.Selector, hidden: false, all: nodes),
      Group(name: 'G2', type: GroupType.Selector, hidden: false, all: nodes),
    ];
    container
        .read(delayDataSourceProvider.notifier)
        .setDelay(const Delay(name: 'A', url: defaultTestUrl, value: 42));

    final delays = container.read(trayDelaysProvider);

    expect(delays.byUrl, {
      defaultTestUrl: {'A': 42},
    });
    expect(delays.of('G1'), {'A': 42});
  });

  test('a tray without group menus leaves the shown groups uncomputed', () {
    final container = ProviderContainer(
      overrides: [profilesProvider.overrideWith(TestProfiles.new)],
    );
    addTearDown(container.dispose);
    addTearDown(() => trayPort = null);
    container.read(groupsProvider.notifier).value = const [
      Group(
        name: 'G',
        type: GroupType.Selector,
        hidden: false,
        all: [Proxy(name: 'A', type: 'Direct')],
      ),
    ];

    trayPort = AppTray.forPlatform(isMacOS: false, isWindows: true);
    final plain = container.listen(trayStateProvider, (_, _) {});
    expect(plain.read().groups, isEmpty);
    expect(container.read(currentGroupsStateProvider.exists), isFalse);
    expect(container.read(selectedProxyNameProvider('G').exists), isFalse);
    plain.close();

    trayPort = AppTray.forPlatform(isMacOS: true, isWindows: false);
    container.invalidate(trayStateProvider);
    final listed = container.listen(trayStateProvider, (_, _) {});
    expect(listed.read().groups.map((group) => group.name), ['G']);
  });

  test('a hidden tray title does not follow the traffic', () {
    final container = ProviderContainer(
      overrides: [profilesProvider.overrideWith(TestProfiles.new)],
    );
    addTearDown(container.dispose);
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(showTrayTitle: false));
    var titles = 0;
    container.listen(trayTitleStateProvider, (_, _) => titles++);

    container
        .read(trafficsProvider.notifier)
        .addTraffic(const Traffic(up: 1, down: 2));
    container.read(trayTitleStateProvider);
    expect(titles, 0);

    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(showTrayTitle: true));
    container.read(trayTitleStateProvider);
    container
        .read(trafficsProvider.notifier)
        .addTraffic(const Traffic(up: 3, down: 4));

    expect(
      container.read(trayTitleStateProvider).traffic,
      const Traffic(up: 3, down: 4),
    );
    expect(titles, 2);
  });

  testWidgets('tray delays take a burst of results once per window', (
    tester,
  ) async {
    final container = ProviderContainer(
      overrides: [profilesProvider.overrideWith(TestProfiles.new)],
    );
    addTearDown(container.dispose);
    final nodes = [
      for (var i = 0; i < 10; i++) Proxy(name: 'N$i', type: 'Direct'),
    ];
    container.read(groupsProvider.notifier).value = [
      Group(name: 'G', type: GroupType.Selector, hidden: false, all: nodes),
    ];
    final seen = <int>[];
    container.listen(
      trayDelaysProvider,
      (_, next) => seen.add(next.of('G').length),
    );

    for (final node in nodes) {
      container
          .read(delayDataSourceProvider.notifier)
          .setDelay(Delay(name: node.name, url: defaultTestUrl, value: 42));
      await tester.pump(const Duration(milliseconds: 20));
    }
    expect(seen, isEmpty);
    await tester.pump(renderThrottleDuration);

    expect(seen, [nodes.length]);
  });

  test('tray hotkeys leave out bindings that cannot fire', () {
    container.listen(trayStateProvider, (_, _) {});
    container
        .read(hotKeyActionsProvider.notifier)
        .update(
          (_) => const [
            HotKeyAction(
              action: HotAction.view,
              key: 1,
              modifiers: {KeyboardModifier.control},
            ),
            HotKeyAction(
              action: HotAction.start,
              key: 2,
              modifiers: {KeyboardModifier.capsLock},
            ),
            HotKeyAction(
              action: HotAction.tun,
              key: 3,
              modifiers: {KeyboardModifier.control},
            ),
          ],
        );
    container.read(hotKeyFailuresProvider.notifier).value = {
      HotAction.tun: 'taken',
    };

    expect(container.read(trayStateProvider).hotKeys.keys, [HotAction.view]);
  });

  test('theme and simple derived providers cover fallback branches', () {
    expect(container.read(currentBrightnessProvider), Brightness.dark);
    container
        .read(systemBrightnessProvider.notifier)
        .update((_) => Brightness.light);
    container
        .read(themeSettingProvider.notifier)
        .update((state) => state.copyWith(themeMode: ThemeMode.system));
    expect(container.read(currentBrightnessProvider), Brightness.light);

    final fallback = container.read(
      genColorSchemeProvider(Brightness.light, ignoreConfig: true),
    );
    expect(fallback.brightness, Brightness.light);
    final explicit = container.read(
      genColorSchemeProvider(Brightness.dark, color: const Color(0xFF9C27B0)),
    );
    expect(explicit.brightness, Brightness.dark);

    expect(
      container.read(realTestUrlProvider('https://custom.test')),
      'https://custom.test',
    );
  });

  test('a color scheme outlives the provider that generated it', () {
    final provider = genColorSchemeProvider(
      Brightness.dark,
      color: const Color(0xFF009688),
    );
    final first = container.read(provider);
    container.invalidate(provider);

    expect(container.read(provider), same(first));

    container
        .read(themeSettingProvider.notifier)
        .update((state) => state.copyWith(colorStyle: ColorStyle.soft));
    expect(container.read(provider), isNot(same(first)));
  });

  test('hotkey, profile, and extend providers expose defaults', () {
    const action = HotKeyAction(
      action: HotAction.start,
      key: 1,
      modifiers: {KeyboardModifier.control},
    );
    container.read(hotKeyActionsProvider.notifier).update((_) => [action]);
    expect(container.read(getHotKeyActionProvider(HotAction.start)), action);
    expect(
      container.read(getHotKeyActionProvider(HotAction.tun)).action,
      HotAction.tun,
    );

    final profile = Profile.normal();
    _profiles(container).replace([profile]);
    expect(container.read(profileProvider(profile.id)), profile);

    expect(
      container.read(accessControlStateProvider),
      const AccessControlProps(),
    );
  });

  test(
    'a custom profile is no proxy provider and has no config file',
    () async {
      final subscription = Profile.normal(label: 'Sub');
      final file = Profile.normal(label: 'File');
      final custom = Profile.custom(label: 'Mine');
      _profiles(container).replace([subscription, file, custom]);

      expect(container.read(profileProvidersProvider), {
        'Sub': subscription.id,
        'File': file.id,
      });
      expect(
        await container.read(clashConfigProvider(custom.id).future),
        const ClashConfig(),
      );
    },
  );

  test('shared state hands the VPN service the resolved route list', () async {
    loadAppLocalizations(const Locale('en'));
    container.listen(sharedStateProvider, (_, _) {});
    container
        .read(networkSettingProvider.notifier)
        .update((state) => state.copyWith(bypassPrivateRoute: false));
    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(
            tun: state.tun.copyWith(routeAddress: const ['10.0.0.0/8']),
          ),
        );
    await container.read(vpnOptionsProvider.future);
    expect(container.read(sharedStateProvider).vpnOptions?.routeAddress, [
      '10.0.0.0/8',
      '::/0',
    ]);

    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(tun: state.tun.copyWith(routeAddress: [])),
        );
    container
        .read(networkSettingProvider.notifier)
        .update((state) => state.copyWith(bypassPrivateRoute: true));
    await container.read(vpnOptionsProvider.future);
    expect(
      container.read(sharedStateProvider).vpnOptions?.routeAddress,
      subtractCidrs(const [], privateRouteAddress, wholeWhenEmpty: true),
    );
  });

  test(
    'shared state serializes a fully excluded module route as empty',
    () async {
      loadAppLocalizations(const Locale('en'));
      final scoped = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(TestProfiles.new),
          mitmModuleNetworkProvider.overrideWith(
            (ref) async => const MitmNetwork(
              routeExcludeAddress: MitmListEdit(before: ['::/0']),
            ),
          ),
        ],
      );
      addTearDown(scoped.dispose);
      scoped
          .read(patchClashConfigProvider.notifier)
          .update(
            (state) =>
                state.copyWith.tun(routeExcludeAddress: const ['0.0.0.0/0']),
          );
      await scoped.read(vpnOptionsProvider.future);
      final state =
          json.decode(json.encode(scoped.read(sharedStateProvider))) as Map;
      final options = state['vpnOptions'] as Map;
      expect(options['routes'], isEmpty);
      expect(options.containsKey('routeAddress'), isFalse);
    },
  );

  test('modules add their routes and bypass domains to the VPN', () async {
    final scoped = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        mitmModuleNetworkProvider.overrideWith(
          (ref) async => const MitmNetwork(
            routeAddress: ['172.16.0.0/12'],
            routeExcludeAddress: MitmListEdit(
              replace: true,
              before: ['10.0.0.0/8'],
            ),
            bypassDomain: MitmListEdit(after: ['captive.test']),
          ),
        ),
      ],
    );
    addTearDown(scoped.dispose);
    scoped
        .read(networkSettingProvider.notifier)
        .update(
          (state) => state.copyWith(
            bypassPrivateRoute: false,
            bypassDomain: const ['localhost'],
          ),
        );
    var vpn = await scoped.read(vpnOptionsProvider.future);
    expect(vpn.bypassDomain, ['localhost', 'captive.test']);
    expect(vpn.routeAddress, isNot(contains('0.0.0.0/0')));
    expect(vpn.routeAddress, contains('::/0'));

    scoped
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(
            tun: state.tun.copyWith(routeAddress: const ['192.168.0.0/16']),
          ),
        );
    vpn = await scoped.read(vpnOptionsProvider.future);
    expect(
      vpn.routeAddress,
      unorderedEquals(['192.168.0.0/16', '172.16.0.0/12', '::/0']),
    );
  });

  test('only the route lists recompute the VPN routes', () async {
    final computed = <List<String>?>[];
    container.listen(
      vpnRouteAddressProvider,
      (_, next) => computed.add(next.value),
      fireImmediately: true,
    );
    await container.read(vpnRouteAddressProvider.future);
    computed.clear();

    container
        .read(vpnSettingProvider.notifier)
        .update((state) => state.copyWith(ipv6: !state.ipv6));
    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(
            mixedPort: state.mixedPort + 1,
            tun: state.tun.copyWith(mtu: state.tun.mtu - 1),
          ),
        );
    await container.read(vpnOptionsProvider.future);
    expect(computed, isEmpty);

    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(
            tun: state.tun.copyWith(routeExcludeAddress: ['10.0.0.0/8']),
          ),
        );
    await container.read(vpnRouteAddressProvider.future);
    expect(computed.last, isNot(contains('0.0.0.0/0')));
  });

  test('shared state keeps the last routes while new ones compute', () async {
    loadAppLocalizations(const Locale('en'));
    container.listen(sharedStateProvider, (_, _) {});
    container
        .read(networkSettingProvider.notifier)
        .update((state) => state.copyWith(bypassPrivateRoute: false));
    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(
            tun: state.tun.copyWith(routeAddress: const ['10.0.0.0/8']),
          ),
        );
    await container.read(vpnOptionsProvider.future);

    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(
            tun: state.tun.copyWith(routeAddress: const ['172.16.0.0/12']),
          ),
        );
    expect(container.read(sharedStateProvider).vpnOptions?.routeAddress, [
      '10.0.0.0/8',
      '::/0',
    ]);

    await container.read(vpnOptionsProvider.future);
    expect(container.read(sharedStateProvider).vpnOptions?.routeAddress, [
      '172.16.0.0/12',
      '::/0',
    ]);
  });

  // VpnService.setHttpProxy cannot carry credentials.
  test('local authentication withholds the VPN system proxy', () async {
    loadAppLocalizations(const Locale('en'));
    container.listen(sharedStateProvider, (_, _) {});
    await container.read(vpnOptionsProvider.future);
    expect(container.read(sharedStateProvider).vpnOptions?.systemProxy, true);

    container
        .read(networkSettingProvider.notifier)
        .update(
          (state) => state.copyWith(
            authentication: const AuthenticationProps(
              enable: true,
              username: 'user',
              password: 'pass',
            ),
          ),
        );
    await container.read(vpnOptionsProvider.future);
    expect(container.read(sharedStateProvider).vpnOptions?.systemProxy, false);
    expect(container.read(updateParamsProvider).authentication, ['user:pass']);

    container
        .read(networkSettingProvider.notifier)
        .update(
          (state) => state.copyWith(
            authentication: const AuthenticationProps(enable: false),
          ),
        );
    await container.read(vpnOptionsProvider.future);
    expect(container.read(sharedStateProvider).vpnOptions?.systemProxy, true);
    expect(container.read(updateParamsProvider).authentication, isEmpty);
  });

  test('capture reaches the Core in its options, never by a re-apply', () {
    container.listen(setupPatchProvider, (_, _) {});
    container.listen(updateParamsProvider, (_, _) {});
    final setup = container.read(setupPatchProvider);

    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(mitm: state.mitm.copyWith(capture: true)),
        );

    expect(container.read(setupPatchProvider), setup);
    expect(container.read(updateParamsProvider).options?.mitmCapture, isTrue);
  });

  test('traffic statistics find every process whatever mode is saved', () {
    container.listen(setupPatchProvider, (_, _) {});
    container.listen(updateParamsProvider, (_, _) {});
    final setup = container.read(setupPatchProvider);
    expect(container.read(updateParamsProvider).findProcessMode, 'always');

    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(trafficStatistics: false));

    expect(container.read(updateParamsProvider).findProcessMode, 'strict');
    expect(container.read(setupPatchProvider), setup);
  });

  test('the setup patch changes only with what a re-apply carries', () {
    container.listen(setupPatchProvider, (_, _) {});
    final initial = container.read(setupPatchProvider);

    container
        .read(patchClashConfigProvider.notifier)
        .update(
          (state) => state.copyWith(
            mode: Mode.global,
            mixedPort: 8899,
            tun: state.tun.copyWith(enable: true),
          ),
        );
    expect(container.read(setupPatchProvider), initial);

    container
        .read(networkSettingProvider.notifier)
        .update(
          (state) => state.copyWith(
            authentication: const AuthenticationProps(
              enable: true,
              username: 'u',
              password: 'p',
            ),
          ),
        );
    expect(container.read(setupPatchProvider), initial);

    container
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(hosts: const {'a.test': '1.1.1.1'}));
    final withHosts = container.read(setupPatchProvider);
    expect(withHosts, isNot(initial));

    container
        .read(networkSettingProvider.notifier)
        .update(
          (state) => state.copyWith(appendSystemDns: !state.appendSystemDns),
        );
    final withSystemDns = container.read(setupPatchProvider);
    expect(withSystemDns, isNot(withHosts));

    container
        .read(networkSettingProvider.notifier)
        .update(
          (state) =>
              state.copyWith(bypassPrivateRoute: !state.bypassPrivateRoute),
        );
    expect(
      container.read(setupPatchProvider),
      system.isDesktop ? isNot(withSystemDns) : withSystemDns,
    );
  });

  test('shared state carries the notification stop action switch', () async {
    loadAppLocalizations(const Locale('en'));
    container.listen(sharedStateProvider, (_, _) {});
    expect(container.read(sharedStateProvider).showStopAction, true);

    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(showNotificationStopAction: false));
    expect(container.read(sharedStateProvider).showStopAction, false);
  });

  test('shared state follows the locale whose messages are loaded', () async {
    container.listen(sharedStateProvider, (_, _) {});
    loadAppLocalizations(const Locale('en'));
    container.read(loadedLocaleProvider.notifier).value = const Locale('en');
    final en = container.read(sharedStateProvider);

    loadAppLocalizations(const Locale('zh', 'CN'));
    addTearDown(() => loadAppLocalizations(const Locale('en')));
    expect(container.read(sharedStateProvider).stopText, en.stopText);

    container.read(loadedLocaleProvider.notifier).value = const Locale(
      'zh',
      'CN',
    );
    final zh = container.read(sharedStateProvider);
    expect(zh.stopText, isNot(en.stopText));
    expect(zh.stopTip, isNot(en.stopTip));
    expect(zh.startTip, isNot(en.startTip));
  });
}

TestProfiles _profiles(ProviderContainer container) {
  return container.read(profilesProvider.notifier) as TestProfiles;
}
