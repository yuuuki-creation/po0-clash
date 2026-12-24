part of '../state.dart';

@riverpod
Set<String> appProviderNames(Ref ref, ProviderKind kind) {
  return switch (kind) {
    ProviderKind.proxy =>
      ref
          .watch(
            profileProvidersProvider.select(
              (state) => SelectValue(state.keys.toSet()),
            ),
          )
          .value,
    ProviderKind.rule =>
      ref
          .watch(
            clashProvidersProvider.select(
              (state) => SelectValue({
                for (final provider in state.value ?? const <ClashProvider>[])
                  provider.label,
              }),
            ),
          )
          .value,
  };
}

/// Null until every source loads, so no check reads a loading one as empty.
@riverpod
CustomProfileData? customProfileData(Ref ref, int profileId) {
  final groups = ref
      .watch(
        proxyGroupsProvider(profileId).select((state) {
          return SelectValue(state.value);
        }),
      )
      .value;
  final appProxies = ref.watch(customProxiesProvider).value;
  final profileDialers = ref.watch(proxyDialersProvider(profileId)).value;
  final ruleProvidersLoaded = ref.watch(
    clashProvidersProvider.select((state) => state.hasValue),
  );
  final proxyProviders = ref.watch(
    appProviderNamesProvider(ProviderKind.proxy),
  );
  final ruleProviders = ref.watch(appProviderNamesProvider(ProviderKind.rule));
  if (groups == null ||
      appProxies == null ||
      profileDialers == null ||
      !ruleProvidersLoaded) {
    return null;
  }
  return CustomProfileData(
    proxyProviders: proxyProviders,
    ruleProviders: ruleProviders,
    proxyGroups: groups,
    ruleTargets: {
      ...ref.watch(ruleBaseTargetsProvider),
      ...groups.map((item) => item.name),
    },
    proxies: {for (final proxy in appProxies) proxy.name},
    dialers: {
      for (final proxy in appProxies) proxy.name: ?profileDialers[proxy.id],
    },
  );
}

@riverpod
bool customProfileTargetIsValid(Ref ref, int profileId, String? target) {
  return ref.watch(
    customProfileDataProvider(
      profileId,
    ).select((state) => state == null || isRuleLineTarget(state, target)),
  );
}

@riverpod
bool customProfileProxyProviderIsValid(
  Ref ref,
  int profileId,
  String? providerName,
) {
  return ref.watch(
    customProfileDataProvider(
      profileId,
    ).select((state) => state?.proxyProviders.contains(providerName) ?? true),
  );
}

@riverpod
bool customProfileRuleProviderIsValid(
  Ref ref,
  int profileId,
  String? providerName,
) {
  return ref.watch(
    customProfileDataProvider(
      profileId,
    ).select((state) => state?.ruleProviders.contains(providerName) ?? true),
  );
}

Duration? _noRetry(int retryCount, Object error) => null;

const _definitionEquality = DeepCollectionEquality();

/// Lives with the list, as a verdict can rest on a file such as an ssh key.
@riverpod
Map<Map<String, dynamic>, String> customProxyVerdicts(Ref ref) => LinkedHashMap(
  equals: _definitionEquality.equals,
  hashCode: _definitionEquality.hash,
);

@Riverpod(retry: _noRetry)
Future<Map<int, String>> customProxyCoreErrors(Ref ref) async {
  final proxies = ref
      .watch(
        customProxiesProvider.select(
          (state) => SelectValue(state.value ?? const <CustomProxy>[]),
        ),
      )
      .value;
  final verdicts = ref.watch(customProxyVerdictsProvider);
  if (proxies.isEmpty) {
    return const {};
  }
  final unchecked = [
    for (final proxy in proxies)
      if (!verdicts.containsKey(proxy.definition)) proxy.definition,
  ];
  if (unchecked.isNotEmpty) {
    final results = await ref
        .read(coreHandlerProvider)
        .validateProxies(unchecked);
    for (final (index, definition) in unchecked.indexed) {
      verdicts[definition] = results[index] ?? '';
    }
  }
  return {
    for (final proxy in proxies)
      if (verdicts[proxy.definition] case final message?
          when message.isNotEmpty)
        proxy.id: message,
  };
}

@riverpod
Map<int, List<CustomIssue>> customProxyListIssues(Ref ref) {
  final proxies =
      ref.watch(customProxiesProvider).value ?? const <CustomProxy>[];
  final coreErrors =
      ref.watch(customProxyCoreErrorsProvider).value ?? const <int, String>{};
  final groupNames =
      ref.watch(customGroupNamesProvider).value ?? const <String>{};
  final byName = <String, List<CustomProxy>>{};
  for (final proxy in proxies) {
    byName.putIfAbsent(proxy.name, () => []).add(proxy);
  }
  return {
    for (final proxy in proxies)
      if (customProxyIssues(
            proxy,
            proxies: byName[proxy.name]!,
            groupNames: groupNames,
            coreError: coreErrors[proxy.id],
          )
          case final issues when issues.isNotEmpty)
        proxy.id: issues,
  };
}

typedef ReferencedProviders = ({List<String> proxy, List<String> rule});

/// A custom profile declares only the providers its groups and rules name.
@riverpod
ReferencedProviders customReferencedProviders(Ref ref, int profileId) {
  final groups = ref.watch(proxyGroupsProvider(profileId)).value ?? const [];
  final rules = ref.watch(profileRulesProvider(profileId)).value ?? const [];
  final overrideRuleSets = ref.watch(
    profileProvider(
      profileId,
    ).select((profile) => SelectValue(profile?.overrides.ruleSets ?? const {})),
  );
  return (
    proxy: {for (final group in groups) ...?group.use}.toList(),
    rule: {
      for (final rule in rules) ...rule.ruleSets,
      ...overrideRuleSets.value,
    }.toList(),
  );
}

/// Keeps the last result while a large profile is checked in an isolate.
@Riverpod(name: 'customProfileIssuesProvider')
class CustomProfileIssuesState extends _$CustomProfileIssuesState {
  late final _check = LatestCompute<CustomIssueInput, CustomProfileIssues>(
    collectCustomIssues,
    (issues) => state = issues,
  );

  @override
  CustomProfileIssues build(int profileId) {
    ref.onDispose(_check.cancel);
    final data = ref.watch(customProfileDataProvider(profileId));
    final appProxies =
        ref.watch(customProxiesProvider).value ?? const <CustomProxy>[];
    final rules =
        ref.watch(profileRulesProvider(profileId)).value ?? const <Rule>[];
    final overrides = ref.watch(
      profileProvider(
        profileId,
      ).select((profile) => profile?.overrides ?? const ProfileOverrides()),
    );
    if (data == null) {
      return const CustomProfileIssues();
    }
    final CustomIssueInput input = (
      data: data,
      rules: rules,
      dialed: [
        for (final proxy in appProxies)
          if (data.dialers.containsKey(proxy.name) &&
              data.namedProxies.contains(proxy.name))
            proxy,
      ],
      dnsProxies: overrides.customDnsEnabled
          ? overrides.dnsProxies.toList()
          : const <String>[],
      ntpProxy: overrides.customNtpEnabled ? overrides.ntpProxy : null,
    );
    if (rules.length + customGroupWorkOf(data) < customInlineCheckWork) {
      return collectCustomIssues(input);
    }
    _check.run(input);
    return stateOrNull ?? const CustomProfileIssues();
  }
}

@Riverpod(name: 'proxyGroupProvider')
class ProxyGroupProvider extends _$ProxyGroupProvider
    with AutoDisposeNotifierMixin {
  @override
  ProxyGroup build() {
    throw StateError('proxyGroupProvider must be overridden before it is read');
  }
}

@Riverpod(name: 'customProxyProvider')
class CustomProxyProvider extends _$CustomProxyProvider
    with AutoDisposeNotifierMixin {
  @override
  CustomProxy build() {
    throw StateError(
      'customProxyProvider must be overridden before it is read',
    );
  }
}

@Riverpod(name: 'proxyProviderOptionsProvider')
class ProxyProviderOptionsProvider extends _$ProxyProviderOptionsProvider
    with AutoDisposeNotifierMixin {
  @override
  ProxyProviderOptions build() {
    throw StateError(
      'proxyProviderOptionsProvider must be overridden before it is read',
    );
  }
}

@Riverpod(name: 'ruleProvider')
class RuleProvider extends _$RuleProvider with AutoDisposeNotifierMixin {
  @override
  Rule build() {
    throw StateError('ruleProvider must be overridden before it is read');
  }
}
