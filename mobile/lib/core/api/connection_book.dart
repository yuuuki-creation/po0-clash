import 'package:fl_clash/models/models.dart';
import 'package:flutter/foundation.dart';

import 'core_api.dart';
import 'dto.dart';
import 'mapping.dart';

typedef ConnectionChange = ({
  List<TrackerInfo> opened,
  Map<int, RequestTraffic> counters,
  List<int> closed,
  Map<int, ConnectionEnd> ended,
});

/// While no view shows per-connection traffic, the Core is not asked for counters.
class CounterDemand extends ChangeNotifier {
  int _holders = 0;

  bool get wanted => _holders > 0;

  void acquire() {
    if (_holders++ == 0) {
      notifyListeners();
    }
  }

  void release() {
    if (--_holders == 0) {
      notifyListeners();
    }
  }
}

class ConnectionBook {
  /// Each hash taken as the connection opened; only its counters move after.
  final _open = <int, ({TrackerInfo tracker, int detail})>{};

  final demand = CounterDemand();

  int get count => _open.length;

  void clear() => _open.clear();

  /// A snapshot replaces the set; only the connections new to the book are
  /// reported as opened, so a resync does not repeat the ones already seen,
  /// and the ones already seen report the totals they have reached since.
  ConnectionChange apply(ConnectionUpdate update) {
    switch (update) {
      case ConnectionsReset(:final snapshot):
        final previous = Map.of(_open);
        _open.clear();
        final opened = <TrackerInfo>[];
        final counters = <int, RequestTraffic>{};
        for (final info in snapshot.connections) {
          final known = previous[info.id];
          if (known != null) {
            if (known.tracker.upload == info.upload &&
                known.tracker.download == info.download) {
              _open[info.id] = known;
              continue;
            }
            _count(known, info.upload, info.download);
            counters[info.id] = (upload: info.upload, download: info.download);
            continue;
          }
          _opened(trackerOf(info), opened);
        }
        final closed = [
          for (final id in previous.keys)
            if (!_open.containsKey(id)) id,
        ];
        return (
          opened: opened,
          counters: counters,
          closed: closed,
          ended: const <int, ConnectionEnd>{},
        );
      case ConnectionsChanged(:final delta):
        return _change(delta);
    }
  }

  ConnectionChange _change(ConnectionDelta delta) {
    final opened = <TrackerInfo>[];
    for (final info in delta.opened) {
      _opened(trackerOf(info), opened);
    }
    final counters = <int, RequestTraffic>{};
    for (final counter in delta.counters) {
      counters[counter.id] = (
        upload: counter.upload,
        download: counter.download,
      );
      final known = _open[counter.id];
      if (known != null) {
        _count(known, counter.upload, counter.download);
      }
    }
    for (final id in delta.closed) {
      _open.remove(id);
    }
    return (
      opened: opened,
      counters: counters,
      closed: delta.closed,
      ended: {for (final end in delta.ended) end.id: connectionEndOf(end)},
    );
  }

  /// Totals the counting watch reports for connections this book has open.
  Map<int, RequestTraffic> countersOf(ConnectionUpdate update) {
    final counters = <int, RequestTraffic>{};
    void take(int id, int upload, int download) {
      final known = _open[id];
      if (known == null ||
          known.tracker.upload == upload &&
              known.tracker.download == download) {
        return;
      }
      _count(known, upload, download);
      counters[id] = (upload: upload, download: download);
    }

    switch (update) {
      case ConnectionsReset(:final snapshot):
        for (final info in snapshot.connections) {
          take(info.id, info.upload, info.download);
        }
      case ConnectionsChanged(:final delta):
        for (final counter in delta.counters) {
          take(counter.id, counter.upload, counter.download);
        }
    }
    return counters;
  }

  void _opened(TrackerInfo tracker, List<TrackerInfo> opened) {
    _open[tracker.id] = (tracker: tracker, detail: trackerDetailHash(tracker));
    opened.add(tracker);
  }

  void _count(
    ({TrackerInfo tracker, int detail}) known,
    int upload,
    int download,
  ) {
    _open[known.tracker.id] = (
      tracker: known.tracker.copyWith(upload: upload, download: download),
      detail: known.detail,
    );
  }

  ({List<TrackerInfo> trackers, Int64List details}) read() {
    final opens = _open.values.toList(growable: false);
    final details = Int64List(opens.length);
    for (final (index, open) in opens.indexed) {
      details[index] = open.detail;
    }
    return (
      trackers: [for (final open in opens) open.tracker],
      details: details,
    );
  }
}
