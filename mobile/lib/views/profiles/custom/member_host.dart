import 'package:collection/collection.dart';
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/providers/providers.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:prism_ui/prism_ui.dart';
import 'package:riverpod/misc.dart' show ProviderListenable;

/// `proxies` names a group's proxies, `use` its providers, `use-position` where
/// those sit among the proxies, and `filter` what of the providers' proxies it
/// takes. `exclude-filter` drops whatever matches it, named members too.
/// The include-all keys take in only the local proxies and providers some group
/// of the profile names, since the config declares no others.
enum MemberKind {
  proxy,
  provider,
  allProxies,
  allProviders,
  filter,
  excludeFilter;

  bool get isFilter => this == filter || this == excludeFilter;

  MemberKind get run => this == provider ? proxy : this;

  (Color, Color) chipColorsOf(ColorScheme colorScheme) => switch (this) {
    proxy || provider || allProxies || allProviders => (
      colorScheme.secondaryContainer,
      colorScheme.onSecondaryContainer,
    ),
    filter => (colorScheme.tertiaryContainer, colorScheme.onTertiaryContainer),
    excludeFilter => (colorScheme.errorContainer, colorScheme.onErrorContainer),
  };

  List<String> partsOf(String name) => isFilter ? filterParts(name) : [name];

  bool isValid(WidgetRef ref, int profileId, String name) => switch (this) {
    proxy => ref.watch(
      customProfileDataProvider(profileId).select(
        (state) =>
            state == null ||
            state.ruleTargets.contains(name) ||
            state.proxies.contains(name),
      ),
    ),
    provider => ref.watch(
      customProfileProxyProviderIsValidProvider(profileId, name),
    ),
    allProxies || allProviders || filter || excludeFilter => true,
  };

  String invalidMessage(BuildContext context, String name) => switch (this) {
    proxy => context.appLocalizations.invalidProxy(name),
    provider => context.appLocalizations.invalidProxyProvider(name),
    allProxies || allProviders || filter || excludeFilter => '',
  };
}

typedef Member = ({MemberKind kind, String name});

const everyMemberName = '*';

List<String> _everyOf(bool? includeAll) =>
    includeAll == true ? const [everyMemberName] : const [];

/// The form state of type [M] whose [kinds] of members are listed.
abstract class MemberHost<M> {
  const MemberHost();

  List<MemberKind> get kinds;

  ProviderListenable<M> get state;

  AutoDisposeNotifierMixin<M> notifierOf(WidgetRef ref);

  String title(AppLocalizations appLocalizations);

  String addLabel(AppLocalizations appLocalizations);

  List<String> namesOf(M model, MemberKind kind);

  M withNames(M model, MemberKind kind, List<String> names);

  List<String>? layoutOf(M model);

  M withLayout(M model, List<String>? layout);

  /// What the picker no longer offers as a [kind].
  Set<String> takenIn(M model, MemberKind kind) => {...namesOf(model, kind)};

  Iterable<MemberKind> get _runs => {for (final kind in kinds) kind.run};

  List<Member> runOf(M model, MemberKind run) => [
    for (final name in namesOf(model, run)) (kind: run, name: name),
  ];

  /// The core reads each run's own order only, so the rows take a run each
  /// as [layoutOf] names it, and the rest follow run by run.
  List<Member> membersOf(M model) {
    final runs = {
      for (final run in _runs) run.name: runOf(model, run).iterator,
    };
    final members = <Member>[];
    for (final name in layoutOf(model) ?? const <String>[]) {
      final run = runs[name];
      if (run != null && run.moveNext()) {
        members.add(run.current);
      }
    }
    for (final run in runs.values) {
      while (run.moveNext()) {
        members.add(run.current);
      }
    }
    return members;
  }

  M withMembers(M model, Iterable<Member> members) {
    var next = model;
    for (final kind in kinds) {
      final names = [
        for (final member in members)
          if (member.kind == kind) member.name,
      ];
      if (!const ListEquality<String>().equals(namesOf(model, kind), names)) {
        next = withNames(next, kind, names);
      }
    }
    final layout = _layoutOf(members);
    if (const ListEquality<String>().equals(layoutOf(model), layout)) {
      return next;
    }
    return withLayout(next, layout);
  }

  /// Leaves out the trailing rows [membersOf] would put there anyway.
  List<String>? _layoutOf(Iterable<Member> members) {
    final order = _runs.toList();
    final runs = [for (final member in members) order.indexOf(member.kind.run)];
    var end = runs.length;
    while (end > 0 && (end == runs.length || runs[end - 1] <= runs[end])) {
      end--;
    }
    return end == 0
        ? null
        : [for (final run in runs.take(end)) order[run].name];
  }
}

class GroupMembersHost extends MemberHost<ProxyGroup> {
  const GroupMembersHost();

  @override
  List<MemberKind> get kinds => MemberKind.values;

  @override
  ProviderListenable<ProxyGroup> get state => proxyGroupProvider;

  @override
  AutoDisposeNotifierMixin<ProxyGroup> notifierOf(WidgetRef ref) =>
      ref.read(proxyGroupProvider.notifier);

  @override
  String title(AppLocalizations appLocalizations) => appLocalizations.nodes;

  @override
  String addLabel(AppLocalizations appLocalizations) =>
      appLocalizations.addNodes;

  @override
  List<String> namesOf(ProxyGroup group, MemberKind kind) => switch (kind) {
    MemberKind.proxy => group.proxies ?? const [],
    MemberKind.provider => group.use ?? const [],
    MemberKind.allProxies => _everyOf(group.includeAllProxies),
    MemberKind.allProviders => _everyOf(group.includeAllProviders),
    MemberKind.filter => filterParts(group.filter),
    MemberKind.excludeFilter => filterParts(group.excludeFilter),
  };

  @override
  ProxyGroup withNames(
    ProxyGroup group,
    MemberKind kind,
    List<String> names,
  ) => switch (kind) {
    MemberKind.proxy => group.copyWith(proxies: names.isEmpty ? null : names),
    MemberKind.provider => group.copyWith(use: names.isEmpty ? null : names),
    MemberKind.allProxies => group.copyWith(
      includeAllProxies: names.isEmpty ? null : true,
    ),
    MemberKind.allProviders => group.copyWith(
      includeAllProviders: names.isEmpty ? null : true,
    ),
    MemberKind.filter => group.copyWith(filter: joinFilterParts(names)),
    MemberKind.excludeFilter => group.copyWith(
      excludeFilter: joinFilterParts(names),
    ),
  };

  @override
  List<String>? layoutOf(ProxyGroup group) => group.memberLayout;

  @override
  ProxyGroup withLayout(ProxyGroup group, List<String>? layout) =>
      group.copyWith(memberLayout: layout);

  @override
  Set<String> takenIn(ProxyGroup model, MemberKind kind) => {
    ...super.takenIn(model, kind),
    if (kind == MemberKind.proxy) model.name,
  };

  @override
  List<Member> runOf(ProxyGroup model, MemberKind run) {
    if (run != MemberKind.proxy) {
      return super.runOf(model, run);
    }
    final proxies = model.proxies ?? const <String>[];
    final positions = model.effectiveUsePosition ?? const <String, int>{};
    final before = [for (var i = 0; i <= proxies.length; i++) <Member>[]];
    for (final name in model.use ?? const <String>[]) {
      before[positions[name] ?? proxies.length].add((
        kind: MemberKind.provider,
        name: name,
      ));
    }
    return [
      for (final (index, providers) in before.indexed) ...[
        ...providers,
        if (index < proxies.length)
          (kind: MemberKind.proxy, name: proxies[index]),
      ],
    ];
  }

  @override
  ProxyGroup withMembers(ProxyGroup model, Iterable<Member> members) {
    final next = super.withMembers(model, members);
    final count = members
        .where((member) => member.kind == MemberKind.proxy)
        .length;
    var seen = 0;
    final positions = <String, int>{};
    for (final member in members) {
      if (member.kind == MemberKind.proxy) {
        seen++;
      } else if (member.kind == MemberKind.provider && seen < count) {
        positions[member.name] = seen;
      }
    }
    final usePosition = positions.isEmpty ? null : positions;
    if (const MapEquality<String, int>().equals(
      model.usePosition,
      usePosition,
    )) {
      return next;
    }
    return next.copyWith(usePosition: usePosition);
  }
}

class ProviderFiltersHost extends MemberHost<ProxyProviderOptions> {
  const ProviderFiltersHost();

  @override
  List<MemberKind> get kinds => const [
    MemberKind.filter,
    MemberKind.excludeFilter,
  ];

  @override
  ProviderListenable<ProxyProviderOptions> get state =>
      proxyProviderOptionsProvider;

  @override
  AutoDisposeNotifierMixin<ProxyProviderOptions> notifierOf(WidgetRef ref) =>
      ref.read(proxyProviderOptionsProvider.notifier);

  @override
  String title(AppLocalizations appLocalizations) => appLocalizations.filters;

  @override
  String addLabel(AppLocalizations appLocalizations) =>
      appLocalizations.addFilters;

  @override
  List<String> namesOf(ProxyProviderOptions options, MemberKind kind) =>
      switch (kind) {
        MemberKind.excludeFilter => filterParts(options.excludeFilter),
        _ => filterParts(options.filter),
      };

  @override
  ProxyProviderOptions withNames(
    ProxyProviderOptions options,
    MemberKind kind,
    List<String> names,
  ) => switch (kind) {
    MemberKind.excludeFilter => options.copyWith(
      excludeFilter: joinFilterParts(names),
    ),
    _ => options.copyWith(filter: joinFilterParts(names)),
  };

  @override
  List<String>? layoutOf(ProxyProviderOptions options) => options.memberLayout;

  @override
  ProxyProviderOptions withLayout(
    ProxyProviderOptions options,
    List<String>? layout,
  ) => options.copyWith(memberLayout: layout);
}

Map<String, String> memberNodeTypes(WidgetRef ref) => {
  for (final proxy
      in ref.watch(customProxiesProvider).value ?? const <CustomProxy>[])
    proxy.name: proxy.type,
};
