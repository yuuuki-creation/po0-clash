part of '../state.dart';

@riverpod
NavigationItemsState navigationItemsState(Ref ref) {
  final openLogs = ref.watch(
    appSettingProvider.select((state) => state.openLogs),
  );
  final trafficStatistics = ref.watch(
    appSettingProvider.select((state) => state.trafficStatistics),
  );
  final isInit = ref.watch(initProvider);
  final hasProfiles = ref.watch(
    profilesProvider.select((state) => state.isNotEmpty),
  );
  final mode = ref.watch(
    patchClashConfigProvider.select((state) => state.mode),
  );
  final hasGroups = ref.watch(
    groupsProvider.select((groups) => _shownGroups(mode, groups).isNotEmpty),
  );
  final capturing = ref.watch(
    patchClashConfigProvider.select((state) => state.mitm.capturesHttp),
  );
  return NavigationItemsState(
    value:
        navigationPort?.getItems(
          openLogs: openLogs,
          hasProxies: isInit ? hasGroups : mode != Mode.direct && hasProfiles,
          capturing: capturing,
          trafficStatistics: trafficStatistics,
        ) ??
        const [],
  );
}

@riverpod
NavigationItemsState currentNavigationItemsState(Ref ref) {
  final viewWidth = ref.watch(viewWidthProvider);
  final navigationItemsState = ref.watch(navigationItemsStateProvider);
  final navigationItemMode = switch (viewWidth <= maxMobileWidth) {
    true => NavigationItemMode.mobile,
    false => NavigationItemMode.desktop,
  };
  return NavigationItemsState(
    value: navigationItemsState.value
        .where((element) => element.modes.contains(navigationItemMode))
        .toList(),
  );
}

@riverpod
class StackedDestinations extends _$StackedDestinations {
  @override
  Set<PageLabel> build() {
    final items = ref.watch(navigationItemsStateProvider).value;
    final previous = stateOrNull ?? const <PageLabel>{};
    return {
      for (final item in items)
        if (item.modes.contains(NavigationItemMode.desktop) &&
            previous.contains(item.label))
          item.label,
    };
  }

  void setStacked(PageLabel label, bool stacked) {
    if (state.contains(label) == stacked) return;
    state = stacked ? {...state, label} : ({...state}..remove(label));
  }
}

@riverpod
NavigationItemsState homePages(Ref ref) {
  final bar = ref.watch(currentNavigationItemsStateProvider);
  if (!ref.watch(isMobileViewProvider)) return bar;
  final stacked = ref.watch(stackedDestinationsProvider);
  if (stacked.isEmpty) return bar;
  return NavigationItemsState(
    value: [
      ...bar.value,
      for (final item in ref.watch(navigationItemsStateProvider).value)
        if (stacked.contains(item.label) &&
            !item.modes.contains(NavigationItemMode.mobile))
          item,
    ],
  );
}

PageLabel shownPageLabelOf(
  PageLabel pageLabel,
  List<NavigationItem> navigationItems,
) {
  if (navigationItems.isEmpty ||
      navigationItems.any((item) => item.label == pageLabel)) {
    return pageLabel;
  }
  return navigationItems.first.label;
}

@riverpod
PageLabel shownPageLabel(Ref ref) {
  return shownPageLabelOf(
    ref.watch(currentPageLabelProvider),
    ref.watch(homePagesProvider).value,
  );
}

@riverpod
NavigationState navigationState(Ref ref) {
  final pageLabel = ref.watch(shownPageLabelProvider);
  final navigationItems = ref.watch(currentNavigationItemsStateProvider).value;
  final viewMode = ref.watch(viewModeProvider);
  final locale = ref.watch(appSettingProvider).locale;
  final index = navigationItems.lastIndexWhere(
    (element) => element.label == pageLabel,
  );
  final currentIndex = index == -1 ? 0 : index;
  return NavigationState(
    pageLabel: pageLabel,
    navigationItems: navigationItems,
    viewMode: viewMode,
    locale: locale,
    currentIndex: currentIndex,
  );
}

@riverpod
DashboardState dashboardState(Ref ref) {
  final dashboardWidgets = ref.watch(
    appSettingProvider.select((state) => state.dashboardWidgets),
  );
  return DashboardState(dashboardWidgets: dashboardWidgets);
}

@riverpod
MoreToolsSelectorState moreToolsSelectorState(Ref ref) {
  final viewMode = ref.watch(viewModeProvider);
  final navigationItems = ref
      .watch(
        navigationItemsStateProvider.select((state) {
          return SelectValue(
            state.value.where((element) {
              final isMore =
                  element.modes.contains(NavigationItemMode.more) ||
                  element.modes.contains(NavigationItemMode.moreFull);
              final isDesktop = element.modes.contains(
                NavigationItemMode.desktop,
              );
              if (isMore && !isDesktop) return true;
              if (viewMode != ViewMode.mobile || !isMore) {
                return false;
              }
              return true;
            }).toList(),
          );
        }),
      )
      .value;

  return MoreToolsSelectorState(navigationItems: navigationItems);
}

@riverpod
double overlayTopOffset(Ref ref) {
  final isMobileView = ref.watch(isMobileViewProvider);
  final version = ref.watch(versionProvider);
  ref.watch(viewSizeProvider);
  final showsHeader = showsWindowHeader(
    isDesktop: system.isDesktop,
    isMacOS: system.isMacOS,
    version: version,
    isMobileView: isMobileView,
  );
  // The window controls over a page sit within its app bar.
  return (showsHeader ? kHeaderHeight : 0) + bannerBarClearance;
}
