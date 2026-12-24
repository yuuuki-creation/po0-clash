import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;

const _defaultEmptyFallback = 'COMPATIBLE';

String emptyFallbackOf(ProxyGroup group) => switch (group.emptyFallback) {
  final value? when value.isNotEmpty => value,
  _ => _defaultEmptyFallback,
};

const inUserHashKey = 'in-user';

/// What a group leaves to the core until it is added, starting from the
/// core's own default.
enum ProxyGroupOption {
  emptyFallback,
  url,
  interval,
  timeout,
  maxFailedTimes,
  lazy,
  expectedStatus,
  tolerance,
  defaultSelected,
  strategy,
  hashKey,
  hidden,
  disableUDP;

  String label(AppLocalizations l) => switch (this) {
    emptyFallback => l.emptyFallback,
    url => l.testUrl,
    interval => l.testInterval,
    timeout => l.timeout,
    maxFailedTimes => l.maxFailedTimes,
    lazy => l.testWhenUsed,
    expectedStatus => l.expectedStatus,
    tolerance => l.tolerance,
    defaultSelected => l.defaultSelected,
    strategy => l.strategy,
    hashKey => l.hashByInUser,
    hidden => l.hideFromList,
    disableUDP => l.disableUDP,
  };

  String section(AppLocalizations l) => switch (this) {
    url ||
    interval ||
    timeout ||
    maxFailedTimes ||
    lazy ||
    expectedStatus ||
    tolerance => l.healthCheck,
    emptyFallback ||
    defaultSelected ||
    strategy ||
    hashKey ||
    hidden ||
    disableUDP => l.other,
  };

  bool appliesTo(GroupType type, LoadBalanceStrategy? strategy) =>
      switch (this) {
        tolerance => type == GroupType.URLTest || type == GroupType.Smart,
        defaultSelected => type == GroupType.Selector,
        ProxyGroupOption.strategy => type == GroupType.LoadBalance,
        hashKey =>
          type == GroupType.LoadBalance &&
              strategy != LoadBalanceStrategy.roundRobin,
        _ => true,
      };

  bool isSetIn(ProxyGroup group) => switch (this) {
    emptyFallback => group.emptyFallback != null,
    url => group.url != null,
    interval => group.interval != null,
    timeout => group.timeout != null,
    maxFailedTimes => group.maxFailedTimes != null,
    lazy => group.lazy != null,
    expectedStatus => group.expectedStatus != null,
    tolerance => group.tolerance != null,
    defaultSelected => group.defaultSelected != null,
    ProxyGroupOption.strategy => group.strategy != null,
    hashKey => group.hashKey != null,
    hidden => group.hidden != null,
    disableUDP => group.disableUDP != null,
  };

  ProxyGroup reset(ProxyGroup group) => switch (this) {
    url => group.copyWith(url: defaultTestUrl),
    interval => group.copyWith(interval: 300),
    timeout => group.copyWith(timeout: 5000),
    maxFailedTimes => group.copyWith(maxFailedTimes: 5),
    lazy => group.copyWith(lazy: true),
    expectedStatus => group.copyWith(expectedStatus: ''),
    tolerance => group.copyWith(tolerance: 0),
    ProxyGroupOption.strategy => group.copyWith(
      strategy: LoadBalanceStrategy.consistentHashing,
    ),
    hidden => group.copyWith(hidden: false),
    disableUDP => group.copyWith(disableUDP: false),
    emptyFallback => group.copyWith(emptyFallback: _defaultEmptyFallback),
    defaultSelected => group.copyWith(defaultSelected: ''),
    hashKey => group.copyWith(hashKey: ''),
  };

  ProxyGroup clear(ProxyGroup group) => switch (this) {
    emptyFallback => group.copyWith(emptyFallback: null),
    url => group.copyWith(url: null),
    interval => group.copyWith(interval: null),
    timeout => group.copyWith(timeout: null),
    maxFailedTimes => group.copyWith(maxFailedTimes: null),
    lazy => group.copyWith(lazy: null),
    expectedStatus => group.copyWith(expectedStatus: null),
    tolerance => group.copyWith(tolerance: null),
    defaultSelected => group.copyWith(defaultSelected: null),
    ProxyGroupOption.strategy => group.copyWith(strategy: null),
    hashKey => group.copyWith(hashKey: null),
    hidden => group.copyWith(hidden: null),
    disableUDP => group.copyWith(disableUDP: null),
  };
}

/// A missing member is left to the list to flag, since it usually appears when
/// the profile updates; these the core refuses whatever the profile holds.
bool blocksProxyGroupSave(CustomIssue issue) => switch (issue) {
  EmptyNameIssue() ||
  ReservedNameIssue() ||
  DuplicateNameIssue() ||
  NoProxySourceIssue() ||
  GroupLoopIssue() ||
  DialerLoopIssue() ||
  InvalidEmptyFallbackIssue() => true,
  _ => false,
};

List<String> proxyGroupFiltersOf(ProxyGroup group) => [
  group.filter ?? '',
  group.excludeFilter ?? '',
];

List<CustomIssue> proxyGroupFilterIssues(
  AppLocalizations appLocalizations,
  Map<int, String> issues,
) => [
  for (final (index, title) in [
    appLocalizations.filter,
    appLocalizations.excludeFilter,
  ].indexed)
    if (issues[index] case final issue?)
      CustomIssue.invalidFilter(title, issue),
];
