import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'member_host.dart';

Map<String, String> _providerTypes(
  WidgetRef ref,
  AppLocalizations appLocalizations,
) {
  final profiles = ref.watch(profilesProvider);
  return {
    for (final profile in profiles)
      if (profile.type != ProfileType.custom)
        profile.realLabel: profile.type == ProfileType.url
            ? appLocalizations.url
            : appLocalizations.file,
  };
}

typedef _Entry = ({
  MemberKind kind,
  String name,
  String title,
  String? subtitle,
});

_Entry _named(MemberKind kind, String name, String? subtitle) =>
    (kind: kind, name: name, title: name, subtitle: subtitle);

_Entry _every(MemberKind kind, String title) =>
    (kind: kind, name: everyMemberName, title: title, subtitle: null);

class _Category {
  final String label;
  final List<_Entry> entries;

  const _Category({required this.label, required this.entries});
}

class MemberPicker<M> extends ConsumerStatefulWidget {
  final MemberHost<M> host;

  const MemberPicker(this.host, {super.key});

  @override
  ConsumerState<MemberPicker<M>> createState() => _MemberPickerState<M>();
}

class _MemberPickerState<M> extends ConsumerState<MemberPicker<M>> {
  late final _host = widget.host;

  /// Picks go into the form as they are made, since closing the sheet from
  /// here saves the form without popping this page first; the list keeps to
  /// the form as it was, so a pick stays there to be undone.
  late final _origin = ref.read(_host.state);
  var _selected = <Member>[];
  var _query = SearchQuery('');

  void _handleSearch(String query) {
    setState(() {
      _query = SearchQuery(query);
    });
  }

  void _handleToggle(Member member) {
    setState(() {
      _selected = [
        for (final item in _selected)
          if (item != member) item,
        if (!_selected.contains(member)) member,
      ];
    });
    var next = _origin;
    for (final kind in _host.kinds) {
      final picked = [
        for (final member in _selected)
          if (member.kind == kind) ...kind.partsOf(member.name),
      ];
      if (picked.isNotEmpty) {
        next = _host.withNames(next, kind, [
          ...{..._host.namesOf(next, kind), ...picked},
        ]);
      }
    }
    _host.notifierOf(ref).value = next;
  }

  List<_Category> _categories(AppLocalizations appLocalizations) {
    final kinds = _host.kinds;
    final filters = ref.watch(
      appSettingProvider.select((state) => state.filters),
    );
    List<_Entry> presetsMissingFrom(MemberKind kind) {
      final value = joinFilterParts(_host.namesOf(_origin, kind));
      return [
        for (final filter in filters)
          if (!filter.isAppliedTo(value))
            (
              kind: kind,
              name: filter.regex,
              title: filter.label,
              subtitle: filter.regex,
            ),
      ];
    }

    return [
      if (kinds.contains(MemberKind.proxy))
        ..._proxyCategories(appLocalizations),
      if (kinds.contains(MemberKind.provider))
        _providerCategory(appLocalizations),
      if (kinds.contains(MemberKind.filter))
        _Category(
          label: appLocalizations.filters,
          entries: presetsMissingFrom(MemberKind.filter),
        ),
      if (kinds.contains(MemberKind.excludeFilter))
        _Category(
          label: appLocalizations.excludeFilter,
          entries: presetsMissingFrom(MemberKind.excludeFilter),
        ),
    ];
  }

  bool _takesInEvery(MemberKind kind) =>
      _host.namesOf(_origin, kind).isNotEmpty;

  List<_Category> _proxyCategories(AppLocalizations appLocalizations) {
    final profileId = ProfileIdProvider.of(context)!.profileId;
    final proxies = _host.takenIn(_origin, MemberKind.proxy);
    final groups = ref.watch(
      customProfileDataProvider(profileId).select(
        (state) => SelectValue(state?.proxyGroups ?? const <ProxyGroup>[]),
      ),
    );
    final nodes = memberNodeTypes(ref);
    final hasProviders = ref
        .watch(appProviderNamesProvider(ProviderKind.proxy))
        .isNotEmpty;
    return [
      _Category(
        label: appLocalizations.basicStrategy,
        entries: [
          for (final target in ref.watch(ruleBaseTargetsProvider))
            if (!proxies.contains(target))
              _named(MemberKind.proxy, target, null),
        ],
      ),
      _Category(
        label: appLocalizations.autoInclude,
        entries: [
          if (nodes.isNotEmpty && !_takesInEvery(MemberKind.allProxies))
            _every(
              MemberKind.allProxies,
              appLocalizations.allReferencedProxies,
            ),
          if (hasProviders && !_takesInEvery(MemberKind.allProviders))
            _every(
              MemberKind.allProviders,
              appLocalizations.allReferencedProxyProviders,
            ),
        ],
      ),
      _Category(
        label: appLocalizations.localProxies,
        entries: [
          for (final MapEntry(key: name, value: description) in nodes.entries)
            if (!proxies.contains(name))
              _named(MemberKind.proxy, name, description),
        ],
      ),
      _Category(
        label: appLocalizations.proxyGroup,
        entries: [
          for (final item in groups.value)
            if (!proxies.contains(item.name))
              _named(MemberKind.proxy, item.name, item.type.value),
        ],
      ),
    ];
  }

  _Category _providerCategory(AppLocalizations appLocalizations) {
    final use = _host.takenIn(_origin, MemberKind.provider);
    final providerNames = ref.watch(
      appProviderNamesProvider(ProviderKind.proxy),
    );
    final providers = _providerTypes(ref, appLocalizations);
    return _Category(
      label: appLocalizations.proxyProviders,
      entries: [
        for (final name in providerNames)
          if (!use.contains(name))
            _named(MemberKind.provider, name, providers[name]),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final categories = [
      for (final category in _categories(appLocalizations))
        _Category(
          label: category.label,
          entries: category.entries
              .whereMatches(_query, (entry) => [entry.title, entry.subtitle])
              .toList(),
        ),
    ].where((category) => category.entries.isNotEmpty).toList();
    final total = categories.fold(
      0,
      (count, category) => count + category.entries.length,
    );
    return Scaffold(
      title: _host.addLabel(appLocalizations),
      searchState: _query.isNotEmpty || total >= sheetSearchMinItemCount
          ? AppBarSearchState(onSearch: _handleSearch)
          : null,
      body: Builder(
        builder: (context) => NullStatusSwitcher(
          isEmpty: categories.isEmpty,
          isSearching: _query.isNotEmpty,
          nullStatus: NullStatus(
            label: appLocalizations.noData,
            illustration: NullStatusIllustration.data,
          ),
          child: CustomScrollView(
            slivers: [
              SliverPadding(
                padding: EdgeInsets.fromLTRB(
                  16,
                  context.contentTopPadding,
                  16,
                  16 + context.bottomInset,
                ),
                sliver: SliverMainAxisGroup(
                  slivers: [
                    for (final category in categories)
                      SliverCollapsibleSection(
                        key: ValueKey(category.label),
                        label: category.label,
                        collapsible: _query.isEmpty,
                        initiallyExpanded: false,
                        itemCount: category.entries.length,
                        itemBuilder: (_, index) =>
                            _buildEntry(category.entries[index]),
                      ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildEntry(_Entry entry) {
    final kind = entry.kind;
    final member = (kind: kind, name: entry.name);
    final isSelected = _selected.contains(member);
    final subtitle = entry.subtitle;
    return MemoBuilder(
      inputs: [entry, isSelected],
      builder: (_) => DecorationListItem(
        isSelected: isSelected,
        onPressed: () => _handleToggle(member),
        title: TooltipText(
          text: Text(entry.title, maxLines: 1, overflow: TextOverflow.ellipsis),
        ),
        subtitle: switch (subtitle) {
          null => null,
          _ when kind.isFilter => FilterRegexText(subtitle),
          _ => TooltipLabel(subtitle, maxLines: 1),
        },
        trailing: isSelected ? const SelectionCheck() : null,
      ),
    );
  }
}
