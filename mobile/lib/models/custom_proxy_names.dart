import 'dart:collection';

import 'package:fl_clash/models/models.dart';

/// Names the core registers before any proxy is parsed, so neither a proxy nor
/// a group can take one.
const reservedProxyNames = {
  'DIRECT',
  'REJECT',
  'REJECT-DROP',
  'COMPATIBLE',
  'PASS',
  'PASS-RULE',
};

/// A group may take GLOBAL to stand in for the core's own selector, while a
/// proxy of that name is shadowed by the selector.
const reservedCustomProxyNames = {...reservedProxyNames, 'GLOBAL'};

/// [groupNames] are every custom profile's: a proxy and a group of one name
/// would stand for each other in the profiles naming the proxy.
List<CustomIssue> customProxyIssues(
  CustomProxy proxy, {
  required Iterable<CustomProxy> proxies,
  required Set<String> groupNames,
  String? coreError,
}) {
  final name = proxy.name;
  return [
    if (name.isEmpty)
      const CustomIssue.emptyName()
    else if (reservedCustomProxyNames.contains(name))
      CustomIssue.reservedName(name)
    else if (groupNames.contains(name) ||
        proxies.any((item) => item.id != proxy.id && item.name == name))
      CustomIssue.duplicateName(name),
    if (coreError != null) CustomIssue.coreRejected(coreError),
  ];
}

List<CustomProxy> importedCustomProxies(
  List<Map<String, dynamic>> definitions, {
  required Iterable<CustomProxy> existing,
  required Set<String> groupNames,
}) {
  final taken = {
    ...reservedCustomProxyNames,
    ...groupNames,
    ...existing.map((proxy) => proxy.name),
  };
  return [
    for (final definition in definitions)
      CustomProxy.fromDefinition({
        ...definition,
        'name': freeProxyName(linkProxyName(definition), taken),
      }),
  ];
}

typedef ShareLinkLine = ({int line, String link, CustomProxy? kept});

/// [next], read from an edited link, plus what [previous] holds that its own
/// link, read back as [linked], cannot carry, which the user could not remove.
Map<String, dynamic> withUnlinkedFields(
  Map<String, dynamic> next, {
  required Map<String, dynamic> previous,
  required Map<String, dynamic>? linked,
}) {
  if (linked == null || next['type'] != previous['type']) {
    return next;
  }
  return _withUnlinked(next, previous, linked);
}

Map<String, dynamic> _withUnlinked(
  Map<String, dynamic> next,
  Map<dynamic, dynamic> previous,
  Map<dynamic, dynamic> linked,
) {
  final result = {...next};
  for (final MapEntry(:key, :value) in previous.entries) {
    final carried = linked[key];
    final edited = result[key];
    if (!linked.containsKey(key)) {
      result.putIfAbsent(key.toString(), () => value);
    } else if (value is Map && carried is Map && edited is Map) {
      result[key.toString()] = _withUnlinked(
        Map<String, dynamic>.from(edited),
        value,
        carried,
      );
    }
  }
  return result;
}

/// A line that repeats a proxy's own link keeps that proxy as it is, since a
/// link carries fewer fields than the mapping.
class ShareLinkEdit {
  final List<CustomProxy> previous;
  final List<String> links;
  final List<ShareLinkLine> lines;

  const ShareLinkEdit._(this.previous, this.links, this.lines);

  factory ShareLinkEdit.read(
    String text, {
    required List<CustomProxy> previous,
    required List<String> links,
  }) {
    final unused = <String, List<CustomProxy>>{};
    for (final (index, proxy) in previous.indexed) {
      if (links[index].isNotEmpty) {
        unused.putIfAbsent(links[index], () => []).add(proxy);
      }
    }
    final lines = <ShareLinkLine>[];
    for (final (index, line) in text.split('\n').indexed) {
      final link = line.trim();
      if (link.isEmpty) {
        continue;
      }
      final matches = unused[link];
      lines.add((
        line: index + 1,
        link: link,
        kept: matches == null || matches.isEmpty ? null : matches.removeAt(0),
      ));
    }
    return ShareLinkEdit._(previous, links, lines);
  }

  static String textOf(List<String> links) =>
      links.where((link) => link.isNotEmpty).join('\n');

  List<ShareLinkLine> get pending =>
      lines.where((line) => line.kept == null).toList();

  Map<int, String> get droppedLinks {
    final keptIds = {for (final line in lines) ?line.kept?.id};
    return {
      for (final (index, proxy) in previous.indexed)
        if (links[index].isNotEmpty && !keptIds.contains(proxy.id))
          proxy.id: links[index],
    };
  }

  /// A proxy named after one the edit dropped takes over its id, so each
  /// profile's dialer for it stays, and the options it listed without a
  /// value, which no link carries.
  List<CustomProxy> apply(
    Map<int, List<Map<String, dynamic>>> decoded, {
    required Set<String> groupNames,
    Map<int, Map<String, dynamic>> linked = const {},
  }) {
    final keptIds = {for (final line in lines) ?line.kept?.id};
    final dropped = <String, CustomProxy>{
      for (final (index, proxy) in previous.indexed)
        if (links[index].isNotEmpty && !keptIds.contains(proxy.id))
          proxy.name: proxy,
    };
    final taken = {
      ...reservedCustomProxyNames,
      ...groupNames,
      for (final (index, proxy) in previous.indexed)
        if (links[index].isEmpty) proxy.name,
      for (final line in lines) ?line.kept?.name,
    };
    final edited = <CustomProxy>[];
    for (final line in lines) {
      final kept = line.kept;
      if (kept != null) {
        edited.add(kept);
        continue;
      }
      for (final definition in decoded[line.line] ?? const []) {
        final base = linkProxyName(definition);
        final replaced = taken.contains(base) ? null : dropped.remove(base);
        final name = freeProxyName(base, taken);
        final named = <String, dynamic>{...definition, 'name': name};
        final proxy = CustomProxy.fromDefinition(
          replaced == null
              ? named
              : withUnlinkedFields(
                  named,
                  previous: replaced.definition,
                  linked: linked[replaced.id],
                ),
          id: replaced?.id,
        );
        edited.add(
          replaced == null
              ? proxy
              : proxy.copyWith(
                  emptyOptions: {
                    for (final field in replaced.emptyOptions)
                      if (replaced.valueOf(field) == null) field,
                  },
                ),
        );
      }
    }
    final following = <int?, List<CustomProxy>>{};
    int? anchor;
    for (final (index, proxy) in previous.indexed) {
      if (links[index].isEmpty) {
        following.putIfAbsent(anchor, () => []).add(proxy);
      } else if (keptIds.contains(proxy.id)) {
        anchor = proxy.id;
      }
    }
    return [
      ...?following[null],
      for (final proxy in edited) ...[proxy, ...?following[proxy.id]],
    ];
  }
}

// mihomo names the links without a fragment "", -01, -02 and so on.
final _unnamedLinkPattern = RegExp(r'^(-\d+)?$');

String linkProxyName(Map<String, dynamic> definition) {
  final name = definition['name']?.toString().trim() ?? '';
  if (!_unnamedLinkPattern.hasMatch(name)) {
    return name;
  }
  return definition['server']?.toString() ?? definition['type'].toString();
}

String _numberedName(String base, int index) =>
    '$base-${index.toString().padLeft(2, '0')}';

String freeProxyName(String base, Set<String> taken) {
  var name = base;
  for (var index = 1; !taken.add(name); index++) {
    name = _numberedName(base, index);
  }
  return name;
}

final _numberSuffix = RegExp(r'-\d{2,}$');

String copiedProxyName(String name, Set<String> taken) {
  final base = name.replaceFirst(_numberSuffix, '');
  var index = 1;
  while (!taken.add(_numberedName(base, index))) {
    index++;
  }
  return _numberedName(base, index);
}
