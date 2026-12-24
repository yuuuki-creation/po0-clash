import 'dart:async';
import 'dart:collection';
import 'dart:math';
import 'dart:typed_data';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter/foundation.dart' show compute;

import 'custom_proxy_names.dart';

/// The groups [group] reaches back to itself through, or null when it is not
/// on a loop; mihomo refuses the whole config for one.
List<String>? proxyGroupLoop(ProxyGroup group, Iterable<ProxyGroup> groups) =>
    _loopFrom(group.name, {
      for (final item in groups)
        if (item.id != group.id) item.name: item.proxies ?? const <String>[],
      group.name: group.proxies ?? const <String>[],
    });

List<String>? _loopFrom(String start, Map<String, List<String>> members) {
  final visited = <String>{};
  List<String>? walk(String name, List<String> path) {
    for (final next in members[name] ?? const <String>[]) {
      if (next == start) {
        return [...path, next];
      }
      if (!members.containsKey(next) || !visited.add(next)) {
        continue;
      }
      final loop = walk(next, [...path, next]);
      if (loop != null) {
        return loop;
      }
    }
    return null;
  }

  return walk(start, [start]);
}

/// Tarjan's components of [edges], numbered as they close, so an edge never
/// leads to a component numbered higher than its own.
List<int> _componentsOf(List<List<int>> edges) {
  final index = List.filled(edges.length, -1);
  final low = List.filled(edges.length, 0);
  final component = List.filled(edges.length, -1);
  final stack = <int>[];
  var visited = 0;
  var closed = 0;
  void connect(int node) {
    index[node] = low[node] = visited++;
    stack.add(node);
    for (final next in edges[node]) {
      if (index[next] == -1) {
        connect(next);
        low[node] = min(low[node], low[next]);
      } else if (component[next] == -1) {
        low[node] = min(low[node], index[next]);
      }
    }
    if (low[node] != index[node]) {
      return;
    }
    int item;
    do {
      item = stack.removeLast();
      component[item] = closed;
    } while (item != node);
    closed++;
  }

  for (var node = 0; node < edges.length; node++) {
    if (index[node] == -1) {
      connect(node);
    }
  }
  return component;
}

Set<String> _namesOnLoops(Map<String, List<String>> members) {
  final names = members.keys.toList();
  final ids = {for (final (index, name) in names.indexed) name: index};
  final edges = [
    for (final name in names) [for (final item in members[name]!) ?ids[item]],
  ];
  final component = _componentsOf(edges);
  final sizes = <int, int>{};
  for (final item in component) {
    sizes.update(item, (size) => size + 1, ifAbsent: () => 1);
  }
  return {
    for (final (index, name) in names.indexed)
      if (sizes[component[index]]! > 1 || edges[index].contains(index)) name,
  };
}

/// [target] and what under it leads back to [proxy], through a group's own
/// list or, where an app proxy dials through another, that proxy's entry in
/// [dialers]; empty when the dial does not loop. What filters and providers
/// pick is left to the core, which fails a dial that comes back to its dialer.
Set<String> dialerLoop(
  String target,
  Iterable<ProxyGroup> groups, {
  required String proxy,
  Map<String, String> dialers = const {},
}) => dialerLoopsOf(groups, proxy: proxy, dialers: dialers)(target);

bool _takesInEveryProxy(ProxyGroup group) =>
    group.includeAllProxies == true &&
    (group.filter ?? '').isEmpty &&
    (group.excludeFilter ?? '').isEmpty &&
    (group.excludeType ?? '').isEmpty;

/// [dialerLoop] for any target of [proxy], finding what reaches it once.
Set<String> Function(String target) dialerLoopsOf(
  Iterable<ProxyGroup> groups, {
  required String proxy,
  Map<String, String> dialers = const {},
}) => _DialerGraph(groups, dialers).loopsOf(proxy);

class _DialerGraph {
  final declared = <String>{};
  final chained = <String, String>{};
  final members = <String, List<String>>{};
  final groupNames = <String>{};
  final takingEveryProxy = <String>{};
  final parents = <String, List<String>>{};

  _DialerGraph(Iterable<ProxyGroup> groups, Map<String, String> dialers) {
    for (final group in groups) {
      declared.addAll(group.proxies ?? const <String>[]);
    }
    for (final MapEntry(key: name, value: dialer) in dialers.entries) {
      if (declared.contains(name)) {
        chained[name] = dialer;
        members[name] = [dialer];
      }
    }
    for (final group in groups) {
      final takesAll = _takesInEveryProxy(group);
      members[group.name] = [...?group.proxies, if (takesAll) ...chained.keys];
      groupNames.add(group.name);
      if (takesAll) {
        takingEveryProxy.add(group.name);
      } else {
        takingEveryProxy.remove(group.name);
      }
    }
    for (final MapEntry(key: name, value: items) in members.entries) {
      for (final item in items) {
        parents.putIfAbsent(item, () => []).add(name);
      }
    }
  }

  /// The proxy's own dialer is the dial being checked, never a way back.
  Set<String> Function(String target) loopsOf(String proxy) {
    if (!declared.contains(proxy)) {
      return (_) => const {};
    }
    final passesThrough = groupNames.contains(proxy);
    final takenIn = !chained.containsKey(proxy);
    final reaching = <String>{};
    final pending = [...?parents[proxy], if (takenIn) ...takingEveryProxy];
    while (pending.isNotEmpty) {
      final name = pending.removeLast();
      if ((passesThrough || name != proxy) && reaching.add(name)) {
        pending.addAll(parents[name] ?? const []);
      }
    }
    return (target) {
      if (target == proxy) {
        return {proxy};
      }
      final loop = <String>{};
      void walk(String name) {
        if (!reaching.contains(name) || !loop.add(name)) {
          return;
        }
        for (final next in members[name] ?? const <String>[]) {
          walk(next);
        }
        if (takenIn && takingEveryProxy.contains(name)) {
          walk(proxy);
        }
      }

      walk(target);
      return loop;
    };
  }
}

/// Every dial of [dialers] at once: those that loop, and the groups each
/// loop passes through, from reachability between the graph's components
/// rather than one walk per dial.
class _DialLoops {
  final looping = <String>{};
  final throughGroups = <String, List<CustomIssue>>{};

  _DialLoops(Iterable<ProxyGroup> groups, Map<String, String> dialers) {
    if (dialers.isEmpty) {
      return;
    }
    final graph = _DialerGraph(groups, dialers);
    final dials = [
      for (final MapEntry(key: proxy, value: target) in dialers.entries)
        if (graph.declared.contains(proxy)) (proxy: proxy, target: target),
    ];
    if (dials.isEmpty) {
      return;
    }
    final ids = <String, int>{};
    for (final MapEntry(key: name, value: items) in graph.members.entries) {
      for (final item in [name, ...items]) {
        ids.putIfAbsent(item, () => ids.length);
      }
    }
    final edges = List.generate(ids.length, (_) => <int>[]);
    for (final MapEntry(key: name, value: items) in graph.members.entries) {
      edges[ids[name]!].addAll([for (final item in items) ids[item]!]);
    }
    final component = _componentsOf(edges);
    final count = component.fold(0, (count, item) => max(count, item + 1));
    final nodes = List.generate(count, (_) => <int>[]);
    for (final (node, item) in component.indexed) {
      nodes[item].add(node);
    }
    final words = (dials.length + 31) >> 5;
    final reaches = List.generate(count, (_) => Uint32List(words));
    final reachedFrom = List.generate(count, (_) => Uint32List(words));
    bool has(Uint32List bits, int dial) =>
        bits[dial >> 5] & (1 << (dial & 31)) != 0;
    void add(Uint32List bits, int dial) => bits[dial >> 5] |= 1 << (dial & 31);
    void merge(Uint32List into, Uint32List from) {
      for (var word = 0; word < words; word++) {
        into[word] |= from[word];
      }
    }

    for (final (dial, (:proxy, :target)) in dials.indexed) {
      add(reaches[component[ids[proxy]!]], dial);
      final node = ids[target];
      if (target != proxy && node != null) {
        add(reachedFrom[component[node]], dial);
      }
    }
    for (var item = 0; item < count; item++) {
      for (final node in nodes[item]) {
        for (final next in edges[node]) {
          if (component[next] != item) {
            merge(reaches[item], reaches[component[next]]);
          }
        }
      }
    }
    for (var item = count - 1; item >= 0; item--) {
      for (final node in nodes[item]) {
        for (final next in edges[node]) {
          if (component[next] != item) {
            merge(reachedFrom[component[next]], reachedFrom[item]);
          }
        }
      }
    }
    for (final (dial, (:proxy, :target)) in dials.indexed) {
      final node = ids[target];
      if (target == proxy ||
          node != null && has(reaches[component[node]], dial)) {
        looping.add(proxy);
      }
    }
    for (final name in graph.groupNames) {
      final node = ids[name]!;
      final item = component[node];
      final onLoop = nodes[item].length > 1 || edges[node].contains(node);
      for (final (dial, (:proxy, :target)) in dials.indexed) {
        final through = target == proxy
            ? name == proxy
            : (name == proxy ? onLoop : has(reaches[item], dial)) &&
                  has(reachedFrom[item], dial);
        if (through) {
          throughGroups
              .putIfAbsent(name, () => [])
              .add(CustomIssue.dialerLoop(proxy, target));
        }
      }
    }
  }
}

final _profileDialLoops = Expando<_DialLoops>();

_DialLoops _dialLoopsIn(CustomProfileData data) =>
    _profileDialLoops[data] ??= _DialLoops(data.proxyGroups, data.dialers);

/// Drops a dialer that leads back to its proxy, since mihomo would follow
/// that loop on every dial.
List<Map<String, dynamic>> appProxiesPayload(
  Iterable<CustomProxy> proxies, {
  required Map<int, String> dialers,
  required List<ProxyGroup> groups,
}) {
  final named = {for (final group in groups) ...?group.proxies};
  final chain = {
    for (final proxy in proxies)
      if (named.contains(proxy.name)) proxy.name: ?dialers[proxy.id],
  };
  final looping = _DialLoops(groups, chain).looping;
  final payload = <Map<String, dynamic>>[];
  for (final proxy in proxies) {
    if (!named.contains(proxy.name)) {
      continue;
    }
    final dialer = chain[proxy.name];
    if (dialer != null && !looping.contains(proxy.name)) {
      payload.add({...proxy.definition, 'dialer-proxy': dialer});
      continue;
    }
    if (dialer != null) {
      commonPrint.log(
        'Dropped the dialer of ${proxy.name}: $dialer leads back to it',
        logLevel: LogLevel.warning,
      );
    }
    payload.add({...proxy.definition}..remove('dialer-proxy'));
  }
  return payload;
}

List<CustomIssue> proxyDialerIssues(
  CustomProxy proxy,
  String? target,
  CustomProfileData data,
) {
  if (target == null) {
    return const [];
  }
  if (!data.isRuleTarget(target)) {
    return [CustomIssue.missingDialer(target)];
  }
  final loops = data.dialers[proxy.name] == target
      ? _dialLoopsIn(data).looping.contains(proxy.name)
      : dialerLoop(
          target,
          data.proxyGroups,
          proxy: proxy.name,
          dialers: data.dialers,
        ).isNotEmpty;
  if (loops) {
    return [CustomIssue.dialerLoop(proxy.name, target)];
  }
  return const [];
}

/// What a stored group's check reads of the profile, once for all its groups.
class _StoredGroups {
  final groups = Set<ProxyGroup>.identity();
  final nameCounts = <String, int>{};
  final members = <String, List<String>>{};
  late final Set<String> looping;
  late final Map<String, List<CustomIssue>> dialerLoops;

  _StoredGroups(CustomProfileData data) {
    for (final group in data.proxyGroups) {
      groups.add(group);
      nameCounts.update(group.name, (count) => count + 1, ifAbsent: () => 1);
      members[group.name] = group.proxies ?? const <String>[];
    }
    looping = _namesOnLoops(members);
    dialerLoops = _dialLoopsIn(data).throughGroups;
  }
}

final _storedGroups = Expando<_StoredGroups>();

bool invalidEmptyFallback(String name, CustomProfileData data) =>
    name.isNotEmpty &&
    !reservedProxyNames.contains(name) &&
    !data.namedProxies.contains(name);

List<CustomIssue> proxyGroupIssues(ProxyGroup group, CustomProfileData data) {
  final name = group.name;
  final proxies = group.proxies ?? const <String>[];
  final use = group.use ?? const <String>[];
  final hasSource =
      proxies.isNotEmpty ||
      use.isNotEmpty ||
      group.includeAllProxies == true ||
      group.includeAllProviders == true &&
          data.proxyGroups.any(
            (item) =>
                item.id != group.id &&
                (item.use?.any(data.proxyProviders.contains) ?? false),
          );
  final missingProxies = [
    for (final item in proxies)
      if (!data.ruleTargets.contains(item) && !data.proxies.contains(item))
        item,
  ];
  final emptyFallback = group.emptyFallback ?? '';
  final missingProviders = use
      .where((item) => !data.proxyProviders.contains(item))
      .toList();
  final stored = _storedGroups[data] ??= _StoredGroups(data);
  final List<String>? loop;
  final bool takenName;
  final List<CustomIssue> dialerLoops;
  // Moving a stored group last changes what a name stands for only when
  // another group shares it.
  if (stored.groups.contains(group) && stored.nameCounts[name] == 1) {
    loop = stored.looping.contains(name)
        ? _loopFrom(name, stored.members)
        : null;
    takenName = data.proxies.contains(name);
    dialerLoops = stored.dialerLoops[name] ?? const [];
  } else {
    final groups = [
      for (final item in data.proxyGroups)
        if (item.id != group.id) item,
      group,
    ];
    loop = proxyGroupLoop(group, data.proxyGroups);
    takenName =
        data.proxies.contains(name) ||
        data.proxyGroups.any(
          (item) => item.id != group.id && item.name == name,
        );
    dialerLoops =
        _DialLoops(groups, data.dialers).throughGroups[name] ?? const [];
  }
  return [
    if (name.isEmpty)
      const CustomIssue.emptyName()
    else if (reservedProxyNames.contains(name))
      CustomIssue.reservedName(name)
    else if (takenName)
      CustomIssue.duplicateName(name),
    if (!hasSource) const CustomIssue.noProxySource(),
    if (missingProxies.isNotEmpty) CustomIssue.missingProxies(missingProxies),
    if (missingProviders.isNotEmpty)
      CustomIssue.missingProviders(missingProviders),
    if (loop != null) CustomIssue.groupLoop(loop),
    ...dialerLoops,
    if (invalidEmptyFallback(emptyFallback, data))
      CustomIssue.invalidEmptyFallback(emptyFallback),
  ];
}

/// A rule line joins its fields with commas, so the core reads a name holding
/// one as cut short.
bool isRuleLineTarget(CustomProfileData data, String? target) =>
    data.isRuleTarget(target) && !target!.contains(',');

List<CustomIssue> customRuleIssues(Rule rule, CustomProfileData data) {
  final payloadError = rule.payloadError;
  if (payloadError != null) {
    return [CustomIssue.invalidPayload(payloadError)];
  }
  final ruleSets = rule.ruleAction == RuleAction.RULE_SET
      ? [rule.ruleProvider ?? '']
      : rule.ruleSets;
  for (final ruleSet in ruleSets) {
    if (!data.ruleProviders.contains(ruleSet)) {
      return [CustomIssue.missingRuleSet(ruleSet)];
    }
  }
  final target = rule.realTarget;
  if (rule.ruleAction == RuleAction.SUB_RULE) {
    return [CustomIssue.missingSubRule(target ?? '')];
  }
  return isRuleLineTarget(data, target)
      ? const []
      : [CustomIssue.missingTarget(target ?? '')];
}

/// Below this many rules and group members a check costs less than handing
/// its input to an isolate.
const customInlineCheckWork = 2000;

final _groupWork = Expando<int>();

int customGroupWorkOf(CustomProfileData data) {
  return _groupWork[data] ??= data.proxyGroups.fold<int>(
    data.proxyGroups.length,
    (work, group) => work + (group.proxies?.length ?? 0),
  );
}

typedef CustomIssueInput = ({
  CustomProfileData data,
  List<Rule> rules,
  List<CustomProxy> dialed,
  List<String> dnsProxies,
  String? ntpProxy,
});

CustomProfileIssues collectCustomIssues(CustomIssueInput input) {
  final data = input.data;
  final missingDnsProxies = [
    for (final name in input.dnsProxies)
      if (!data.isRuleTarget(name)) name,
  ];
  Map<int, List<CustomIssue>> collect<T>(
    Iterable<T> items,
    int Function(T item) idOf,
    List<CustomIssue> Function(T item) issuesOf,
  ) {
    return {
      for (final item in items)
        if (issuesOf(item) case final issues when issues.isNotEmpty)
          idOf(item): issues,
    };
  }

  return CustomProfileIssues(
    proxyGroups: collect(
      data.proxyGroups,
      (item) => item.id,
      (item) => proxyGroupIssues(item, data),
    ),
    rules: collect(
      input.rules,
      (item) => item.id,
      (item) => customRuleIssues(item, data),
    ),
    dialers: collect(
      input.dialed,
      (item) => item.id,
      (item) => proxyDialerIssues(item, data.dialers[item.name], data),
    ),
    dns: [
      if (missingDnsProxies.isNotEmpty)
        CustomIssue.missingProxies(missingDnsProxies),
    ],
    ntp: [
      if (input.ntpProxy case final name? when !data.isRuleTarget(name))
        CustomIssue.missingDialer(name),
    ],
  );
}

typedef _GroupIssueInput = ({ProxyGroup group, CustomProfileData data});

List<CustomIssue> _groupIssuesOf(_GroupIssueInput input) =>
    proxyGroupIssues(input.group, input.data);

class ProxyGroupIssueCheck {
  final void Function(List<CustomIssue> issues) onIssues;
  late final _check = LatestCompute<_GroupIssueInput, List<CustomIssue>>(
    _groupIssuesOf,
    onIssues,
  );

  ProxyGroupIssueCheck(this.onIssues);

  void run(ProxyGroup group, CustomProfileData data) {
    if (customGroupWorkOf(data) < customInlineCheckWork) {
      _check.cancel();
      onIssues(proxyGroupIssues(group, data));
      return;
    }
    _check.run((group: group, data: data));
  }

  void cancel() => _check.cancel();

  static Future<List<CustomIssue>> once(
    ProxyGroup group,
    CustomProfileData data,
  ) async {
    if (customGroupWorkOf(data) < customInlineCheckWork) {
      return proxyGroupIssues(group, data);
    }
    return compute(_groupIssuesOf, (group: group, data: data));
  }
}
