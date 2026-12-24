import 'package:collection/collection.dart';
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/mitm_module_file.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/profiles/extend/added_rules.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'mitm_module_actions.dart';
import 'mitm_module_lines.dart';

MitmModule? _moduleOf(WidgetRef ref, int id) => ref.watch(
  mitmModulesProvider.select(
    (state) => state.value?.firstWhereOrNull((item) => item.id == id),
  ),
);

class MitmModuleView extends ConsumerWidget {
  const MitmModuleView({super.key, required this.id});

  final int id;

  String _skipReason(
    AppLocalizations appLocalizations,
    MitmModuleIgnoredLine skip,
  ) {
    final reason = switch (skip.reason) {
      'section' when skip.detail != null => appLocalizations.mitmSkipSection(
        skip.detail!,
      ),
      'section' => appLocalizations.mitmSkipNoSection,
      'appOnly' => appLocalizations.mitmSkipAppOnly,
      'proxies' => appLocalizations.mitmSkipProxies,
      'setting' => appLocalizations.mitmSkipSetting,
      'managedCa' => appLocalizations.mitmSkipManagedCa,
      'requirement' => appLocalizations.mitmSkipRequirement,
      'requirementUnreadable' => appLocalizations.mitmSkipRequirementUnreadable,
      'scriptType' => appLocalizations.mitmSkipScriptType,
      'event' => appLocalizations.mitmSkipEvent,
      'disabled' => appLocalizations.mitmSkipDisabled,
      'finalRule' => appLocalizations.mitmSkipFinalRule,
      'deviceRule' => appLocalizations.mitmSkipDeviceRule,
      'ruleType' => appLocalizations.mitmSkipRule,
      'policy' => appLocalizations.mitmSkipPolicy,
      'nestedRuleSet' => appLocalizations.mitmSkipNestedRuleSet,
      'reflect' => appLocalizations.mitmSkipReflect,
      'skipVerifyAll' => appLocalizations.mitmSkipSkipVerifyAll,
      'noAttachment' => appLocalizations.mitmSkipRelativeData,
      'condition' => appLocalizations.mitmSkipCondition,
      'runtimeValue' => appLocalizations.mitmSkipRuntimeValue,
      _ => appLocalizations.mitmSkipUnreadable,
    };
    return switch (skip.detail) {
      final detail? when skip.reason != 'section' => '$reason\n$detail',
      _ => reason,
    };
  }

  /// A module written for Apple systems still applies, so this only warns.
  String? _systemTip(AppLocalizations appLocalizations, String? target) {
    final current = switch (true) {
      _ when system.isMacOS => 'mac',
      _ when system.isAndroid => 'android',
      _ when system.isWindows => 'windows',
      _ => 'linux',
    };
    if (target == null || target.toLowerCase().contains(current)) {
      return null;
    }
    return appLocalizations.mitmModuleSystemTip(target);
  }

  Widget _linesItem(
    String title, {
    required int count,
    required int invalid,
    required List<MitmShownLine> Function() linesOf,
    String? note,
    bool rules = false,
    Map<String, Map<String, Object?>> Function()? ruleSetsOf,
    List<PopupMenuItem> Function(MitmShownLine line)? menuItemsOf,
  }) {
    return Builder(
      builder: (context) {
        final appLocalizations = context.appLocalizations;
        final summary = mitmCountLabel(appLocalizations, invalid, count);
        return ListItem.open(
          title: Text(title),
          subtitle: Text([summary, ?note].join('\n')),
          builder: (_) => MitmModuleLinesView(
            title: title,
            lines: linesOf(),
            rules: rules,
            ruleSets: ruleSetsOf?.call() ?? const {},
            menuItemsOf: menuItemsOf,
          ),
        );
      },
    );
  }

  Widget _hostsItem(
    AppLocalizations appLocalizations,
    String title,
    List<MitmHostRow> hosts,
  ) {
    return ListItem.open(
      title: Text(title),
      subtitle: Text(
        mitmCountLabel(
          appLocalizations,
          hosts.where((host) => host.issue != null).length,
          hosts.length,
        ),
      ),
      builder: (_) => MitmModuleHostsView(title: title, hosts: hosts),
    );
  }

  List<Widget> _sourceItems(
    BuildContext context,
    WidgetRef ref,
    MitmModule module,
  ) {
    final appLocalizations = context.appLocalizations;
    final url = module.url;
    final isUpdating = isUpdatingProvider(module.updatingKey);
    return [
      Consumer(
        builder: (_, ref, _) => ListItem(
          title: Text(appLocalizations.source),
          subtitle: Text(url ?? appLocalizations.local),
          onTap: url == null || ref.watch(isUpdating)
              ? null
              : () => editMitmModuleUrl(ref, module),
        ),
      ),
      ListItem(
        title: Text(appLocalizations.lastUpdated),
        trailing: LastUpdateTimeText(
          lastUpdateDate: module.lastUpdateTime,
          style: context.listCaptionStyle,
        ),
      ),
      if (url == null)
        ListItem(
          title: Text(appLocalizations.edit),
          onTap: () => openMitmModuleEditor(context, ref, module: module),
        ),
      if (url != null)
        Consumer(
          builder: (_, ref, _) {
            final updating = ref.watch(isUpdating);
            return ListItem(
              title: Text(appLocalizations.update),
              trailing: updating ? const ActivityIndicator(size: 24) : null,
              onTap: updating ? null : () => updateMitmModule(ref, module),
            );
          },
        ),
    ];
  }

  Future<void> _attach(WidgetRef ref, MitmModule module) async {
    final action = ref.read(mitmModulesActionProvider.notifier);
    final file = await globalState.safeRun(picker.pickerFile);
    if (file == null) {
      return;
    }
    await globalState.loadingRun(
      () async => action.attach(module, file.name, await file.readBytes()),
      title: currentAppLocalizations.mitmAddLocalFile,
      tag: LoadingTag.mitm,
    );
  }

  Future<void> _detach(WidgetRef ref, MitmModule module, String name) async {
    final appLocalizations = currentAppLocalizations;
    final action = ref.read(mitmModulesActionProvider.notifier);
    final res = await dialogs.showMessage(
      title: appLocalizations.tip,
      message: TextSpan(text: appLocalizations.deleteTip(name)),
      destructive: true,
      confirmText: appLocalizations.delete,
    );
    if (res == true) {
      await action.detach(module, name);
    }
  }

  List<Widget> _attachmentItems(
    BuildContext context,
    WidgetRef ref,
    MitmModule module,
  ) {
    final appLocalizations = context.appLocalizations;
    return [
      for (final name in mitmAttachments(module).keys)
        ContextMenuRegion(
          menuItems: [
            PopupMenuItem(
              danger: true,
              glyph: AppGlyphs.delete,
              label: appLocalizations.delete,
              onPressed: () => _detach(ref, module, name),
            ),
          ],
          child: ListItem(title: Text(name)),
        ),
      ListItem(
        title: Text(appLocalizations.mitmAddLocalFile),
        onTap: () => _attach(ref, module),
      ),
    ];
  }

  Widget _argumentItem(
    WidgetRef ref,
    MitmModule module,
    MitmModuleArgumentView argument,
  ) {
    final title = argument.label ?? argument.name;
    final value = module.arguments[argument.name] ?? argument.defaultValue;
    Future<void> save(String next) async {
      final action = ref.read(mitmModulesActionProvider.notifier);
      final changed = await globalState.safeRun(
        () => action.setArguments(module, {
          ...module.arguments,
          argument.name: next,
        }),
        title: module.name,
        silence: false,
      );
      if (ref.context.mounted) {
        await offerMitmModule(ref, changed);
      }
    }

    return switch (argument.type) {
      MitmArgumentType.switcher => ListItem.toggle(
        title: Text(title),
        value: value == 'true',
        onChanged: (next) => save(next.toString()),
      ),
      MitmArgumentType.select => ListItem.options(
        title: Text(title),
        options: argument.options.contains(value)
            ? argument.options
            : [value, ...argument.options],
        value: value,
        textBuilder: (option) => option,
        onChanged: save,
      ),
      MitmArgumentType.text => ListItem.input(
        title: Text(title),
        subtitle: value.isEmpty ? null : Text(value),
        dialogTitle: title,
        value: value,
        keyboardType: TextInputType.url,
        onChanged: (next) {
          if (next != null) {
            save(next);
          }
        },
      ),
    };
  }

  String? _aboutFooter(
    AppLocalizations appLocalizations,
    MitmModule module,
    MitmModuleDetails? content, {
    Object? readError,
  }) {
    final paragraphs = [
      if (module.description.isNotEmpty) module.description,
      if (readError != null)
        userFacingErrorMessage(readError, appLocalizations),
      ?_systemTip(appLocalizations, module.system),
      if (content?.read.meta.requirement case final requirement?
          when content?.read.off != null)
        appLocalizations.mitmModuleRequirementTip(requirement),
    ];
    return paragraphs.isEmpty ? null : paragraphs.join('\n\n');
  }

  String _resourceState(
    AppLocalizations appLocalizations,
    MitmModuleResourceStatus resource,
  ) => switch ((resource.state, resource.error)) {
    (MitmResourceState.ok, _) => appLocalizations.mitmResourceOk,
    (MitmResourceState.fetching, _) => appLocalizations.mitmResourceFetching,
    (MitmResourceState.missing, _) => appLocalizations.mitmResourceMissing,
    (_, MitmFetchFailure(reason: 'http', :final status?)) =>
      appLocalizations.mitmFetchHttp(status),
    (_, MitmFetchFailure(reason: 'dns')) => appLocalizations.mitmFetchDns,
    (_, MitmFetchFailure(reason: 'tls')) => appLocalizations.mitmFetchTls,
    (_, MitmFetchFailure(reason: 'timeout')) =>
      appLocalizations.mitmFetchTimeout,
    (_, MitmFetchFailure(reason: 'connection')) =>
      appLocalizations.mitmFetchConnection,
    _ => appLocalizations.mitmFetchOther,
  };

  Widget _resourceItem(
    BuildContext context,
    MitmModuleResourceStatus resource,
  ) => ListItem(
    title: Text(resource.url, maxLines: 1, overflow: TextOverflow.ellipsis),
    subtitle: Text(
      _resourceState(context.appLocalizations, resource),
      style: resource.state == MitmResourceState.failed
          ? TextStyle(color: context.colorScheme.error)
          : null,
    ),
    trailing: resource.state == MitmResourceState.fetching
        ? const ActivityIndicator(size: 24)
        : null,
  );

  Widget _fetchResourcesItem(
    BuildContext context,
    WidgetRef ref,
    MitmModule module,
  ) => ListItem(
    title: Text(context.appLocalizations.mitmResourcesFetch),
    onTap: () {
      final action = ref.read(mitmModulesActionProvider.notifier);
      globalState.safeRun(
        () => action.fetchResources(module),
        title: module.name,
        silence: false,
      );
    },
  );

  Widget _networkItem(BuildContext context, MitmNetworkChangeState state) {
    final appLocalizations = context.appLocalizations;
    return ListItem(
      title: Text(mitmNetworkChangeTitle(appLocalizations, state.change)),
      subtitle: Text(
        [
          mitmNetworkChangeValue(appLocalizations, state.change),
          if (state.replacedBy case final module?)
            appLocalizations.mitmChangeReplacedBy(module)
          else if (state.overridesYours)
            appLocalizations.mitmChangeOverridesYours,
        ].join('\n'),
      ),
    );
  }

  String? _argumentsFooter(MitmModuleDetails content) {
    final lines = [
      ?content.read.meta.argumentsDesc,
      for (final argument in content.read.arguments)
        if (argument.desc case final description?)
          '${argument.label ?? argument.name}: $description',
    ];
    return lines.isEmpty ? null : lines.join('\n');
  }

  Widget _deferredSlivers(
    BuildContext context,
    WidgetRef ref, {
    required MitmModule module,
    required MitmModuleDetails? content,
    required MitmModuleStatus? status,
    required List<MitmNetworkChangeState> networkChanges,
    required List<MitmModuleResourceStatus> resources,
  }) {
    final appLocalizations = context.appLocalizations;
    return SliverMainAxisGroup(
      slivers: [
        if (content != null)
          generateSliverSection(
            title: appLocalizations.arguments,
            items: content.read.arguments,
            itemBuilder: (argument) => _argumentItem(ref, module, argument),
            footer: _argumentsFooter(content),
          ),
        if (content != null)
          SliverToBoxAdapter(
            child: ExitsSection.module(
              ref.watch(currentProfileIdProvider),
              policies: content.read.namedPolicies,
            ),
          ),
        if (resources.isNotEmpty)
          generateSliverSection<MitmModuleResourceStatus?>(
            title: appLocalizations.mitmResources,
            items: [...resources, null],
            itemBuilder: (resource) => resource == null
                ? _fetchResourcesItem(context, ref, module)
                : _resourceItem(context, resource),
          ),
        generateSliverSection(
          title: appLocalizations.mitmNetworkChanges,
          items: networkChanges,
          itemBuilder: (state) => _networkItem(context, state),
          footer: appLocalizations.mitmNetworkRisk,
          last: content == null,
        ),
        if (content != null)
          SliverToBoxAdapter(
            child: MemoBuilder(
              inputs: [
                content,
                module.enabled,
                for (final rule
                    in status?.refusedRules ?? const <MitmRefusedRule>[]) ...[
                  rule.line,
                  rule.detail,
                ],
              ],
              builder: (context) =>
                  _rulesSection(context, ref, module, content, status),
            ),
          ),
      ],
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final module = _moduleOf(ref, id);
    final details = ref.watch(mitmModuleContentProvider(id));
    final content = details.value;
    final status = ref.watch(mitmModuleStatusProvider).value?['$id'];
    final networkChanges =
        ref.watch(mitmModuleNetworkChangesProvider(id)).value ?? const [];
    final resources = status?.resources ?? const <MitmModuleResourceStatus>[];
    return Scaffold(
      title: module?.name ?? appLocalizations.mitmModule,
      body: NullStatusSwitcher(
        isLoading: module == null || details.isLoading && !details.hasValue,
        child: module == null
            ? const SizedBox()
            : ArrivalCacheExtentBuilder(
                builder: (cacheExtent) => CustomScrollView(
                  scrollCacheExtent: cacheExtent,
                  slivers: [
                    SliverSections(
                      bottom: 16,
                      slivers: [
                        SliverToBoxAdapter(
                          child: generateSection(
                            items: [
                              ListItem.toggle(
                                title: Text(appLocalizations.enabled),
                                value: module.enabled,
                                onChanged: (value) =>
                                    setMitmModuleEnabled(ref, module, value),
                              ),
                            ],
                            footer: _aboutFooter(
                              appLocalizations,
                              module,
                              content,
                              readError: details.hasValue
                                  ? null
                                  : details.error,
                            ),
                          ),
                        ),
                        SliverToBoxAdapter(
                          child: generateSection(
                            title: appLocalizations.source,
                            items: _sourceItems(context, ref, module),
                          ),
                        ),
                        if (!module.isRemote)
                          SliverToBoxAdapter(
                            child: generateSection(
                              title: appLocalizations.mitmAttachments,
                              items: _attachmentItems(context, ref, module),
                              footer: appLocalizations.mitmAttachmentsDesc,
                              last: content == null && networkChanges.isEmpty,
                            ),
                          ),
                        NextFrame.sliver(
                          child: _deferredSlivers(
                            context,
                            ref,
                            module: module,
                            content: content,
                            status: status,
                            networkChanges: networkChanges,
                            resources: resources,
                          ),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
      ),
    );
  }

  Widget _rulesSection(
    BuildContext context,
    WidgetRef ref,
    MitmModule module,
    MitmModuleDetails content,
    MitmModuleStatus? status,
  ) {
    final appLocalizations = context.appLocalizations;
    final refused = {
      for (final rule in status?.refusedRules ?? const <MitmRefusedRule>[])
        rule.line: rule.detail,
    };
    return generateSection(
      title: appLocalizations.rules,
      items: [
        for (final list in MitmList.values)
          if (list == MitmList.hostname) ...[
            if (content.hostRows case final hosts when hosts.isNotEmpty)
              _hostsItem(appLocalizations, list.label, hosts),
          ] else if (content.lists[list] case final lines?
              when lines.isNotEmpty)
            _linesItem(
              list.label,
              count: lines.length,
              invalid: lines.where((line) => line.issue != null).length,
              linesOf: () => [
                for (final line in lines)
                  (text: line.text, issue: line.issue, view: line.view),
              ],
              note: list == MitmList.clientSourceAddress
                  ? appLocalizations.mitmClientSourceTunTip
                  : null,
              menuItemsOf: list == MitmList.script && module.enabled
                  ? (line) => [?mitmRunScriptItem(ref, line.view)]
                  : null,
            ),
        if (content.read.rules.isNotEmpty)
          _linesItem(
            appLocalizations.mitmRoutingRules,
            count: content.read.rules.length,
            invalid: content.read.rules
                .where((rule) => refused[rule.line] != null)
                .length,
            linesOf: () => [
              for (final rule in content.read.rules)
                mitmRuleLine(rule, refused[rule.line]),
            ],
            rules: true,
            ruleSetsOf: () => {
              for (final set in content.read.ruleSets)
                set.name: {'url': ?set.url, 'path': ?set.file},
            },
          ),
        if (content.read.ignored.isNotEmpty)
          ListItem.open(
            title: Text(appLocalizations.mitmIgnoredLines),
            subtitle: Text(
              appLocalizations.itemsCount(content.read.ignored.length),
            ),
            builder: (_) => MitmModuleLinesView(
              title: appLocalizations.mitmIgnoredLines,
              notes: true,
              lines: [
                for (final skip in content.read.ignored)
                  (
                    text: skip.text,
                    issue: _skipReason(appLocalizations, skip),
                    view: null,
                  ),
              ],
            ),
          ),
      ],
      footer: [
        appLocalizations.mitmModuleRulesDesc,
        if (content.read.rules.any(isMitmRequestRule))
          appLocalizations.mitmRequestRulesDesc,
      ].join(' '),
      last: true,
    );
  }
}
