import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/database.dart';

class RecordingCustomProxies extends CustomProxies {
  RecordingCustomProxies([this.initial = const []]);

  final List<CustomProxy> initial;
  final saved = <CustomProxy>[];
  final deleted = <Set<int>>[];

  @override
  Stream<List<CustomProxy>> build() => Stream.value(initial);

  @override
  void put(CustomProxy proxy) {
    saved.add(proxy);
    final index = value.indexWhere((item) => item.id == proxy.id);
    if (index == -1) {
      value = [...value, proxy];
    } else {
      value = [...value]..[index] = proxy;
    }
  }

  @override
  void delAll(Iterable<int> ids) {
    final set = ids.toSet();
    deleted.add(set);
    value = [
      for (final proxy in value)
        if (!set.contains(proxy.id)) proxy,
    ];
  }
}

class RecordingClashProvidersAction extends ClashProvidersAction {
  final applied = <Set<String>>[];

  @override
  Future<void> applyIfProxiesNamed(Set<String> names) async {
    applied.add(names);
  }
}
