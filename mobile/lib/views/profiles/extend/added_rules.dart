import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/api/errors.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/clash_config.dart';
import 'package:fl_clash/models/profile.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/config/rules.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

class AddedRulesContent extends ConsumerStatefulWidget {
  const AddedRulesContent({super.key});

  @override
  ConsumerState createState() => _AddedRulesContentState();
}

class _AddedRulesContentState extends ConsumerState<AddedRulesContent> {
  final _key = uniqueId;
  late int _profileId;

  Future<OutboundPick?> _pickTarget(
    BuildContext context,
    OutboundPick current,
  ) {
    final profileId = _profileId;
    final disabled =
        (ref.read(profileDisabledRuleIdsProvider(profileId)).value ??
                const <int>[])
            .toSet();
    final exits = {
      ...customExitsOf([
        ...?ref
            .read(globalRulesProvider)
            .value
            ?.where((rule) => !disabled.contains(rule.id)),
      ]),
      if (current.exit) current.name,
    };
    return showNestedSheet<OutboundPick>(
      context,
      builder: (_) => _OutboundSheet(
        profileId: profileId,
        title: context.appLocalizations.splitStrategy,
        exits: exits,
        selectedOf: (_) => current,
      ),
    );
  }

  Future<void> _handleAddOrUpdate([Rule? rule]) async {
    final res = await showFormSheet<Rule>(
      context: context,
      props: nestedPagedSheetProps,
      builder: (_) => NestedPagedSheet(
        builder: (_) => RuleForm(rule: rule, pickTarget: _pickTarget),
      ),
    );
    if (res == null) {
      return;
    }
    ref.read(profileRulesProvider(_profileId).notifier).put(res);
  }

  void _handleQuickActions() {
    showNestedSheet<void>(
      context,
      builder: (_) => RulePresetSheet(
        onAdd: ref.read(profileRulesProvider(_profileId).notifier).putAll,
      ),
    );
  }

  void _handleSelected(int ruleId) {
    ref.read(itemsProvider(_key).notifier).update((selectedRules) {
      final newSelectedRules = Set<int>.from(selectedRules)
        ..addOrRemove(ruleId);
      return newSelectedRules;
    });
  }

  void _handleSelectAll() {
    final ids =
        ref
            .read(profileRulesProvider(_profileId))
            .value
            ?.map((item) => item.id)
            .toSet() ??
        {};
    ref.read(itemsProvider(_key).notifier).update((selected) {
      return selected.containsAll(ids) ? {} : ids;
    });
  }

  Future<void> _handleDelete() async {
    final appLocalizations = context.appLocalizations;
    final res = await dialogs.showMessage(
      title: appLocalizations.tip,
      message: TextSpan(
        text: appLocalizations.deleteMultipTip(appLocalizations.rule),
      ),
      destructive: true,
      confirmText: appLocalizations.delete,
    );
    if (res != true) {
      return;
    }
    final selectedRules = ref.read(itemsProvider(_key));
    ref
        .read(profileRulesProvider(_profileId).notifier)
        .delAll(selectedRules.cast<int>());
    ref.read(itemsProvider(_key).notifier).value = {};
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _profileId = ProfileIdProvider.of(context)!.profileId;
  }

  Widget _buildRuleItem(
    List<Rule> rules,
    int index,
    Set<dynamic> selected,
    List<String> meshOutbounds,
    Set<String>? names,
  ) {
    final rule = rules[index];
    return ReorderDragStartListener(
      key: ObjectKey(rule),
      index: index,
      child: ItemPositionProvider(
        position: ItemPosition.get(index, rules.length),
        child: Container(
          margin: context.listInsets.page(),
          child: RuleItem(
            isEditing: selected.isNotEmpty,
            isSelected: selected.contains(rule.id),
            rule: rule,
            meshOutbounds: meshOutbounds,
            invalidMessageOf: (rule) =>
                names == null ||
                    rule.customExit ||
                    outboundDefined(
                      rule.ruleTarget ?? '',
                      defined: names,
                      mesh: meshOutbounds,
                    )
                ? null
                : context.appLocalizations.invalidPolicy(rule.ruleTarget ?? ''),
            onSelected: () {
              _handleSelected(rule.id);
            },
            onEdit: (rule) {
              _handleAddOrUpdate(rule);
            },
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    _profileId = ProfileIdProvider.of(context)!.profileId;
    final addedRules = ref.watch(profileRulesProvider(_profileId)).value ?? [];
    final selectedRules = ref.watch(itemsProvider(_key));
    final meshOutbounds = ref.watch(meshOutboundsProvider);
    final outbounds = _watchOutbounds(ref, _profileId);
    final names = outbounds == null ? null : _namesOf(outbounds);
    return PopGuard(
      onPop: selectedRules.isEmpty
          ? null
          : (_) {
              ref.read(itemsProvider(_key).notifier).value = {};
              return false;
            },
      child: SliverMainAxisGroup(
        slivers: [
          SliverToBoxAdapter(
            child: Padding(
              padding: context.listInsets.page(),
              child: ListHeader(
                title: appLocalizations.addedRules,
                caption: appLocalizations.addedRulesAfterScript,
                actions: [
                  if (selectedRules.isNotEmpty) ...[
                    IconButtonData(
                      glyph: AppGlyphs.delete,
                      tooltip: appLocalizations.delete,
                      onPressed: _handleDelete,
                    ),
                    IconButtonData(
                      glyph: AppGlyphs.selectAll,
                      tooltip: appLocalizations.selectAll,
                      onPressed: _handleSelectAll,
                    ),
                  ] else ...[
                    IconButtonData(
                      glyph: AppGlyphs.rulePresets,
                      tooltip: appLocalizations.quickActions,
                      onPressed: _handleQuickActions,
                    ),
                    IconButtonData(
                      glyph: AppGlyphs.addCircle,
                      tooltip: appLocalizations.add,
                      onPressed: _handleAddOrUpdate,
                    ),
                  ],
                ],
              ),
            ),
          ),
          SliverPrismReorderableList(
            itemCount: addedRules.length,
            itemBuilder: (_, index) => _buildRuleItem(
              addedRules,
              index,
              selectedRules,
              meshOutbounds,
              names,
            ),
            proxyDecorator: (child, index, animation) => commonProxyDecorator(
              _buildRuleItem(
                addedRules,
                index,
                selectedRules,
                meshOutbounds,
                names,
              ),
              index,
              animation,
            ),
            itemExtent: ruleItemHeight,
            onReorderItem: ref
                .read(profileRulesProvider(_profileId).notifier)
                .order,
          ),
          if (addedRules.isNotEmpty)
            const SliverToBoxAdapter(child: ListSectionGap()),
          SliverPadding(
            padding: context.listInsets.page(),
            sliver: SliverToBoxAdapter(
              child: generateGroup([_GlobalAddedRulesItem(_profileId)]),
            ),
          ),
          SliverPadding(
            padding: context.listInsets.page(),
            sliver: SliverToBoxAdapter(child: ExitsSection(_profileId)),
          ),
        ],
      ),
    );
  }
}

bool _runsScript(Profile? profile) =>
    profile?.type != ProfileType.custom && profile?.scriptId != null;

/// A custom profile has no profile file: its own groups, the app proxies they
/// name and its own rules stand in.
ClashConfig? _watchOutbounds(WidgetRef ref, int profileId) {
  if (ref.watch(
    profileProvider(
      profileId,
    ).select((state) => state?.type == ProfileType.custom),
  )) {
    final data = ref.watch(customProfileDataProvider(profileId));
    final proxies = ref.watch(customProxiesProvider).value;
    final rules = ref.watch(profileRulesProvider(profileId)).value;
    if (data == null || proxies == null || rules == null) {
      return null;
    }
    return ClashConfig(
      proxyGroups: data.proxyGroups,
      rules: rules,
      proxies: [
        for (final proxy in proxies)
          if (proxy.definition case {
            'name': final String name,
            'type': final String type,
          } when data.namedProxies.contains(name))
            Proxy(name: name, type: type),
      ],
    );
  }
  return ref.watch(clashConfigProvider(profileId)).value;
}

String? _watchFallback(WidgetRef ref, int profileId) =>
    ref.watch(
      profileProvider(
        profileId,
      ).select((state) => state?.type == ProfileType.custom),
    )
    ? matchTargetOf(_watchOutbounds(ref, profileId)?.rules ?? const [])
    : ref.watch(profileMatchTargetProvider(profileId)).value;

Set<String> _namesOf(ClashConfig config) => {
  for (final item in config.proxyGroups) item.name,
  for (final item in config.proxies) item.name,
};

class _OutboundSheet extends ConsumerWidget {
  final int profileId;
  final String title;
  final OutboundPick? Function(WidgetRef ref) selectedOf;

  /// The exit being mapped, whose default then leads the sheet.
  final String? exit;
  final Iterable<String> exits;

  const _OutboundSheet({
    required this.profileId,
    required this.title,
    required this.selectedOf,
    this.exit,
    this.exits = const [],
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final exit = this.exit;
    const defaultPick = (name: '', exit: false);
    final outbounds = ref.watch(profileProvider(profileId).select(_runsScript))
        ? ref.watch(clashConfigProvider(profileId))
        : const AsyncData(ClashConfig());
    if (outbounds case AsyncError(:final error)) {
      return Scaffold(
        title: title,
        body: NullStatus(
          label: appLocalizations.scriptFailed,
          description: switch (error) {
            CoreMethodException(:final rejection) => rejection,
            _ => '$error',
          },
          illustration: NullStatusIllustration.error,
          action: exit == null
              ? null
              : TonalButton(
                  size: TonalButtonSize.bar,
                  label: appLocalizations.exitDefault,
                  onPressed: () => Navigator.of(context).pop(defaultPick),
                ),
        ),
      );
    }
    final clashConfig = _watchOutbounds(ref, profileId);
    final fallback = _watchFallback(ref, profileId);
    final groups = clashConfig?.proxyGroups ?? const [];
    final proxies = clashConfig?.proxies ?? const [];
    final groupTypes = {for (final item in groups) item.name: item.type.name};
    final proxyTypes = {for (final item in proxies) item.name: item.type};
    OutboundPick outbound(String name) => (name: name, exit: false);
    return SelectionSheet<OutboundPick>(
      title: title,
      sections: [
        if (exit != null)
          SelectionSection(
            items: const [defaultPick],
            subtitleBuilder: (_, _) =>
                groupTypes.containsKey(exit) || proxyTypes.containsKey(exit)
                ? exit
                : fallback,
          ),
        SelectionSection(
          label: appLocalizations.basicStrategy,
          items: [
            for (final name in RuleTarget.ruleTargetNames)
              if (!groupTypes.containsKey(name)) outbound(name),
            ...ref.watch(meshOutboundsProvider).map(outbound),
          ],
        ),
        SelectionSection(
          label: appLocalizations.ruleTarget,
          items: groupTypes.keys.map(outbound).toList(),
          subtitleBuilder: (_, item) => groupTypes[item.name] ?? '',
        ),
        SelectionSection(
          label: appLocalizations.proxies,
          items: proxyTypes.keys.map(outbound).toList(),
          subtitleBuilder: (_, item) => proxyTypes[item.name] ?? '',
        ),
        if (exits.isNotEmpty)
          SelectionSection(
            label: appLocalizations.existingExits,
            items: [for (final name in exits) (name: name, exit: true)],
          ),
      ],
      labelBuilder: (item) =>
          item.name.isEmpty ? appLocalizations.exitDefault : item.name,
      selectedOf: selectedOf,
      onSelected: (item) => Navigator.of(context).pop(item),
      loadingStatus: outbounds is AsyncLoading
          ? const NullStatus(illustration: NullStatusIllustration.proxies)
          : null,
    );
  }
}

class ExitsSection extends ConsumerWidget {
  final int? profileId;
  final Set<String>? policies;

  const ExitsSection(int this.profileId, {super.key}) : policies = null;

  const ExitsSection.module(
    this.profileId, {
    super.key,
    required Set<String> this.policies,
  });

  List<String> _watchExits(WidgetRef ref) {
    if (policies case final policies?) {
      return policies.toList();
    }
    final profileId = this.profileId!;
    final own = ref.watch(profileRulesProvider(profileId)).value ?? const [];
    final global = ref.watch(globalRulesProvider).value ?? const [];
    final disabled =
        (ref.watch(profileDisabledRuleIdsProvider(profileId)).value ??
                const <int>[])
            .toSet();
    return customExitsOf([
      ...own,
      ...global.where((rule) => !disabled.contains(rule.id)),
    ]).toList();
  }

  Future<void> _handleSelect(
    BuildContext context,
    WidgetRef ref,
    int profileId,
    String exit,
  ) async {
    final pick = await showNestedSheet<OutboundPick>(
      context,
      builder: (_) => _OutboundSheet(
        profileId: profileId,
        title: exit,
        exit: exit,
        selectedOf: (ref) => (
          name: ref.watch(
            profileProvider(
              profileId,
            ).select((state) => state?.exitTargets[exit] ?? ''),
          ),
          exit: false,
        ),
      ),
    );
    final res = pick?.name;
    if (res == null || !context.mounted) {
      return;
    }
    ref.read(profilesProvider.notifier).updateProfile(profileId, (state) {
      final exitTargets = {...state.exitTargets}..remove(exit);
      return state.copyWith(
        exitTargets: res.isEmpty ? exitTargets : {...exitTargets, exit: res},
      );
    });
    // The added rules page has its own apply button; a module's page has none.
    if (policies != null) {
      ref
          .read(setupActionProvider.notifier)
          .applyProfileDebounce(silence: true);
    }
  }

  Widget _buildExit(
    BuildContext context,
    WidgetRef ref, {
    required int? profileId,
    required String exit,
    required String? target,
    required Set<String>? names,
    required String? fallback,
  }) {
    bool usable(String? name) =>
        name != null &&
        outboundDefined(
          name,
          defined: names!,
          mesh: ref.watch(meshOutboundsProvider),
        );
    final invalid = names != null && target != null && !usable(target);
    final value = target ?? context.appLocalizations.exitDefault;
    final onTap = profileId == null
        ? null
        : () {
            _handleSelect(context, ref, profileId, exit);
          };
    if (policies != null) {
      final row = ListItem(
        title: Text(exit),
        onTap: onTap,
        trailing: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Flexible(
              child: TooltipLabel(
                value,
                style: context.listValueStyle.copyWith(
                  color: invalid ? context.colorScheme.error : null,
                ),
                maxLines: 1,
              ),
            ),
            const GlyphIcon(AppGlyphs.chevronForward),
          ],
        ),
      );
      return profileId == null ? Opacity(opacity: 0.38, child: row) : row;
    }
    final actual = names == null || target != null
        ? null
        : names.contains(exit)
        ? exit
        : usable(fallback)
        ? fallback
        : null;
    return ListItem(
      title: Text(exit),
      subtitle: actual == null ? null : Text(actual),
      trailing: Text(
        value,
        style: AppTextStyle.subheadline
            .of(context)
            .toJetBrainsMono
            .copyWith(
              color: invalid
                  ? context.colorScheme.error
                  : context.colorScheme.tertiary,
            ),
      ),
      onTap: onTap,
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final exits = _watchExits(ref);
    if (exits.isEmpty) {
      return const SizedBox.shrink();
    }
    final appLocalizations = context.appLocalizations;
    final profileId = this.profileId;
    final profile = profileId == null
        ? null
        : ref.watch(profileProvider(profileId));
    final outbounds = profileId == null
        ? null
        : _watchOutbounds(ref, profileId);
    final names = outbounds == null ? null : _namesOf(outbounds);
    final fallback = profileId == null ? null : _watchFallback(ref, profileId);
    return generateSection(
      title: appLocalizations.outboundExit,
      footer: policies == null
          ? null
          : profile == null
          ? appLocalizations.tailnetProxyNoProfile
          : appLocalizations.mitmExitProfileNote(profile.realLabel),
      items: [
        for (final exit in exits)
          _buildExit(
            context,
            ref,
            profileId: profileId,
            exit: exit,
            target: profile?.exitTargets[exit],
            names: names,
            fallback: fallback,
          ),
      ],
    );
  }
}

class _GlobalAddedRulesItem extends ConsumerWidget {
  final int profileId;

  const _GlobalAddedRulesItem(this.profileId);

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final rules = ref.watch(globalRulesProvider).value ?? const <Rule>[];
    final disabled =
        (ref.watch(profileDisabledRuleIdsProvider(profileId)).value ??
                const <int>[])
            .toSet();
    final enabled = rules.where((rule) => !disabled.contains(rule.id)).length;
    return ListItem.open(
      title: Text(context.appLocalizations.controlGlobalAddedRules),
      trailing: rules.isEmpty
          ? null
          : Row(
              spacing: 2,
              mainAxisSize: MainAxisSize.min,
              children: [
                Text('$enabled/${rules.length}'),
                const GlyphIcon(AppGlyphs.chevronForward),
              ],
            ),
      widget: _EditGlobalAddedRules(profileId),
    );
  }
}

class _EditGlobalAddedRules extends ConsumerStatefulWidget {
  final int profileId;

  const _EditGlobalAddedRules(this.profileId);

  @override
  ConsumerState<_EditGlobalAddedRules> createState() =>
      _EditGlobalAddedRulesState();
}

class _EditGlobalAddedRulesState extends ConsumerState<_EditGlobalAddedRules> {
  var _query = SearchQuery('');
  final _searchTexts = Expando<String>();

  int get profileId => widget.profileId;

  void _handleChange(bool status, int ruleId) {
    if (status) {
      ref.read(profileDisabledRuleIdsProvider(profileId).notifier).put(ruleId);
    } else {
      ref.read(profileDisabledRuleIdsProvider(profileId).notifier).del(ruleId);
    }
  }

  void _handleSearch(String query) {
    setState(() {
      _query = SearchQuery(query);
    });
  }

  void _handleToAddedRules() {
    showNestedSheet<void>(context, builder: (_) => const AddedRulesView());
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final disabledRuleIdsState = ref.watch(
      profileDisabledRuleIdsProvider(profileId),
    );
    final disabledRuleIds = (disabledRuleIdsState.value ?? const <int>[])
        .toSet();
    final rulesState = ref.watch(globalRulesProvider);
    final rules = (rulesState.value ?? [])
        .whereMatches(_query, (rule) => rule.searchFields, texts: _searchTexts)
        .toList();
    return Scaffold(
      title: appLocalizations.editGlobalRules,
      searchState: AppBarSearchState(onSearch: _handleSearch),
      body: NullStatusSwitcher(
        isLoading: rulesState.isLoading || disabledRuleIdsState.isLoading,
        isEmpty: rules.isEmpty,
        isSearching: _query.isNotEmpty,
        nullStatus: NullStatus(
          label: appLocalizations.nullTip(appLocalizations.rule),
          illustration: NullStatusIllustration.rules,
          action: TonalButton(
            size: TonalButtonSize.bar,
            label: appLocalizations.goToConfigureAddedRules,
            onPressed: _handleToAddedRules,
          ),
        ),
        child: ScrollConfiguration(
          behavior: const ShowBarScrollBehavior(),
          child: Builder(
            builder: (context) => CustomScrollView(
              slivers: [
                SliverSections(
                  bottom: 16,
                  slivers: [
                    if (_query.isEmpty)
                      SliverToBoxAdapter(
                        child: generateSection(
                          items: [
                            ListItem.open(
                              title: Text(
                                appLocalizations.goToConfigureAddedRules,
                              ),
                              widget: const AddedRulesView(),
                            ),
                          ],
                        ),
                      ),
                    const SliverToBoxAdapter(child: ListSectionGap()),
                    SliverFixedExtentList.builder(
                      itemExtent: ruleItemHeight,
                      itemBuilder: (context, index) {
                        final rule = rules[index];
                        final position = ItemPosition.get(index, rules.length);
                        return ItemPositionProvider(
                          position: position,
                          child: RuleStatusItem(
                            status: !disabledRuleIds.contains(rule.id),
                            rule: rule,
                            onChange: (status) {
                              _handleChange(!status, rule.id);
                            },
                          ),
                        );
                      },
                      itemCount: rules.length,
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
