import 'dart:typed_data';

import 'package:collection/collection.dart' show mergeSort;
import 'package:fl_clash/models/models.dart';
import 'package:freezed_annotation/freezed_annotation.dart'
    show EqualUnmodifiableListView;

import 'compute.dart';
import 'constant.dart';
import 'search.dart';

const _indexBits = 24;
const _indexMask = (1 << _indexBits) - 1;

final _proxyIndexes = Expando<Map<String, int>>();

Map<String, int> _buildProxyIndexMap(List<Proxy> proxies) {
  final map = <String, int>{};
  for (var i = 0; i < proxies.length; i++) {
    map[proxies[i].name] ??= i;
  }
  return map;
}

Map<String, int> _proxyIndexMap(List<Proxy> proxies) {
  return _proxyIndexes[proxies] ??= _buildProxyIndexMap(proxies);
}

int proxyIndexOf(List<Proxy> proxies, String name) {
  return _proxyIndexMap(proxies)[name] ?? -1;
}

bool isGroupMember(Group group, String proxyName) =>
    proxyIndexOf(group.all, proxyName) >= 0;

// 35-bit rank (priority:2 | biased int32 delay:32 | non-group:1), shifted << 24 for index.
int _delaySortRank(int delay, {required bool isGroup}) {
  final int priority;
  if (delay > 0) {
    priority = 0;
  } else if (delay == 0) {
    priority = 1;
  } else if (delay == delayTimedOutValue) {
    priority = 2;
  } else {
    priority = 3;
  }
  final clamped = delay.clamp(-0x80000000, 0x7fffffff);
  return (priority << 33) | ((clamped + 0x80000000) << 1) | (isGroup ? 0 : 1);
}

Map<String, int> groupDelayRanks({
  required List<Group> groups,
  required String testUrl,
  required Map<String, String> selectedMap,
  required DelayMap delayMap,
}) {
  final ranks = <String, int>{};
  for (final group in groups) {
    final state = computeProxyDelayState(
      proxyName: group.name,
      testUrl: testUrl,
      groups: groups,
      selectedMap: selectedMap,
      delayMap: delayMap,
    );
    ranks[group.name] = _delaySortRank(state.delay, isGroup: state.group);
  }
  return ranks;
}

List<Proxy> fastSortProxiesByDelay({
  required List<Proxy> proxies,
  required DelayMap delayMap,
  required String testUrl,
  required Map<String, int> groupRanks,
}) {
  final n = proxies.length;
  if (n <= 1) {
    return proxies;
  }
  assert(n <= _indexMask + 1);
  final currentDelayMap = delayMap[testUrl];
  final keys = Int64List(n);
  var sorted = true;
  var prevRank = 0;
  for (var i = 0; i < n; i++) {
    final name = proxies[i].name;
    // Mirrors getRealSelectedProxyState: non-empty leaf names set group=true.
    final rank =
        groupRanks[name] ??
        _delaySortRank(currentDelayMap?[name] ?? 0, isGroup: name.isNotEmpty);
    keys[i] = (rank << _indexBits) | i;
    if (i > 0 && rank < prevRank) {
      sorted = false;
    }
    prevRank = rank;
  }
  if (sorted) {
    return proxies;
  }
  keys.sort();
  return EqualUnmodifiableListView<Proxy>(
    List<Proxy>.generate(
      n,
      (i) => proxies[keys[i] & _indexMask],
      growable: false,
    ),
  );
}

List<Proxy> fastSortProxiesByName(List<Proxy> proxies) {
  final n = proxies.length;
  if (n <= 1) {
    return proxies;
  }
  var sorted = true;
  for (var i = 1; i < n; i++) {
    if (proxies[i].name.compareTo(proxies[i - 1].name) < 0) {
      sorted = false;
      break;
    }
  }
  if (sorted) {
    return proxies;
  }
  final copy = List<Proxy>.of(proxies, growable: false);
  mergeSort<Proxy>(copy, compare: (a, b) => a.name.compareTo(b.name));
  return EqualUnmodifiableListView<Proxy>(copy);
}

/// Caches proxy search results weakly per source group list so extending or
/// backspacing a query narrows prior matches without retaining old profiles.
final class ProxySearchCache {
  static const _maxDepth = 16;

  final _bySource = Expando<List<({String normalized, List<Group> groups})>>();

  List<Group> filter(List<Group> sourceGroups, SearchQuery query) {
    if (query.isEmpty) {
      return sourceGroups;
    }
    final normalized = query.terms.join(' ');
    final stack = _bySource[sourceGroups] ??= [];
    List<Group> baseGroups = sourceGroups;
    while (stack.isNotEmpty) {
      final top = stack.last;
      if (top.normalized == normalized) {
        return top.groups;
      }
      if (normalized.startsWith(top.normalized)) {
        baseGroups = top.groups;
        break;
      }
      stack.removeLast();
    }
    final filtered = EqualUnmodifiableListView<Group>(
      _filterGroups(baseGroups, query),
    );
    if (stack.length >= _maxDepth) {
      stack.removeAt(0);
    }
    stack.add((normalized: normalized, groups: filtered));
    return filtered;
  }
}

List<Group> _filterGroups(List<Group> groups, SearchQuery query) {
  final terms = query.terms;
  final ascii = [for (final term in terms) _isAscii(term)];
  final result = <Group>[];
  for (final group in groups) {
    final proxies = group.all;
    final matched = <Proxy>[];
    for (var i = 0; i < proxies.length; i++) {
      final proxy = proxies[i];
      var ok = true;
      for (var t = 0; t < terms.length; t++) {
        final term = terms[t];
        final isAsciiTerm = ascii[t];
        if (!_containsTerm(proxy.name, term, isAsciiTerm) &&
            !_containsTerm(proxy.type, term, isAsciiTerm)) {
          ok = false;
          break;
        }
      }
      if (ok) {
        matched.add(proxy);
      }
    }
    if (matched.isNotEmpty) {
      result.add(
        group.copyWith(all: EqualUnmodifiableListView<Proxy>(matched)),
      );
    }
  }
  return result;
}

bool _isAscii(String value) {
  for (var i = 0; i < value.length; i++) {
    if (value.codeUnitAt(i) >= 0x80) {
      return false;
    }
  }
  return true;
}

bool _containsTerm(String text, String needle, bool asciiNeedle) {
  if (!asciiNeedle) {
    return text.toLowerCase().contains(needle);
  }
  final nLen = needle.length;
  final tLen = text.length;
  if (nLen == 0) {
    return true;
  }
  if (tLen < nLen) {
    return false;
  }
  final first = needle.codeUnitAt(0);
  final limit = tLen - nLen;
  var sawNonAscii = false;
  for (var i = 0; i <= limit; i++) {
    var c = text.codeUnitAt(i);
    if (c >= 0x80) {
      sawNonAscii = true;
      continue;
    }
    if (c >= 0x41 && c <= 0x5A) {
      c += 0x20;
    }
    if (c != first) {
      continue;
    }
    var j = 1;
    for (; j < nLen; j++) {
      var tc = text.codeUnitAt(i + j);
      if (tc >= 0x80) {
        sawNonAscii = true;
        break;
      }
      if (tc >= 0x41 && tc <= 0x5A) {
        tc += 0x20;
      }
      if (tc != needle.codeUnitAt(j)) {
        break;
      }
    }
    if (j == nLen) {
      return true;
    }
  }
  if (!sawNonAscii) {
    for (var i = limit + 1; i < tLen; i++) {
      if (text.codeUnitAt(i) >= 0x80) {
        sawNonAscii = true;
        break;
      }
    }
  }
  return sawNonAscii && text.toLowerCase().contains(needle);
}
