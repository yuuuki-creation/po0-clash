import 'core_api.dart';
import 'dto.dart';

/// The listing as `proxy.watch` has described it so far; nothing else writes it.
class ProxyBook {
  var _order = const <String>[];
  final _groups = <String, GroupInfo>{};
  final _nodes = <String, NodeInfo>{};

  /// Empty while the Core runs no config, which always orders at least GLOBAL.
  List<String> get order => _order;

  GroupInfo? groupOf(String name) => _groups[name];

  NodeInfo? nodeOf(String name) => _nodes[name];

  void apply(ProxyUpdate update) {
    switch (update) {
      case ProxiesReset(:final groups):
        _groups.clear();
        _nodes.clear();
        _order = groups.order;
        _put(groups.groups, groups.nodes);
      case ProxiesChanged(:final delta):
        // A name that changes between group and node is both removed and listed.
        for (final name in delta.removed) {
          _groups.remove(name);
          _nodes.remove(name);
        }
        _order = delta.order ?? _order;
        _put(delta.groups, delta.nodes);
    }
  }

  void _put(List<GroupInfo> groups, List<NodeInfo> nodes) {
    for (final group in groups) {
      _groups[group.name] = group;
    }
    for (final node in nodes) {
      _nodes[node.name] = node;
    }
  }
}
