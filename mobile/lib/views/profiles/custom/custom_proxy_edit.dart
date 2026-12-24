import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/custom_proxy_names.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'custom_proxy_collections.dart';
import 'custom_proxy_fields.dart';
import 'custom_proxy_pem_field.dart';
import 'custom_proxy_share_links.dart';

Future<String> customProxyDeleteMessage(
  WidgetRef ref,
  Set<int> ids,
  String fallback,
) async {
  final names = {
    for (final proxy
        in ref.read(customProxiesProvider).value ?? const <CustomProxy>[])
      if (ids.contains(proxy.id)) proxy.name,
  };
  final users = await ref
      .read(profilesActionProvider.notifier)
      .proxyUsers(names);
  if (users.isEmpty) {
    return fallback;
  }
  return currentAppLocalizations.providerInUse(
    names.join(', '),
    users.map((profile) => profile.realLabel).join(', '),
  );
}

Future<bool> _handleSaveCustomProxy(
  BuildContext context,
  WidgetRef ref, {
  required ValueChanged<String> onCoreRejected,
}) async {
  final proxy = ref.read(customProxyProvider);
  // A source still loading reads as empty below and would pass any name.
  Set<String> groupNames = const {};
  try {
    (_, groupNames) = await (
      ref.read(customProxiesProvider.future),
      ref.read(customGroupNamesProvider.future),
    ).wait;
  } catch (_) {}
  if (!context.mounted) {
    return false;
  }
  final issues = customProxyIssues(
    proxy,
    proxies: ref.read(customProxiesProvider).value ?? const [],
    groupNames: groupNames,
  );
  if (issues.isEmpty) {
    try {
      final rejected = await ref.read(coreHandlerProvider).validateProxies([
        proxy.definition,
      ]);
      if (rejected[0] case final issue?) {
        issues.add(CustomIssue.coreRejected(issue));
      }
    } catch (error) {
      issues.add(CustomIssue.coreRejected(compactError(error)));
    }
  }
  if (!context.mounted) {
    return false;
  }
  // The form stays editable while the core checks the proxy.
  if (!identical(ref.read(customProxyProvider), proxy)) {
    return _handleSaveCustomProxy(context, ref, onCoreRejected: onCoreRejected);
  }
  if (issues.isNotEmpty) {
    if (issues case [CoreRejectedIssue(:final message)]) {
      onCoreRejected(message);
    }
    await showSaveBlocked(context, issues.getMessage(context));
    return false;
  }
  final saved = proxy.id == -1 ? proxy.copyWith(id: snowflake.id) : proxy;
  ref.read(customProxiesProvider.notifier).put(saved);
  // The closing form would otherwise take its stored copy for another proxy
  // with its name.
  ref.read(customProxyProvider.notifier).value = saved;
  return true;
}

class EditCustomProxyView extends ConsumerStatefulWidget {
  const EditCustomProxyView({super.key});

  @override
  ConsumerState<EditCustomProxyView> createState() =>
      _EditCustomProxyViewState();
}

class _EditCustomProxyViewState extends ConsumerState<EditCustomProxyView> {
  static const _validateDelay = Duration(milliseconds: 400);

  late final bool _isNew;
  Timer? _validateTimer;
  int _validateRequest = 0;
  String? _coreError;
  bool _saving = false;
  bool _submitted = false;
  late Set<ProxyField> _shown;

  /// Added options not given a value since, the only ones a save keeps empty.
  late Set<ProxyField> _untouched;

  /// Bumped when the whole mapping is replaced, so the fields drop the text
  /// they were initialized with.
  int _revision = 0;

  @override
  void initState() {
    super.initState();
    final proxy = ref.read(customProxyProvider);
    _isNew = proxy.id == -1;
    _shown = _shownIn(proxy);
    _untouched = {
      for (final field in proxy.emptyOptions)
        if (!_hasValue(proxy, field)) field,
    };
    NestedFormSheet.bindSave(context, _handleSave);
    ref.listenManual(customProxyProvider, (_, proxy) {
      _untouched.removeWhere((field) => _hasValue(proxy, field));
    });
    ref.listenManual(
      customProxyProvider.select((state) => state.definition),
      (_, _) => _scheduleValidate(),
      fireImmediately: true,
    );
  }

  @override
  void dispose() {
    _validateTimer?.cancel();
    super.dispose();
  }

  void _scheduleValidate() {
    _validateTimer?.cancel();
    _validateTimer = Timer(_validateDelay, _validate);
  }

  Future<void> _handleQuickEdit() async {
    final appLocalizations = context.appLocalizations;
    final core = ref.read(coreHandlerProvider);
    var link = '';
    try {
      link = (await core.encodeShareLinks([
        ref.read(customProxyProvider).definition,
      ])).single;
    } catch (_) {}
    if (!mounted) {
      return;
    }
    final definition = await dialogs.showCommonDialog<Map<String, dynamic>>(
      child: ShareLinkDialog(
        initialLink: link,
        read: (text) async {
          final results = await core.decodeShareLinks([
            text,
            if (link.isNotEmpty) link,
          ]);
          final definitions = results.first;
          if (definitions.isEmpty) {
            throw MessageException(appLocalizations.shareLinksInvalid);
          }
          if (definitions.length > 1) {
            throw MessageException(appLocalizations.singleShareLinkOnly);
          }
          return withUnlinkedFields(
            definitions.single,
            previous: ref.read(customProxyProvider).definition,
            linked: results.skip(1).firstOrNull?.singleOrNull,
          );
        },
      ),
    );
    if (definition == null || !mounted) {
      return;
    }
    _fillFromLink(definition);
  }

  void _fillFromLink(Map<String, dynamic> definition) {
    final current = ref.read(customProxyProvider);
    final named = (definition['name'] ?? '') == '' && current.name.isNotEmpty
        ? {...definition, 'name': current.name}
        : importedCustomProxies(
            [definition],
            groupNames: ref.read(customGroupNamesProvider).value ?? const {},
            existing: [
              for (final proxy in ref.read(customProxiesProvider).value ?? [])
                if (proxy.id != current.id) proxy,
            ],
          ).single.definition;
    final next = _withShown(current.copyWith(definition: named), {
      for (final field in _shown)
        if (!_hasValue(current, field)) field,
    });
    ref.read(customProxyProvider.notifier).value = next;
    setState(() {
      _shown = _shownIn(next);
      _revision++;
    });
  }

  static bool _hasValue(CustomProxy proxy, ProxyField field) =>
      field.kind == ProxyFieldKind.map
      ? proxy.stringMapOf(field).isNotEmpty
      : proxy.valueOf(field) != null;

  static Set<ProxyField> _shownIn(CustomProxy proxy) => {
    for (final field in proxy.options)
      if (_hasValue(proxy, field) || proxy.emptyOptions.contains(field)) field,
  };

  CustomProxy _withShown(CustomProxy proxy, Set<ProxyField> shown) =>
      proxy.copyWith(
        emptyOptions: {
          for (final field in shown)
            if (!_hasValue(proxy, field) && _untouched.contains(field)) field,
        },
      );

  /// Keeps a row for every option [proxy] offers that has a value, was shown,
  /// or was [unlocked] by the change that led to [proxy].
  void _syncShown(
    CustomProxy proxy, {
    Iterable<ProxyField> unlocked = const [],
  }) {
    final shown = {
      for (final field in proxy.options)
        if (_shown.contains(field) ||
            unlocked.contains(field) ||
            _hasValue(proxy, field))
          field,
    };
    _untouched.addAll(unlocked.where((field) => !_hasValue(proxy, field)));
    ref.read(customProxyProvider.notifier).value = _withShown(proxy, shown);
    setState(() {
      _shown = shown;
    });
  }

  Future<void> _validate() async {
    final request = ++_validateRequest;
    final definition = ref.read(customProxyProvider).definition;
    String? error;
    try {
      final issues = await ref.read(coreHandlerProvider).validateProxies([
        definition,
      ]);
      error = issues[0];
    } catch (_) {
      error = null;
    }
    if (!mounted || request != _validateRequest || error == _coreError) {
      return;
    }
    setState(() {
      _coreError = error;
    });
  }

  void _update(String key, Object? value) {
    ref
        .read(customProxyProvider.notifier)
        .update((state) => state.withValue(key, value));
  }

  void _updateField(ProxyField field, Object? value) {
    ref
        .read(customProxyProvider.notifier)
        .update((state) => state.withField(field, value));
  }

  String? _requiredHint(CustomProxy proxy, String key) =>
      proxy.requiredKeys.contains(key)
      ? context.appLocalizations.required
      : null;

  void _updateOption(ProxyField field, Object? value) {
    final proxy = ref.read(customProxyProvider);
    final next = proxy.withField(field, value);
    final offered = proxy.options;
    _syncShown(
      next,
      unlocked: [
        for (final option in next.options)
          if (!offered.contains(option) && !option.onDemand) option,
      ],
    );
  }

  Widget _buildTextItem({
    required String title,
    required String key,
    required String? value,
    required int maxLength,
    String? hintText,
    bool digitsOnly = false,
    bool policyName = false,
    bool invalid = false,
    Widget? leading,
    ValueChanged<Object?>? onChanged,
  }) {
    return ProxyTextFieldRow(
      title: title,
      fieldKey: key,
      revision: _revision,
      value: value,
      maxLength: maxLength,
      hintText: hintText,
      digitsOnly: digitsOnly,
      policyName: policyName,
      invalid: invalid,
      leading: leading,
      onChanged: onChanged ?? (value) => _update(key, value),
    );
  }

  Widget _buildSecretItem({
    required String title,
    required String key,
    required String? value,
    String? hintText,
    Widget? leading,
    ValueChanged<Object?>? onChanged,
  }) {
    return FormRow(
      title: title,
      leading: leading,
      trailing: FormRowSecretTextField(
        key: ValueKey('$key-$_revision'),
        initialValue: value,
        hintText: hintText ?? context.appLocalizations.optional,
        inputFormatters: TextInputLimits.limit(TextInputLimits.password),
        onChanged: onChanged ?? (value) => _update(key, value),
      ),
    );
  }

  Widget _buildField(CustomProxy proxy, ProxyField field, {Widget? leading}) {
    final appLocalizations = context.appLocalizations;
    final title = field.label(appLocalizations);
    final key = field.path.join('.');
    final value = proxy.valueOf(field);
    final hintText = _requiredHint(proxy, key);
    void update(Object? value) => _updateField(field, value);
    return switch (field.kind) {
      ProxyFieldKind.text || ProxyFieldKind.number => _buildTextItem(
        title: title,
        key: key,
        value: value?.toString(),
        maxLength: field.maxLength,
        hintText: field.hintText ?? hintText,
        digitsOnly: field.kind == ProxyFieldKind.number,
        leading: leading,
        onChanged: update,
      ),
      ProxyFieldKind.secret => _buildSecretItem(
        title: title,
        key: key,
        value: value?.toString(),
        hintText: hintText,
        leading: leading,
        onChanged: update,
      ),
      ProxyFieldKind.toggle => ProxySwitchFieldRow(
        title: title,
        value: value == true,
        leading: leading,
        onChanged: (value) => _updateOption(field, value),
      ),
      ProxyFieldKind.choice => ProxyPickerFieldRow(
        title: title,
        value: value?.toString() ?? hintText ?? appLocalizations.optional,
        leading: leading,
        onPressed: () => _handleSelectChoice(field),
      ),
      ProxyFieldKind.list => ProxyListFieldRow(
        proxy: proxy,
        title: title,
        path: field.path,
        itemMaxLength: field.maxLength,
        leading: leading,
      ),
      ProxyFieldKind.map => ProxyMapFieldRow(
        proxy: proxy,
        field: field,
        title: title,
        leading: leading,
      ),
      ProxyFieldKind.certificate ||
      ProxyFieldKind.privateKey => ProxyPemFieldRow(
        proxy: proxy,
        field: field,
        title: title,
        hintText: hintText ?? appLocalizations.optional,
        leading: leading,
      ),
    };
  }

  Future<void> _handleSelectType() async {
    final capabilities = ref.read(coreCapabilitiesStateProvider);
    final res = await _selectChoice(
      title: context.appLocalizations.proxyType,
      items: customProxyTypes.where(capabilities.supportsProxyType).toList(),
      selectedOf: (state) => state.type,
    );
    if (res == null) {
      return;
    }
    _syncShown(ref.read(customProxyProvider).withType(res));
  }

  Future<void> _handleSelectChoice(ProxyField field) async {
    final res = await _selectChoice(
      title: field.label(context.appLocalizations),
      items: ref
          .read(coreCapabilitiesStateProvider)
          .supportedChoices(
            field,
            ref.read(customProxyProvider).choicesOf(field),
          ),
      selectedOf: (state) => state.valueOf(field)?.toString(),
    );
    if (res == null) {
      return;
    }
    _updateOption(field, res);
  }

  Future<String?> _selectChoice({
    required String title,
    required List<String> items,
    required String? Function(CustomProxy state) selectedOf,
  }) {
    return Navigator.of(context).push(
      PagedSheetRoute(
        builder: (context) => SelectionSheet<String>(
          title: title,
          sections: [SelectionSection(items: items)],
          labelBuilder: (item) => item,
          selectedOf: (ref) =>
              ref.watch(customProxyProvider.select(selectedOf)),
          onSelected: (item) => Navigator.of(context).pop(item),
        ),
      ),
    );
  }

  void _handleAddOption(List<ProxyField> fields) {
    final appLocalizations = context.appLocalizations;
    final sections = {
      for (final section in ProxyOptionSection.values)
        section: [
          for (final field in fields)
            if (field.section == section) field,
        ],
    };
    Navigator.of(context).push(
      PagedSheetRoute(
        builder: (_) => SelectionSheet<ProxyField>(
          title: appLocalizations.addSettingEntry,
          sections: [
            for (final MapEntry(:key, :value) in sections.entries)
              if (value.isNotEmpty)
                SelectionSection(
                  label: key.label(appLocalizations),
                  items: value,
                ),
          ],
          labelBuilder: (field) => field.label(appLocalizations),
          selectedOf: (_) => null,
          removeOnSelect: true,
          onSelected: _handleAddedOption,
        ),
      ),
    );
  }

  void _handleAddedOption(ProxyField field) {
    if (!mounted) {
      return;
    }
    final proxy = ref.read(customProxyProvider);
    final initial = switch (field.kind) {
      ProxyFieldKind.toggle => true,
      ProxyFieldKind.choice => proxy.choicesOf(field).firstOrNull,
      _ => null,
    };
    _shown = {..._shown, field};
    if (!_hasValue(proxy, field)) {
      if (initial != null) {
        _updateOption(field, initial);
        return;
      }
      _untouched.add(field);
    }
    _syncShown(proxy);
  }

  void _handleRemoveOption(ProxyField field) {
    _shown = {..._shown}..remove(field);
    if (field.kind == ProxyFieldKind.map) {
      _syncShown(ref.read(customProxyProvider).withEntries(field, const {}));
    } else {
      _updateOption(field, null);
    }
  }

  Widget _buildOptions(CustomProxy proxy) {
    final appLocalizations = context.appLocalizations;
    final options = proxy.options;
    final remaining = [
      for (final field in options)
        if (!_shown.contains(field)) field,
    ];
    void handleAdd() => _handleAddOption(remaining);
    return generateAnimatedSection(
      title: appLocalizations.options,
      items: [
        for (final field in options)
          if (_shown.contains(field))
            KeyedSubtree(
              key: ValueKey(field),
              child: _buildField(
                proxy,
                field,
                leading: EntryButton.remove(
                  onPressed: () => _handleRemoveOption(field),
                ),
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

  Widget _buildEasyTierSection(CustomProxy proxy) {
    final appLocalizations = context.appLocalizations;
    final definition = proxy.definition;
    return generateSection(
      title: appLocalizations.network,
      items: [
        _buildTextItem(
          title: appLocalizations.networkName,
          key: 'network-name',
          value: definition['network-name']?.toString(),
          maxLength: TextInputLimits.name,
          hintText: _requiredHint(proxy, 'network-name'),
        ),
        _buildSecretItem(
          title: appLocalizations.networkSecret,
          key: 'network-secret',
          value: definition['network-secret']?.toString(),
        ),
        ProxyListFieldRow(
          proxy: proxy,
          title: appLocalizations.peers,
          path: const ['peers'],
          itemMaxLength: TextInputLimits.uri,
          emptyText: _requiredHint(proxy, 'peers'),
        ),
        _buildTextItem(
          title: appLocalizations.virtualIpv4,
          key: 'ipv4',
          value: definition['ipv4']?.toString(),
          maxLength: TextInputLimits.cidr,
          hintText: 'DHCP',
        ),
        _buildTextItem(
          title: appLocalizations.hostname,
          key: 'hostname',
          value: definition['hostname']?.toString(),
          maxLength: TextInputLimits.domain,
        ),
        ProxyListFieldRow(
          proxy: proxy,
          title: appLocalizations.exitNodes,
          path: const ['exit-nodes'],
          itemMaxLength: TextInputLimits.cidr,
        ),
      ],
    );
  }

  Future<void> _handleDelete() async {
    final appLocalizations = context.appLocalizations;
    final id = ref.read(customProxyProvider).id;
    final message = await customProxyDeleteMessage(ref, {
      id,
    }, appLocalizations.deleteTip(appLocalizations.proxies));
    if (!mounted) {
      return;
    }
    final res = await dialogs.showMessage(
      message: TextSpan(text: message),
      destructive: true,
      confirmText: appLocalizations.delete,
    );
    if (res == true && mounted) {
      ref.read(customProxiesProvider.notifier).delAll([id]);
      context.safeNestedPop();
    }
  }

  Future<void> _handleSave() async {
    if (_saving) return;
    _saving = true;
    ref
        .read(customProxyProvider.notifier)
        .update((state) => _withShown(state, _shown));
    try {
      String? coreError;
      final saved = await _handleSaveCustomProxy(
        context,
        ref,
        onCoreRejected: (message) => coreError = message,
      );
      if (!mounted) return;
      if (saved) {
        context.safeNestedPop();
        return;
      }
      setState(() {
        _submitted = true;
        _coreError = coreError ?? _coreError;
      });
    } finally {
      _saving = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final proxy = ref.watch(customProxyProvider);
    final showIncomplete = !_isNew || _submitted;
    final issues = [
      ...customProxyIssues(
        proxy,
        proxies: ref.watch(customProxiesProvider).value ?? const [],
        groupNames: ref.watch(customGroupNamesProvider).value ?? const {},
      ),
      if (_coreError != null) CustomIssue.coreRejected(_coreError!),
    ].where((issue) => showIncomplete || !issue.isIncomplete).toList();
    final nameInvalid = issues.any(
      (issue) =>
          issue is EmptyNameIssue ||
          issue is ReservedNameIssue ||
          issue is DuplicateNameIssue,
    );
    final easyTier = proxy.type == 'easytier';
    final fields = proxy.fields;
    return Scaffold(
      iconActions: [
        customQuickEditAction(context, onPressed: _handleQuickEdit),
      ],
      confirmationAction: customSaveAction(context, onPressed: _handleSave),
      body: CustomScrollView(
        slivers: [
          SliverSections(
            banner: CustomIssuesBanner(issues: issues),
            bottom: 20,
            slivers: [
              SliverToBoxAdapter(
                child: generateSection(
                  title: appLocalizations.basicInfo,
                  items: [
                    _buildTextItem(
                      title: appLocalizations.name,
                      key: 'name',
                      value: proxy.name,
                      maxLength: TextInputLimits.proxyName,
                      hintText: appLocalizations.name,
                      policyName: true,
                      invalid: nameInvalid,
                    ),
                    ProxyPickerFieldRow(
                      title: appLocalizations.proxyType,
                      value: proxy.type,
                      onPressed: _handleSelectType,
                    ),
                    if (!easyTier) ...[
                      _buildTextItem(
                        title: appLocalizations.server,
                        key: 'server',
                        value: proxy.server,
                        maxLength: TextInputLimits.domain,
                        hintText: _requiredHint(proxy, 'server'),
                      ),
                      _buildTextItem(
                        title: appLocalizations.port,
                        key: 'port',
                        value: proxy.port?.toString(),
                        maxLength: TextInputLimits.port,
                        hintText: _requiredHint(proxy, 'port'),
                        digitsOnly: true,
                      ),
                    ],
                    for (final field in fields)
                      if (!field.isCredential) _buildField(proxy, field),
                    ProxySwitchFieldRow(
                      title: 'UDP',
                      value: proxy.definition['udp'] == true,
                      onChanged: (value) => _update('udp', value),
                    ),
                  ],
                ),
              ),
              SliverList.list(
                children: [
                  if (easyTier) _buildEasyTierSection(proxy),
                  generateSection(
                    title: appLocalizations.authentication,
                    items: [
                      for (final field in fields)
                        if (field.isCredential) _buildField(proxy, field),
                    ],
                  ),
                  _buildOptions(proxy),
                  generateSection(
                    title: appLocalizations.action,
                    items: [
                      if (!_isNew)
                        FormRow(
                          title: appLocalizations.delete,
                          titleStyle: TextStyle(
                            color: context.colorScheme.error,
                          ),
                          onPressed: _handleDelete,
                        ),
                    ],
                  ),
                ],
              ),
            ],
          ),
        ],
      ),
      title: _isNew
          ? appLocalizations.addCustomProxy
          : appLocalizations.editProxy,
    );
  }
}
