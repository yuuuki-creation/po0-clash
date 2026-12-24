import 'dart:collection';
import 'dart:convert';
import 'dart:typed_data';

import 'package:collection/collection.dart';
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';

import 'custom_profile_issues.dart';
import 'custom_proxy_names.dart';

/// An empty [url] is a local provider, saved with [content].
typedef ImportedProvider = ({
  String label,
  String url,
  String ageSecretKey,
  String content,
});

typedef ProviderSource = ({String url, String ageSecretKey});

typedef CustomImportApp = ({
  CoreCapabilities capabilities,
  List<String> ruleBaseTargets,
  Set<String> profileLabels,
  Set<String> providerNames,
  Map<ProviderSource, String> profileSources,
  Set<String> ruleProviderLabels,
  Map<ProviderSource, String> ruleProviderSources,
  List<Map<String, dynamic>> proxies,
  Set<String> groupNames,
});

enum CustomImportIssue { unreadable, ruleType, entry, proxy, provider }

final class CustomImportException implements Exception {
  final CustomImportIssue issue;
  final String item;
  final String detail;

  const CustomImportException(this.issue, {this.item = '', this.detail = ''});

  @override
  String toString() => 'CustomImportException(${issue.name}, $item, $detail)';
}

/// What a config brings to a custom profile, its names moved off the app's:
/// a provider whose source the app has is used under the app's label, a proxy
/// the app holds unchanged under the app's name, one keeping an app proxy's
/// name, server and credentials as that proxy, and any other name the app
/// already uses takes a free one, with every reference to it following.
/// A name the config repeats keeps its references on its first holder.
///
/// Groups and rules carry id 0, since snowflake ids made on another isolate
/// can repeat the UI isolate's.
typedef CustomProfileImport = ({
  List<ImportedProvider> proxyProviders,
  List<ImportedProvider> ruleProviders,
  List<Map<String, dynamic>> proxies,
  List<ProxyGroup> proxyGroups,
  List<Rule> rules,
  ProfileOverrides overrides,
  int skipped,
});

bool _editableProxy(Map<String, dynamic> node, CoreCapabilities core) {
  final proxy = CustomProxy(id: 0, definition: node);
  final type = proxy.type;
  if (!customProxyTypes.contains(type) ||
      !core.supportsProxyType(type) ||
      type == 'zerotier' ||
      (type == 'rematch' && proxy.valueOf(.targetSubRule) != null)) {
    return false;
  }
  for (final field in [
    type == 'masque' ? ProxyField.masqueNetwork : ProxyField.network,
    if (type == 'mieru') ProxyField.transport,
    if (type == 'hysteria') ProxyField.protocol,
    if (type == 'ss') ProxyField.plugin,
  ]) {
    final value = proxy.valueOf(field);
    if (value != null &&
        !core.supportedChoices(field, proxy.choicesOf(field)).contains(value)) {
      return false;
    }
  }
  return true;
}

CustomProfileImport readCustomProfileImport(
  ({Uint8List bytes, CustomImportApp app}) input,
) {
  final Object? document;
  try {
    document = loadPlainYaml(utf8.decode(input.bytes));
  } on FormatException {
    throw const CustomImportException(CustomImportIssue.unreadable);
  }
  if (document is! Map<String, Object?> || document.isEmpty) {
    throw const CustomImportException(.unreadable);
  }
  final app = input.app;
  var skipped = 0;
  final missing = <String>{};
  List<Map<String, dynamic>> nodes(List items) {
    final kept = <Map<String, dynamic>>[];
    for (final item in items) {
      if (item is Map<String, dynamic> &&
          _editableProxy(item, app.capabilities)) {
        if (item.containsKey('dialer-proxy')) skipped++;
        kept.add(_withoutDialer(item));
      } else {
        if (item is Map<String, dynamic>) {
          final name = _nameOf(item);
          missing.addAll([name, name.trim()]);
        }
        skipped++;
      }
    }
    return kept;
  }

  final options = <String, ProxyProviderOptions>{};
  final declared = _mapOf(document.remove('proxy-providers'));
  final proxyProviders = _importProviders(
    declared,
    labels: app.profileLabels,
    sources: app.profileSources,
    nodes: nodes,
    options: options,
  );
  final ruleProviders = _importProviders(
    document.remove('rule-providers'),
    labels: app.ruleProviderLabels,
    sources: app.ruleProviderSources,
  );
  final groups = [
    for (final (i, group) in _listOf(document.remove('proxy-groups')).indexed)
      if (group is Map<String, Object?>) (i + 1, group),
  ];
  final unmapped = {...app.providerNames, ...proxyProviders.names.values}
    ..removeAll(proxyProviders.names.keys);
  for (final item in groups.expand((g) => _listOf(g.$2['use']))) {
    if (declared?.containsKey('$item') == true && unmapped.contains('$item')) {
      throw CustomImportException(.provider, item: '$item');
    }
  }
  final proxies = _importProxies(
    nodes(_listOf(document.remove('proxies'))),
    skipped: missing,
    groups: [for (final (_, group) in groups) group],
    existing: app.proxies,
    groupNames: app.groupNames,
  );
  final resolve = proxies.lookup;

  final imported = [
    for (final (i, (position, group)) in groups.indexed)
      _importGroup(
        group,
        position,
        proxies.importedGroupNames[i],
        resolve,
        proxyProviders.names,
      ),
  ];
  final data = CustomProfileData(
    proxyGroups: imported,
    proxies: {...app.proxies.map(_nameOf), ...proxies.added.map(_nameOf)},
    ruleTargets: {...app.ruleBaseTargets, ...proxies.importedGroupNames},
  );
  for (final (i, group) in imported.indexed) {
    final target = group.emptyFallback ?? '';
    if ((data.proxies.contains(target) || data.ruleTargets.contains(target)) &&
        invalidEmptyFallback(target, data)) {
      throw CustomImportException(
        .proxy,
        item: '#${groups[i].$1} ${group.name} → $target',
      );
    }
  }
  final rules = <Rule>[];
  for (final (i, item) in _listOf(document.remove('rules')).indexed) {
    final rule = _importRule(item.toString(), resolve, ruleProviders.names);
    if (rule.ruleAction == RuleAction.SUB_RULE) {
      skipped++;
      continue;
    }
    final target = rule.realTarget;
    if (data.proxies.contains(target) && !isRuleLineTarget(data, target)) {
      throw CustomImportException(.ruleType, item: '#${i + 1} $item');
    }
    rules.add(rule);
  }
  final used = {for (final group in imported) ...?group.use};
  options.removeWhere((name, _) => !used.contains(name));
  return (
    proxyProviders: proxyProviders.added,
    ruleProviders: ruleProviders.added,
    proxies: proxies.added,
    proxyGroups: imported,
    rules: rules,
    skipped: skipped + document.length,
    overrides: ProfileOverrides(proxyProviders: options),
  );
}

List<Object?> _listOf(Object? value) => value is List ? value : const [];

Map<String, Object?>? _mapOf(Object? value) =>
    value is Map ? Map<String, Object?>.from(value) : null;

String _nameOf(Map<String, Object?> item) => item['name']?.toString() ?? '';

({Map<String, String> names, List<ImportedProvider> added}) _importProviders(
  Object? section, {
  required Set<String> labels,
  required Map<ProviderSource, String> sources,
  List<Map<String, dynamic>> Function(List)? nodes,
  Map<String, ProxyProviderOptions>? options,
}) {
  final taken = {...labels};
  final bySource = {...sources};
  final byUrl = <String, String>{};
  for (final MapEntry(:key, :value) in sources.entries) {
    byUrl.putIfAbsent(key.url, () => value);
  }
  final names = <String, String>{};
  final added = <ImportedProvider>[];
  for (final (i, MapEntry(:key, :value))
      in (_mapOf(section) ?? const {}).entries.indexed) {
    final provider = _mapOf(value);
    if (provider == null || key.trim().isEmpty) {
      continue;
    }
    final type = provider['type'];
    if (type != null && !const {'http', 'file', 'inline'}.contains(type)) {
      continue;
    }
    var content = '';
    if (provider['payload'] case final List payload when type == 'inline') {
      final values = nodes?.call(payload) ?? payload;
      if (payload.isNotEmpty && values.isEmpty) continue;
      content = yaml.encode({nodes == null ? 'payload' : 'proxies': values});
    }
    final url = type == 'http' ? provider['url']?.toString().trim() ?? '' : '';
    final ProviderSource source = (
      url: url,
      ageSecretKey: nodes != null && url.isNotEmpty
          ? provider['age-secret-key']?.toString().trim() ?? ''
          : '',
    );
    var label = url.isEmpty
        ? null
        : source.ageSecretKey.isEmpty
        ? byUrl[url]
        : bySource[source];
    if (label == null) {
      label = uniqueLabelFor(key, fallback: key, taken: taken.contains);
      taken.add(label);
      if (url.isNotEmpty) {
        bySource[source] = label;
        byUrl[url] ??= label;
      }
      added.add((
        label: label,
        url: url,
        ageSecretKey: source.ageSecretKey,
        content: content,
      ));
    }
    names[key] = label;
    if (options != null) {
      final option = _decodeEntry(
        '#${i + 1} $key',
        () => _proxyProviderOptions(provider),
      );
      if (option != const ProxyProviderOptions()) options[label] = option;
    }
  }
  return (names: names, added: added);
}

Map<String, Object?> _stringified(
  Map<String, Object?> json,
  Iterable<String> keys,
) => {
  ...json,
  for (final key in keys)
    if (json[key] case final value? when value is! String)
      key: value.toString(),
};

T _decodeEntry<T>(String item, T Function() decode) {
  try {
    return decode();
  } catch (error) {
    throw CustomImportException(
      CustomImportIssue.entry,
      item: item,
      detail: compactError(error),
    );
  }
}

ProxyProviderOptions _proxyProviderOptions(Map<String, Object?> provider) {
  final healthCheck = provider['health-check'] as Map<String, Object?>?;
  final proxyOverride = provider['override'] as Map<String, Object?>?;
  return ProxyProviderOptions.fromJson({
    if (healthCheck?['enable'] == true)
      'health-check': _stringified(healthCheck!, const [
        'url',
        'expected-status',
      ]),
    'filter': provider['filter']?.toString(),
    'exclude-filter': provider['exclude-filter']?.toString(),
    if (proxyOverride != null)
      'override': _stringified(proxyOverride, const [
        'additional-prefix',
        'additional-suffix',
        'ip-version',
      ]),
  });
}

Map<String, dynamic> _withoutName(Map<String, dynamic> definition) =>
    {...definition}..remove('name');

/// Each profile picks a proxy's dialer, so the proxy keeps none of its own.
Map<String, dynamic> _withoutDialer(Map<String, dynamic> definition) =>
    {...definition}..remove('dialer-proxy');

Object? _weaklyTyped(Object? value) => switch (value) {
  final Map map => {
    for (final MapEntry(:key, :value) in map.entries)
      key.toString(): _weaklyTyped(value),
  },
  final List list => [for (final item in list) _weaklyTyped(item)],
  final num number => number.toString(),
  _ => value,
};

Object? _comparable(Map<String, dynamic> definition) =>
    _weaklyTyped(_withoutName(_withoutDialer(definition)));

List<Object?>? _identityOf(Map<String, dynamic> definition) {
  final proxy = CustomProxy(id: 0, definition: definition);
  final server = proxy.server;
  final account = [
    for (final key in proxy.accountKeys) proxy.valueOf(key)?.toString(),
  ];
  if (server == null ||
      server.isEmpty ||
      !account.any((value) => value != null && value.trim().isNotEmpty)) {
    return null;
  }
  return [proxy.name, proxy.type, server, proxy.port, ...account];
}

/// Proxies and groups share one namespace in mihomo, and in a custom profile
/// that namespace takes in the app's proxies, so a group is moved off an app
/// proxy's name as a proxy is, and a proxy off other profiles' [groupNames].
({
  String? Function(String) lookup,
  List<String> importedGroupNames,
  List<Map<String, dynamic>> added,
})
_importProxies(
  List<Map<String, dynamic>> proxies, {
  Set<String> skipped = const {},
  required List<Map<String, Object?>> groups,
  required List<Map<String, dynamic>> existing,
  required Set<String> groupNames,
}) {
  const equality = DeepCollectionEquality();
  final held = LinkedHashMap<Object?, String>(
    equals: equality.equals,
    hashCode: equality.hash,
  );
  final identities = HashSet<List<Object?>>(
    equals: equality.equals,
    hashCode: equality.hash,
  );
  for (final definition in existing) {
    final name = _nameOf(definition);
    if (name.isNotEmpty) {
      held.putIfAbsent(_comparable(definition), () => name);
      if (_identityOf(definition) case final identity?) {
        identities.add(identity);
      }
    }
  }
  final existingNames = {for (final item in existing) _nameOf(item)};
  final kept = {
    for (final proxy in proxies)
      if (linkProxyName(proxy) case final name
          when !existingNames.contains(name) && !groupNames.contains(name))
        name,
    for (final group in groups)
      if (_nameOf(group).trim() case final name
          when !existingNames.contains(name))
        name,
  };
  final taken = {
    ...reservedCustomProxyNames,
    ...skipped,
    ...existingNames,
    ...groupNames,
    ...kept,
  };
  final used = <String>{};
  String freeName(String name) =>
      kept.contains(name) && used.add(name) ? name : freeProxyName(name, taken);
  final names = <String, String>{};
  final added = <Map<String, dynamic>>[];
  final repeats = HashMap<List<Object?>, String>(
    equals: equality.equals,
    hashCode: equality.hash,
  );
  for (final proxy in proxies) {
    final name = linkProxyName(proxy);
    final definition = {..._withoutDialer(proxy), 'name': name};
    final comparable = _comparable(definition);
    final String imported;
    if (held[comparable] case final same?) {
      imported = same;
    } else if (identities.contains(_identityOf(definition))) {
      imported = name;
    } else if (repeats[[name, comparable]] case final first?) {
      imported = first;
    } else {
      imported =
          reservedCustomProxyNames.contains(name) || groupNames.contains(name)
          ? freeProxyName(name, taken)
          : freeName(name);
      repeats[[name, comparable]] = imported;
      added.add({...definition, 'name': imported});
    }
    names.putIfAbsent(_nameOf(proxy), () => imported);
  }
  final importedGroupNames = <String>[];
  for (final group in groups) {
    final imported = freeName(_nameOf(group).trim());
    names.putIfAbsent(_nameOf(group), () => imported);
    importedGroupNames.add(imported);
  }
  String? lookup(String key) =>
      names[key] ??
      (skipped.contains(key) && existingNames.contains(key)
          ? throw CustomImportException(.proxy, item: key)
          : null);

  return (lookup: lookup, importedGroupNames: importedGroupNames, added: added);
}

/// The app proxy [definition] would be imported as: one that already holds it
/// leaves nothing [added].
({String name, Map<String, dynamic>? added}) importProxy(
  Map<String, dynamic> definition, {
  required List<Map<String, dynamic>> existing,
  required Set<String> groupNames,
}) {
  final imported = _importProxies(
    [definition],
    groups: const [],
    existing: existing,
    groupNames: groupNames,
  );
  return (
    name: imported.lookup(_nameOf(definition))!,
    added: imported.added.firstOrNull,
  );
}

ProxyGroup _importGroup(
  Map<String, Object?> group,
  int position,
  String name,
  String? Function(String) resolve,
  Map<String, String> use,
) {
  final type = group['type'];
  final json = _stringified({
    ...group,
    'profileId': null,
    'order': null,
    'memberLayout': null,
    if (type != 'smart') 'policy-priority': null,
    if (type != 'smart' && type != 'url-test') 'tolerance': null,
    if (type != 'load-balance') 'strategy': null,
    if (type != 'load-balance' || group['strategy'] == 'round-robin')
      'hash-key': null,
    if (type != 'select') 'default-selected': null,
    'id': 0,
    'name': name,
    if (group.containsKey('proxies'))
      'proxies': {
        for (final item in _listOf(group['proxies']))
          resolve('$item') ?? '$item',
      }.toList(),
    if (group.containsKey('use'))
      'use': {
        for (final item in _listOf(group['use'])) use['$item'] ?? '$item',
      }.toList(),
    if (group.containsKey('use-position'))
      'use-position': usePositionOf(group['use-position'], use),
    for (final key in [
      'empty-fallback',
      if (group['type'] == 'select') 'default-selected',
    ])
      if (group[key]?.toString() case final value? when value.isNotEmpty)
        key: resolve(value) ?? value,
  }, proxyGroupTextKeys);
  return _decodeEntry('#$position ${_nameOf(group)}', () {
    final imported = ProxyGroup.fromJson(json);
    if (!GroupType.selectableValues.contains(imported.type)) {
      throw FormatException(imported.type.value);
    }
    return imported.copyWith(usePosition: imported.effectiveUsePosition);
  });
}

Rule _importRule(
  String value,
  String? Function(String) resolve,
  Map<String, String> ruleSets,
) {
  final type = value.split(',').first.trim().toUpperCase();
  if (!RuleAction.values.any((action) => action.value == type)) {
    throw CustomImportException(CustomImportIssue.ruleType, item: value);
  }
  if (type == RuleAction.SUB_RULE.value) return Rule.parse(value, id: 0);
  final rule = Rule.parse(value, id: 0, resolve: resolve);
  final renamed = rule.renamedRuleSets(ruleSets);
  final read = Rule.parse(renamed.rawValue, id: 0);
  if (read.realTarget != renamed.realTarget ||
      !const IterableEquality<String>().equals(
        rule.ruleSets.map((key) => ruleSets[key] ?? key),
        read.ruleSets,
      )) {
    throw CustomImportException(.ruleType, item: value);
  }
  return renamed;
}
