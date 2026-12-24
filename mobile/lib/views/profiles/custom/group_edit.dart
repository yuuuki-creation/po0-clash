import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/custom_profile_issues.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/pages/editor.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter/scheduler.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'group_fields.dart';
import 'group_options.dart';
import 'members.dart';

Future<bool> _handleSaveProxyGroup(BuildContext context, WidgetRef ref) async {
  final appLocalizations = context.appLocalizations;
  final proxyGroup = ref.read(proxyGroupProvider);
  final profileId = ProfileIdProvider.of(context)!.profileId;
  final profileData = ref.read(customProfileDataProvider(profileId));
  if (profileData == null) {
    return false;
  }
  final issues = ProxyGroupIssueCheck.once(proxyGroup, profileData);
  final filterErrors = await checkFilters(ref, proxyGroupFiltersOf(proxyGroup));
  final blocking = (await issues).where(blocksProxyGroupSave).toList();
  if (!context.mounted) {
    return false;
  }
  // The form stays editable while the core checks the filters.
  if (!identical(ref.read(proxyGroupProvider), proxyGroup)) {
    return _handleSaveProxyGroup(context, ref);
  }
  if (filterErrors != null) {
    blocking.addAll(proxyGroupFilterIssues(appLocalizations, filterErrors));
  }
  if (blocking.isNotEmpty) {
    await showSaveBlocked(context, blocking.getMessage(context));
    return false;
  }
  final ProxyGroup newProxyGroup;
  if (proxyGroup.id == -1) {
    newProxyGroup = proxyGroup.copyWith(id: snowflake.id);
  } else {
    newProxyGroup = proxyGroup;
  }
  final isRepeat = ref
      .read(proxyGroupsProvider(profileId).notifier)
      .put(newProxyGroup);
  if (isRepeat == false) {
    await showSaveBlocked(
      context,
      CustomIssue.duplicateName(newProxyGroup.name).getMessage(context),
    );
    return false;
  }
  // The closing form would otherwise take its stored copy for another group
  // with its name.
  ref.read(proxyGroupProvider.notifier).value = newProxyGroup;
  return true;
}

class EditProxyGroupView extends ConsumerStatefulWidget {
  const EditProxyGroupView({super.key});

  @override
  ConsumerState createState() => _EditProxyGroupViewState();
}

class _EditProxyGroupViewState extends ConsumerState<EditProxyGroupView> {
  static const _validateDelay = Duration(milliseconds: 400);

  late final bool _isNew;
  late Set<ProxyGroupOption> _shown;
  final _removedFrom = <ProxyGroupOption, ProxyGroup>{};
  int _revision = 0;
  bool _submitted = false;
  bool _saving = false;
  Timer? _filterTimer;
  int _filterRequest = 0;
  Map<int, String> _filterErrors = const {};
  late final _issueCheck = ProxyGroupIssueCheck(_handleGroupIssues);
  List<CustomIssue> _groupIssues = const [];

  @override
  void initState() {
    super.initState();
    _isNew = ref.read(proxyGroupProvider).id == -1;
    _shown = _shownIn(ref.read(proxyGroupProvider));
    NestedFormSheet.bindSave(context, _handleSave);
    ref.listenManual(
      proxyGroupProvider.select((state) => (state.filter, state.excludeFilter)),
      (_, _) => _scheduleFilterCheck(),
      fireImmediately: true,
    );
    final profileId = context
        .getInheritedWidgetOfExactType<ProfileIdProvider>()!
        .profileId;
    final profileData = customProfileDataProvider(profileId);
    ref.listenManual(proxyGroupProvider, (_, _) => _checkGroup(profileData));
    ref.listenManual(profileData, (_, _) => _checkGroup(profileData));
    _checkGroup(profileData);
  }

  @override
  void dispose() {
    _filterTimer?.cancel();
    _issueCheck.cancel();
    super.dispose();
  }

  void _checkGroup(ProviderListenable<CustomProfileData?> profileData) {
    final data = ref.read(profileData);
    if (data == null) {
      _issueCheck.cancel();
      _handleGroupIssues(const []);
      return;
    }
    _issueCheck.run(ref.read(proxyGroupProvider), data);
  }

  void _handleGroupIssues(List<CustomIssue> issues) {
    if (!mounted || listEquals(issues, _groupIssues)) {
      return;
    }
    final scheduler = SchedulerBinding.instance;
    if (scheduler.schedulerPhase != SchedulerPhase.persistentCallbacks) {
      setState(() {
        _groupIssues = issues;
      });
      return;
    }
    // Reached from a provider read inside another widget's build.
    _groupIssues = issues;
    scheduler.addPostFrameCallback((_) {
      if (mounted) {
        setState(() {});
      }
    });
  }

  void _scheduleFilterCheck() {
    _filterTimer?.cancel();
    final request = ++_filterRequest;
    final filters = proxyGroupFiltersOf(ref.read(proxyGroupProvider));
    if (filters.every((filter) => filter.isEmpty)) {
      if (_filterErrors.isNotEmpty) {
        setState(() {
          _filterErrors = const {};
        });
      }
      return;
    }
    _filterTimer = Timer(_validateDelay, () async {
      final errors = await checkFilters(ref, filters);
      if (!mounted || request != _filterRequest) {
        return;
      }
      setState(() {
        _filterErrors = errors ?? const {};
      });
    });
  }

  Widget _field<S>(
    S Function(ProxyGroup state) selector,
    Widget Function(S value) builder,
  ) {
    return Consumer(
      builder: (_, ref, _) =>
          builder(ref.watch(proxyGroupProvider.select(selector))),
    );
  }

  /// A removed option is cleared at once, so while its row collapses it shows
  /// the value it had rather than the cleared one.
  Widget _optionField<S>(
    ProxyGroupOption option,
    S Function(ProxyGroup state) selector,
    Widget Function(S value) builder,
  ) {
    return Consumer(
      builder: (_, ref, _) {
        final removedFrom = _shown.contains(option)
            ? null
            : _removedFrom[option];
        return builder(
          removedFrom != null
              ? selector(removedFrom)
              : ref.watch(proxyGroupProvider.select(selector)),
        );
      },
    );
  }

  Future<void> _handleDelete(int profileId) async {
    final appLocalizations = context.appLocalizations;
    final id = ref.read(proxyGroupProvider).id;
    final inUse = await ref.read(profilesActionProvider.notifier).groupsInUse(
      profileId,
      {id},
    );
    if (!mounted) {
      return;
    }
    final res = await dialogs.showMessage(
      message: TextSpan(
        text: inUse.isEmpty
            ? appLocalizations.confirmDeleteProxyGroup
            : appLocalizations.proxyGroupInUse(inUse.join(', ')),
      ),
      destructive: true,
      confirmText: appLocalizations.delete,
    );
    if (res == true && mounted) {
      ref.read(proxyGroupsProvider(profileId).notifier).delAll([id]);
      context.safeNestedPop();
    }
  }

  Future<void> _handleSave() async {
    final profileId = ProfileIdProvider.of(context)!.profileId;
    if (_saving || ref.read(customProfileDataProvider(profileId)) == null) {
      return;
    }
    _saving = true;
    setState(() {
      _submitted = true;
    });
    try {
      if (await _handleSaveProxyGroup(context, ref) && mounted) {
        context.safeNestedPop();
      }
    } finally {
      _saving = false;
    }
  }

  Future<void> _handleQuickEdit() {
    final group = ref.read(proxyGroupProvider);
    return showQuickEdit(
      context,
      title: group.name.isEmpty
          ? context.appLocalizations.quickEdit
          : group.name,
      content: group.definitionYaml,
      schema: EditorSchema.proxyGroup,
      invalidMessage: context.appLocalizations.definitionNotMap,
      apply: (content) {
        final group = readRelaxed(
          content,
          EditorSchema.proxyGroup,
          ref.read(proxyGroupProvider).withDefinitionYaml,
        );
        ref.read(proxyGroupProvider.notifier).value = group;
        if (mounted) {
          setState(() {
            _shown = _shownIn(group);
            _revision++;
          });
        }
      },
    );
  }

  static Set<ProxyGroupOption> _shownIn(ProxyGroup group) => {
    for (final option in ProxyGroupOption.values)
      if (option.isSetIn(group)) option,
  };

  void _handleAddOption(List<ProxyGroupOption> options) {
    final appLocalizations = context.appLocalizations;
    final sections = <String, List<ProxyGroupOption>>{};
    for (final option in options) {
      sections
          .putIfAbsent(option.section(appLocalizations), () => [])
          .add(option);
    }
    Navigator.of(context).push(
      PagedSheetRoute(
        builder: (_) => SelectionSheet<ProxyGroupOption>(
          title: appLocalizations.addSettingEntry,
          sections: [
            for (final MapEntry(:key, :value) in sections.entries)
              SelectionSection(label: key, items: value),
          ],
          labelBuilder: (option) => option.label(appLocalizations),
          selectedOf: (_) => null,
          removeOnSelect: true,
          onSelected: _handleAddedOption,
        ),
      ),
    );
  }

  void _handleAddedOption(ProxyGroupOption option) {
    if (!mounted) {
      return;
    }
    ref.read(proxyGroupProvider.notifier).update(option.reset);
    setState(() {
      _shown = {..._shown, option};
    });
  }

  void _handleRemoveOption(ProxyGroupOption option) {
    _removedFrom[option] = ref.read(proxyGroupProvider);
    ref.read(proxyGroupProvider.notifier).update(option.clear);
    setState(() {
      _shown = {..._shown}..remove(option);
    });
  }

  void _updateGroup(ProxyGroup Function(ProxyGroup state) update) {
    ref.read(proxyGroupProvider.notifier).update(update);
  }

  Widget _numberOption(
    ProxyGroupOption option, {
    required String title,
    required int? Function(ProxyGroup state) selector,
    required ProxyGroup Function(ProxyGroup state, int? value) apply,
    required Widget leading,
    String? suffix,
  }) => _optionField(
    option,
    selector,
    (value) => GroupNumberFieldRow(
      title: title,
      value: value,
      leading: leading,
      suffix: suffix,
      apply: apply,
    ),
  );

  Widget _toggleOption(
    ProxyGroupOption option, {
    required String title,
    required bool Function(ProxyGroup state) selector,
    required ProxyGroup Function(ProxyGroup state, bool next) apply,
    required Widget leading,
  }) => _optionField(
    option,
    selector,
    (enabled) => GroupSwitchFieldRow(
      title: title,
      value: enabled,
      leading: leading,
      onToggle: () => _updateGroup((state) => apply(state, !enabled)),
    ),
  );

  Widget _buildOption(
    ProxyGroupOption option, {
    required List<CustomIssue> emptyFallbackIssues,
  }) {
    final appLocalizations = context.appLocalizations;
    final leading = EntryButton.remove(
      onPressed: () => _handleRemoveOption(option),
    );
    return switch (option) {
      ProxyGroupOption.emptyFallback => _optionField(
        option,
        emptyFallbackOf,
        (value) => GroupPickerFieldRow(
          title: appLocalizations.emptyFallback,
          value: value,
          leading: leading,
          issues: emptyFallbackIssues,
          onPressed: () => showGroupEmptyFallbackOptions(context, ref),
        ),
      ),
      ProxyGroupOption.url => _optionField(
        option,
        (state) => state.url,
        (value) => GroupUrlFieldRow(url: value, leading: leading),
      ),
      ProxyGroupOption.interval => _numberOption(
        option,
        title: appLocalizations.testInterval,
        selector: (state) => state.interval,
        apply: (state, value) => state.copyWith(interval: value),
        leading: leading,
        suffix: 's',
      ),
      ProxyGroupOption.timeout => _numberOption(
        option,
        title: appLocalizations.timeout,
        selector: (state) => state.timeout,
        apply: (state, value) => state.copyWith(timeout: value),
        leading: leading,
        suffix: 'ms',
      ),
      ProxyGroupOption.maxFailedTimes => _numberOption(
        option,
        title: appLocalizations.maxFailedTimes,
        selector: (state) => state.maxFailedTimes,
        apply: (state, value) => state.copyWith(maxFailedTimes: value),
        leading: leading,
      ),
      // The core defaults lazy to true, so an untouched group already tests lazily.
      ProxyGroupOption.lazy => _toggleOption(
        option,
        title: appLocalizations.testWhenUsed,
        selector: (state) => state.lazy ?? true,
        apply: (state, next) => state.copyWith(lazy: next),
        leading: leading,
      ),
      ProxyGroupOption.expectedStatus => _optionField(
        option,
        (state) => state.expectedStatus,
        (value) => GroupExpectedStatusFieldRow(
          expectedStatus: value,
          leading: leading,
        ),
      ),
      ProxyGroupOption.tolerance => _numberOption(
        option,
        title: appLocalizations.tolerance,
        selector: (state) => state.tolerance,
        apply: (state, value) => state.copyWith(tolerance: value),
        leading: leading,
        suffix: 'ms',
      ),
      ProxyGroupOption.defaultSelected => _optionField(
        option,
        (state) => state.defaultSelected,
        (value) => GroupPickerFieldRow(
          title: appLocalizations.defaultSelected,
          value: value == null || value.isEmpty
              ? appLocalizations.defaultText
              : value,
          leading: leading,
          onPressed: () => showGroupDefaultSelectedOptions(context, ref),
        ),
      ),
      ProxyGroupOption.strategy => _optionField(
        option,
        (state) => state.strategy,
        (value) => GroupPickerFieldRow(
          title: appLocalizations.strategy,
          value: (value ?? LoadBalanceStrategy.consistentHashing).value,
          leading: leading,
          onPressed: () => showGroupStrategyOptions(context, ref),
        ),
      ),
      ProxyGroupOption.hashKey => _toggleOption(
        option,
        title: appLocalizations.hashByInUser,
        selector: (state) => state.hashKey == inUserHashKey,
        apply: (state, next) =>
            state.copyWith(hashKey: next ? inUserHashKey : ''),
        leading: leading,
      ),
      ProxyGroupOption.hidden => _toggleOption(
        option,
        title: appLocalizations.hideFromList,
        selector: (state) => state.hidden ?? false,
        apply: (state, next) => state.copyWith(hidden: next),
        leading: leading,
      ),
      ProxyGroupOption.disableUDP => _toggleOption(
        option,
        title: appLocalizations.disableUDP,
        selector: (state) => state.disableUDP ?? false,
        apply: (state, next) => state.copyWith(disableUDP: next),
        leading: leading,
      ),
    };
  }

  Widget _buildOptions({required List<CustomIssue> emptyFallbackIssues}) {
    final appLocalizations = context.appLocalizations;
    final (type, strategy) = ref.watch(
      proxyGroupProvider.select((state) => (state.type, state.strategy)),
    );
    final applicable = [
      for (final option in ProxyGroupOption.values)
        if (option.appliesTo(type, strategy)) option,
    ];
    final shown = applicable.where(_shown.contains).toList();
    final remaining = [
      for (final option in applicable)
        if (!_shown.contains(option)) option,
    ];
    void handleAdd() => _handleAddOption(remaining);
    return generateAnimatedSection(
      title: appLocalizations.options,
      items: [
        for (final option in shown)
          KeyedSubtree(
            key: ValueKey(option),
            child: _buildOption(
              option,
              emptyFallbackIssues: emptyFallbackIssues,
            ),
          ),
        if (remaining.isNotEmpty)
          FormRow(
            key: const ValueKey(#add),
            leading: EntryButton.add(onPressed: handleAdd),
            title: appLocalizations.addSettingEntry,
            titleStyle: TextStyle(color: context.colorScheme.primary),
            onPressed: handleAdd,
          ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final profileId = ProfileIdProvider.of(context)!.profileId;
    final showIncomplete = !_isNew || _submitted;
    final issues = [
      ..._groupIssues,
      ...proxyGroupFilterIssues(appLocalizations, _filterErrors),
    ].where((issue) => showIncomplete || !issue.isIncomplete).toList();
    final nameInvalid = issues.any(
      (issue) =>
          issue is EmptyNameIssue ||
          issue is ReservedNameIssue ||
          issue is DuplicateNameIssue,
    );
    final emptyFallbackIssues = issues
        .whereType<InvalidEmptyFallbackIssue>()
        .toList();
    return Scaffold(
      iconActions: [
        customQuickEditAction(context, onPressed: _handleQuickEdit),
      ],
      confirmationAction: customSaveAction(context, onPressed: _handleSave),
      body: CustomScrollView(
        key: ValueKey(_revision),
        slivers: [
          SliverSections(
            banner: CustomIssuesBanner(issues: issues),
            padded: false,
            slivers: [
              SliverPadding(
                padding: context.listInsets.page(),
                sliver: SliverList.list(
                  children: [
                    generateSection(
                      title: appLocalizations.general,
                      items: [
                        _field(
                          (state) => state.name,
                          (value) => GroupNameFieldRow(
                            name: value,
                            invalid: nameInvalid,
                            onSubmitted: _handleSave,
                          ),
                        ),
                        _field(
                          (state) => state.type,
                          (value) => GroupTypeFieldRow(
                            type: value,
                            onPressed: () => showGroupTypeOptions(context, ref),
                          ),
                        ),
                        _field(
                          (state) => state.icon,
                          (value) => GroupIconFieldRow(
                            icon: value,
                            onPressed: () =>
                                showGroupIconPicker(context, ref, value?.value),
                          ),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
              SliverPadding(
                padding: context.listInsets.page(),
                sliver: const ProxyGroupMembersSliver(),
              ),
              SliverPadding(
                padding: context.listInsets.page().copyWith(
                  bottom: 20 + context.bottomInset,
                ),
                sliver: SliverList.list(
                  children: [
                    _buildOptions(emptyFallbackIssues: emptyFallbackIssues),
                    generateSection(
                      title: appLocalizations.action,
                      items: [
                        if (!_isNew)
                          FormRow(
                            title: appLocalizations.delete,
                            titleStyle: TextStyle(
                              color: context.colorScheme.error,
                            ),
                            onPressed: () {
                              _handleDelete(profileId);
                            },
                          ),
                      ],
                    ),
                  ],
                ),
              ),
            ],
          ),
        ],
      ),
      title: _isNew
          ? appLocalizations.addProxyGroup
          : appLocalizations.editProxyGroup,
    );
  }
}
