import 'dart:collection';
import 'dart:typed_data';

import 'package:collection/collection.dart';

import 'common.dart';
import 'tracker_speed_sampler.dart';

/// A connection is announced before the Core stores it, so one missing from a
/// snapshot this soon after it opened may still be opening.
const _openingGrace = Duration(seconds: 1);

const _noSpeed = -1;

/// Changes past this many are dropped oldest first, and a reader that missed
/// them reads the whole log again.
const _changesKept = 8192;

enum ConnectionChangeKind { opened, changed, closed, removed }

typedef ConnectionChange = ({ConnectionChangeKind kind, int id});

class _Entry {
  /// Traffic as of the last write here; the log's arrays hold the latest.
  TrackerInfo info;
  final int slot;

  final int seq;

  _Entry? prev;
  _Entry? next;
  _Entry? activePrev;
  _Entry? activeNext;

  _Entry(this.info, this.slot, this.seq);
}

class _Entries {
  final byId = <int, _Entry>{};
  final closedOrder = Queue<int>();
  _Entry? tail;
  _Entry? activeTail;

  /// Never before the latest start held.
  DateTime? latestStart;

  /// As each was last held, oldest first.
  final trimmed = <int, TrackerInfo>{};

  var upload = Int64List(0);
  var download = Int64List(0);
  var uploadSpeed = Int64List(0);
  var downloadSpeed = Int64List(0);
  var rankSpeed = Float64List(0);
  var open = Uint8List(0);
  var generations = Int32List(0);
  var listedIn = Int32List(0);
  var polls = 0;
  var samples = TrackerSamples.empty;
  final bySlot = <_Entry?>[];
  final freeSlots = <int>[];
  var slots = 0;
  var seq = 0;

  var failed = 0;

  final changes = Queue<(int, ConnectionChange)>();

  var changesFrom = 0;
  var changeCount = 0;
  ({int dnsQueryId, int changeCount, List<int> ids})? resolved;
}

/// The connections of this run in the order they opened: every open one, and
/// the last [closedCapacity] that closed. A connection keeps its place when it
/// closes, and the open ones never make way for the history.
class ConnectionLog {
  final int closedCapacity;
  final _Entries _entries;
  final int revision;
  List<TrackerInfo>? _list;

  ConnectionLog(this.closedCapacity)
    : assert(closedCapacity > 0, 'a log without a cap grows without bound'),
      _entries = _Entries(),
      revision = 0;

  ConnectionLog._(this.closedCapacity, this._entries, this.revision);

  List<TrackerInfo> get list =>
      _list ??= List.unmodifiable(_entries.byId.values.map(_infoOf));

  int get length => _entries.byId.length;

  /// Active connections newest-first without materializing [list].
  ({List<TrackerInfo> active, int tcpCount, int udpCount}) activeSnapshot() {
    final out = <TrackerInfo>[];
    var tcp = 0;
    for (
      var entry = _entries.activeTail;
      entry != null;
      entry = entry.activePrev
    ) {
      final info = _infoOf(entry);
      out.add(info);
      if (info.metadata.network.toLowerCase() == 'tcp') {
        tcp++;
      }
    }
    return (active: out, tcpCount: tcp, udpCount: out.length - tcp);
  }

  List<TrackerInfo> recentReversed(int limit) {
    if (limit <= 0 || _entries.tail == null) return const [];
    final out = <TrackerInfo>[];
    for (
      var entry = _entries.tail;
      entry != null && out.length < limit;
      entry = entry.prev
    ) {
      out.add(_infoOf(entry));
    }
    return out;
  }

  /// A poll's slots hold only within one lineage.
  Object get lineage => _entries;

  int get activeCount => _entries.byId.length - _entries.closedOrder.length;

  int get failedCount => _entries.failed;

  TrackerInfo? operator [](int id) {
    final entry = _entries.byId[id];
    return entry == null ? null : _infoOf(entry);
  }

  int? totalOf(int id) {
    final slot = _entries.byId[id]?.slot;
    return slot == null
        ? null
        : _entries.upload[slot] + _entries.download[slot];
  }

  double rankSpeedOf(int id) {
    final slot = _entries.byId[id]?.slot;
    return slot == null ? 0 : _entries.rankSpeed[slot];
  }

  /// [id] as held, or as last held if the log has since trimmed it.
  TrackerInfo? lastOf(int id) => this[id] ?? _entries.trimmed[id];

  /// When every connection the log no longer knows had closed by.
  DateTime? get forgottenBy => _entries.trimmed.values.firstOrNull?.closedAt;

  /// The connections DNS query [dnsQueryId] resolved for, newest first.
  List<int> resolvedBy(int dnsQueryId) {
    final entries = _entries;
    final last = entries.resolved;
    if (last != null &&
        last.dnsQueryId == dnsQueryId &&
        last.changeCount == entries.changeCount) {
      return last.ids;
    }
    final found = List<int>.unmodifiable(
      [
        for (final entry in entries.byId.values)
          if (entry.info.dnsQueries.contains(dnsQueryId)) entry.info.id,
      ].reversed,
    );
    final ids =
        last != null &&
            last.dnsQueryId == dnsQueryId &&
            const ListEquality<int>().equals(last.ids, found)
        ? last.ids
        : found;
    entries.resolved = (
      dnsQueryId: dnsQueryId,
      changeCount: entries.changeCount,
      ids: ids,
    );
    return ids;
  }

  /// Orders connections that opened at the same instant.
  int? seqOf(int id) => _entries.byId[id]?.seq;

  /// What changed after [revision] other than traffic, oldest first, or null
  /// when the changes no longer reach that far back.
  List<ConnectionChange>? changesSince(int revision) {
    if (revision < _entries.changesFrom || revision > this.revision) {
      return null;
    }
    return [
      for (final (at, change) in _entries.changes)
        if (at > revision && at <= this.revision) change,
    ];
  }

  TrackerInfo _infoOf(_Entry entry) {
    final entries = _entries;
    final slot = entry.slot;
    final info = entry.info;
    final upload = entries.upload[slot];
    final download = entries.download[slot];
    final uploadSpeed = entries.uploadSpeed[slot];
    final downloadSpeed = entries.downloadSpeed[slot];
    if (info.upload == upload &&
        info.download == download &&
        (info.uploadSpeed ?? _noSpeed) == uploadSpeed &&
        (info.downloadSpeed ?? _noSpeed) == downloadSpeed) {
      return info;
    }
    return entry.info = info.copyWith(
      upload: upload,
      download: download,
      uploadSpeed: uploadSpeed == _noSpeed ? null : uploadSpeed,
      downloadSpeed: downloadSpeed == _noSpeed ? null : downloadSpeed,
    );
  }

  ConnectionLog _next() =>
      ConnectionLog._(closedCapacity, _entries, revision + 1);

  void _record(ConnectionChangeKind kind, int id) {
    _entries.changeCount++;
    final changes = _entries.changes;
    changes.add((revision + 1, (kind: kind, id: id)));
    while (changes.length > _changesKept) {
      _entries.changesFrom = changes.removeFirst().$1;
    }
  }

  ConnectionLog open(Iterable<TrackerInfo> trackerInfos) {
    final byId = _entries.byId;
    final placed = byId.length;
    var changed = false;
    var late = false;
    for (final trackerInfo in trackerInfos) {
      if (byId[trackerInfo.id] case final entry?) {
        changed = _takeQueries(entry, trackerInfo.dnsQueries) || changed;
        continue;
      }
      late = _appendWasLate(trackerInfo) || late;
      changed = true;
    }
    if (!changed) {
      return this;
    }
    if (late) {
      _placeLate(placed);
    }
    _trim();
    return _next();
  }

  /// Only the opening event names a connection's DNS queries, and a snapshot
  /// can reach the log first.
  bool _takeQueries(_Entry entry, List<int> queries) {
    if (queries.isEmpty || entry.info.dnsQueries.isNotEmpty) {
      return false;
    }
    _replace(entry, _infoOf(entry).copyWith(dnsQueries: queries));
    _record(ConnectionChangeKind.changed, entry.info.id);
    return true;
  }

  ConnectionLog updateTraffic(Map<int, RequestTraffic> traffic) {
    final entries = _entries;
    var changed = false;
    traffic.forEach((id, traffic) {
      final slot = entries.byId[id]?.slot;
      if (slot == null ||
          entries.upload[slot] == traffic.upload &&
              entries.download[slot] == traffic.download) {
        return;
      }
      entries.upload[slot] = traffic.upload;
      entries.download[slot] = traffic.download;
      changed = true;
    });
    return changed ? _next() : this;
  }

  ConnectionLog close(
    Iterable<int> ids,
    DateTime at, {
    Map<int, ConnectionEnd> ends = const {},
  }) {
    var changed = false;
    for (final id in ids) {
      changed = _close(id, at, ends[id]) || changed;
    }
    if (!changed) {
      return this;
    }
    _trim();
    return _next();
  }

  ConnectionLog closeAll(DateTime at) => close([
    for (final entry in _entries.byId.values)
      if (entry.info.isActive) entry.info.id,
  ], at);

  /// The open connections read at [readAt], with the hashes of their details
  /// as they opened; only those new since the last poll, or whose details
  /// moved, are taken in full.
  ConnectionLog poll(
    List<TrackerInfo> open,
    Int64List details,
    DateTime readAt,
  ) {
    final entries = _entries;
    final byId = entries.byId;
    final placed = byId.length;
    final poll = pollTrackerInfos(
      open,
      entries.samples,
      readAt,
      generations: Int32List.sublistView(entries.generations, 0, entries.slots),
      details: details,
    );
    final samples = poll.samples;
    var changed = false;
    var late = false;
    for (final (index, trackerInfo) in poll.fresh.indexed) {
      var entry = byId[trackerInfo.id];
      if (entry == null) {
        if (entries.trimmed.containsKey(trackerInfo.id)) {
          continue;
        }
        late = _appendWasLate(trackerInfo) || late;
        changed = true;
        entry = byId[trackerInfo.id]!;
      } else if (entry.info.isActive) {
        changed = _takeSnapshot(entry, trackerInfo) || changed;
      }
      final at = poll.freshAt[index];
      samples.slots[at] = entry.slot;
      samples.generations[at] = entries.generations[entry.slot];
    }
    final stamp = ++entries.polls;
    var listedOpen = 0;
    for (var index = 0; index < samples.length; index++) {
      final slot = samples.slots[index];
      if (slot >= 0 &&
          entries.open[slot] == 1 &&
          entries.listedIn[slot] != stamp) {
        entries.listedIn[slot] = stamp;
        listedOpen++;
        changed = _takeSample(slot, samples, index) || changed;
      }
    }
    if (listedOpen < activeCount) {
      final settled = readAt.subtract(_openingGrace);
      final gone = [
        for (var slot = 0; slot < entries.slots; slot++)
          if (entries.open[slot] == 1 && entries.listedIn[slot] != stamp)
            if (entries.bySlot[slot]! case final entry
                when entry.info.start.isBefore(settled))
              entry,
      ]..sort(_inLogOrder);
      for (final entry in gone) {
        changed = _close(entry.info.id, readAt) || changed;
      }
    }
    entries.samples = samples;
    if (!changed) {
      return this;
    }
    if (late) {
      _placeLate(placed);
    }
    _trim();
    return _next();
  }

  static int _inLogOrder(_Entry a, _Entry b) {
    final byStart = a.info.start.compareTo(b.info.start);
    return byStart != 0 ? byStart : a.seq - b.seq;
  }

  bool _takeSample(int slot, TrackerSamples samples, int index) {
    final entries = _entries;
    final upload = samples.uploadAt(index);
    final download = samples.downloadAt(index);
    final uploadSpeed = samples.uploadSpeedAt(index);
    final downloadSpeed = samples.downloadSpeedAt(index);
    final rankSpeed = samples.rankSpeeds[index];
    if (entries.upload[slot] == upload &&
        entries.download[slot] == download &&
        entries.uploadSpeed[slot] == uploadSpeed &&
        entries.downloadSpeed[slot] == downloadSpeed &&
        entries.rankSpeed[slot] == rankSpeed) {
      return false;
    }
    entries.upload[slot] = upload;
    entries.download[slot] = download;
    entries.uploadSpeed[slot] = uploadSpeed;
    entries.downloadSpeed[slot] = downloadSpeed;
    entries.rankSpeed[slot] = rankSpeed;
    return true;
  }

  bool _takeSnapshot(_Entry entry, TrackerInfo snapshot) {
    final entries = _entries;
    final slot = entry.slot;
    var moved = false;
    if (entries.upload[slot] != snapshot.upload ||
        entries.download[slot] != snapshot.download) {
      entries.upload[slot] = snapshot.upload;
      entries.download[slot] = snapshot.download;
      moved = true;
    }
    final uploadSpeed = snapshot.uploadSpeed ?? _noSpeed;
    final downloadSpeed = snapshot.downloadSpeed ?? _noSpeed;
    if (entries.uploadSpeed[slot] != uploadSpeed ||
        entries.downloadSpeed[slot] != downloadSpeed) {
      entries.uploadSpeed[slot] = uploadSpeed;
      entries.downloadSpeed[slot] = downloadSpeed;
      moved = true;
    }
    final known = _infoOf(entry);
    final next = _keepingKnown(snapshot, known);
    if (next == known) {
      return moved;
    }
    _replace(entry, next);
    _record(ConnectionChangeKind.changed, next.id);
    return true;
  }

  /// A poll without DNS queries, as a dev Core's always is, keeps those its
  /// opening event named.
  static TrackerInfo _keepingKnown(TrackerInfo next, TrackerInfo known) =>
      next.dnsQueries.isEmpty && known.dnsQueries.isNotEmpty
      ? next.copyWith(dnsQueries: known.dnsQueries)
      : next;

  bool _close(int id, DateTime at, [ConnectionEnd? end]) {
    final entry = _entries.byId[id];
    if (entry == null || !entry.info.isActive) {
      return false;
    }
    final info = _infoOf(entry);
    _replace(
      entry,
      info.copyWith(
        closedAt: at,
        end: end ?? info.end,
        uploadSpeed: null,
        downloadSpeed: null,
      ),
    );
    _entries.closedOrder.add(id);
    _entries.open[entry.slot] = 0;
    _unlinkActive(entry);
    _record(ConnectionChangeKind.closed, id);
    return true;
  }

  void _linkAll(_Entry entry) {
    final prev = _entries.tail;
    entry.prev = prev;
    entry.next = null;
    prev?.next = entry;
    _entries.tail = entry;
  }

  void _unlinkAll(_Entry entry) {
    final prev = entry.prev;
    final next = entry.next;
    prev?.next = next;
    if (next == null) {
      _entries.tail = prev;
    } else {
      next.prev = prev;
    }
    entry.prev = null;
    entry.next = null;
  }

  void _linkActive(_Entry entry) {
    final prev = _entries.activeTail;
    entry.activePrev = prev;
    entry.activeNext = null;
    prev?.activeNext = entry;
    _entries.activeTail = entry;
  }

  void _unlinkActive(_Entry entry) {
    final prev = entry.activePrev;
    final next = entry.activeNext;
    prev?.activeNext = next;
    if (next == null) {
      _entries.activeTail = prev;
    } else {
      next.activePrev = prev;
    }
    entry.activePrev = null;
    entry.activeNext = null;
  }

  void _replace(_Entry entry, TrackerInfo info) {
    final entries = _entries;
    if ((entry.info.failure != null) != (info.failure != null)) {
      entries.failed += info.failure != null ? 1 : -1;
    }
    entry.info = info;
    _writeTraffic(entry.slot, info);
  }

  void _writeTraffic(int slot, TrackerInfo info) {
    final entries = _entries;
    entries.upload[slot] = info.upload;
    entries.download[slot] = info.download;
    entries.uploadSpeed[slot] = info.uploadSpeed ?? _noSpeed;
    entries.downloadSpeed[slot] = info.downloadSpeed ?? _noSpeed;
  }

  void _trim() {
    final entries = _entries;
    final closedOrder = entries.closedOrder;
    if (closedOrder.length <= closedCapacity) {
      return;
    }
    final trimmed = entries.trimmed;
    while (closedOrder.length > closedCapacity) {
      final id = closedOrder.removeFirst();
      final entry = entries.byId.remove(id)!;
      _unlinkAll(entry);
      trimmed[id] = _infoOf(entry);
      if (trimmed.length > closedCapacity) {
        trimmed.remove(trimmed.keys.first);
      }
      if (entry.info.failure != null) {
        entries.failed--;
      }
      entries.freeSlots.add(entry.slot);
      entries.generations[entry.slot]++;
      entries.bySlot[entry.slot] = null;
      entries.open[entry.slot] = 0;
      _record(ConnectionChangeKind.removed, id);
    }
    _forgetLatestIfEmpty();
  }

  void _forgetLatestIfEmpty() {
    if (_entries.byId.isEmpty) {
      _entries.latestStart = null;
    }
  }

  int _takeSlot() {
    final entries = _entries;
    if (entries.freeSlots.isNotEmpty) {
      return entries.freeSlots.removeLast();
    }
    final slot = entries.slots++;
    if (slot == entries.upload.length) {
      final capacity = slot == 0 ? 64 : slot * 2;
      Int64List grown(Int64List from) => Int64List(capacity)..setAll(0, from);
      entries.upload = grown(entries.upload);
      entries.download = grown(entries.download);
      entries.uploadSpeed = grown(entries.uploadSpeed);
      entries.downloadSpeed = grown(entries.downloadSpeed);
      entries.rankSpeed = Float64List(capacity)..setAll(0, entries.rankSpeed);
      entries.open = Uint8List(capacity)..setAll(0, entries.open);
      entries.generations = Int32List(capacity)..setAll(0, entries.generations);
      entries.listedIn = Int32List(capacity)..setAll(0, entries.listedIn);
    }
    entries.bySlot.add(null);
    return slot;
  }

  bool _appendWasLate(TrackerInfo trackerInfo) {
    final entries = _entries;
    final entry = _Entry(trackerInfo, _takeSlot(), entries.seq++);
    entries.byId[trackerInfo.id] = entry;
    entries.bySlot[entry.slot] = entry;
    entries.open[entry.slot] = trackerInfo.isActive ? 1 : 0;
    _linkAll(entry);
    if (trackerInfo.isActive) {
      _linkActive(entry);
    }
    entries.rankSpeed[entry.slot] = 0;
    _writeTraffic(entry.slot, trackerInfo);
    if (trackerInfo.failure != null) {
      entries.failed++;
    }
    if (!trackerInfo.isActive) {
      entries.closedOrder.add(trackerInfo.id);
    }
    _record(ConnectionChangeKind.opened, trackerInfo.id);
    final latest = entries.latestStart;
    if (latest != null && trackerInfo.start.isBefore(latest)) {
      return true;
    }
    entries.latestStart = trackerInfo.start;
    return false;
  }

  void _placeLate(int placed) {
    final entries = _entries;
    final byId = entries.byId;
    final all = byId.values.toList(growable: false);
    int byStart(_Entry a, _Entry b) => a.info.start.compareTo(b.info.start);
    final appended = all.sublist(placed);
    mergeSort(appended, compare: byStart);
    final earliest = appended.first.info.start;
    var from = placed;
    while (from > 0 && all[from - 1].info.start.isAfter(earliest)) {
      from--;
    }
    final moved = [...all.sublist(from, placed), ...appended];
    mergeSort(moved, compare: byStart);
    _Entry? firstMovedActive;
    for (var i = from; i < all.length; i++) {
      final entry = all[i];
      if (firstMovedActive == null && entries.open[entry.slot] == 1) {
        firstMovedActive = entry;
      }
      byId.remove(entry.info.id);
    }
    final keptTail = from > 0 ? all[from - 1] : null;
    keptTail?.next = null;
    entries.tail = keptTail;
    if (firstMovedActive != null) {
      final keptActiveTail = firstMovedActive.activePrev;
      keptActiveTail?.activeNext = null;
      entries.activeTail = keptActiveTail;
    }
    for (final entry in moved) {
      byId[entry.info.id] = entry;
      _linkAll(entry);
      if (entries.open[entry.slot] == 1) {
        _linkActive(entry);
      }
    }
  }

  @override
  bool operator ==(Object other) =>
      other is ConnectionLog &&
      identical(other._entries, _entries) &&
      other.revision == revision;

  @override
  int get hashCode => Object.hash(identityHashCode(_entries), revision);
}
