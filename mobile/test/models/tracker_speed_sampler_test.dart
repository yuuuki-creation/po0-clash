import 'dart:typed_data';

import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

TrackerInfo _tracker(
  int id, {
  int upload = 0,
  int download = 0,
  String host = 'example.com',
}) {
  return TrackerInfo(
    id: id,
    upload: upload,
    download: download,
    start: DateTime.utc(2026),
    metadata: Metadata(host: host),
    chains: const [],
    rule: 'MATCH',
    rulePayload: '',
  );
}

/// Polls with every slot a test places still of its first generation, unless
/// [generations] says otherwise.
ConnectionPoll _poll(
  List<TrackerInfo> trackers,
  TrackerSamples previous,
  DateTime now, {
  Int32List? generations,
  Int64List? details,
}) => pollTrackerInfos(
  trackers,
  previous,
  now,
  generations: generations ?? Int32List(16),
  details:
      details ??
      Int64List.fromList([
        for (final tracker in trackers) trackerDetailHash(tracker),
      ]),
);

void main() {
  final t0 = DateTime.utc(2026, 1, 1, 12);
  DateTime at(double seconds) =>
      t0.add(Duration(milliseconds: (seconds * 1000).round()));
  List<int> ids(ConnectionPoll poll) =>
      poll.fresh.map((trackerInfo) => trackerInfo.id).toList();

  ConnectionPoll placed(ConnectionPoll poll) {
    for (final (index, at) in poll.freshAt.indexed) {
      poll.samples.slots[at] = index;
    }
    return poll;
  }

  test('reports no speed on the first sample', () {
    final poll = _poll([_tracker(1, download: 10)], TrackerSamples.empty, t0);
    expect(poll.fresh.single.downloadSpeed, 0);
    expect(poll.samples.downloadAt(0), 10);
  });

  test('derives speed from the delta over the elapsed time', () {
    final first = placed(_poll([_tracker(1)], TrackerSamples.empty, t0));
    final second = _poll(
      [_tracker(1, upload: 1000, download: 4000)],
      first.samples,
      at(2),
    );
    expect(second.fresh, isEmpty);
    expect(second.samples.uploadSpeedAt(0), 500);
    expect(second.samples.downloadSpeedAt(0), 2000);
  });

  test(
    'a sample taken too soon keeps the last speed and takes the traffic',
    () {
      final first = placed(_poll([_tracker(1)], TrackerSamples.empty, t0));
      final second = _poll([_tracker(1, download: 1000)], first.samples, at(1));
      final third = _poll(
        [_tracker(1, download: 1010)],
        second.samples,
        at(1.01),
      );
      expect(third.samples.downloadSpeedAt(0), 1000);
      expect(third.samples.downloadAt(0), 1010);

      final fourth = _poll([_tracker(1, download: 3000)], third.samples, at(2));
      expect(fourth.samples.downloadSpeedAt(0), 2000);
    },
  );

  test('a rank speed moves halfway to each speed taken, keeps through a '
      'sample taken too soon, and falls to none below one byte a second', () {
    var poll = placed(_poll([_tracker(1)], TrackerSamples.empty, t0));
    final ranks = <double>[poll.samples.rankSpeeds[0]];
    for (final (seconds, download) in [
      (1.0, 4000),
      (2.0, 6000),
      (2.1, 9000),
      (3.0, 9000),
      (4.0, 9000),
    ]) {
      poll = _poll(
        [_tracker(1, download: download)],
        poll.samples,
        at(seconds),
      );
      ranks.add(poll.samples.rankSpeeds[0]);
    }
    expect(ranks, [0, 2000, 2000, 2000, 2500, 1250]);

    for (var second = 5; second < 17; second++) {
      poll = _poll(
        [_tracker(1, download: 9000)],
        poll.samples,
        at(second.toDouble()),
      );
    }
    expect(poll.samples.rankSpeeds[0], 0);
  });

  test('a rank speed takes the speed as measured, not as shown rounded', () {
    final first = placed(_poll([_tracker(1)], TrackerSamples.empty, t0));
    final second = _poll([_tracker(1, upload: 1)], first.samples, at(0.6));

    expect(second.samples.uploadSpeedAt(0), 2);
    expect(second.samples.rankSpeeds[0], 0);
  });

  test('sends in full only what is new, changed, or not yet placed', () {
    final first = _poll([_tracker(1), _tracker(2)], TrackerSamples.empty, t0);
    expect(ids(first), [1, 2]);
    first.samples.slots[0] = 0;

    final second = _poll(
      [
        _tracker(3),
        _tracker(1, download: 100),
        _tracker(2, host: 'moved.test'),
      ],
      first.samples,
      at(1),
    );

    expect(ids(second), [3, 2]);
    expect(second.freshAt, [0, 2]);
    expect(second.samples.slots, [-1, 0, -1]);
  });

  test('takes the details the caller hashed in place of hashing each', () {
    final first = placed(
      _poll(
        [_tracker(1), _tracker(2)],
        TrackerSamples.empty,
        t0,
        details: Int64List.fromList([10, 20]),
      ),
    );

    final second = _poll(
      [_tracker(1, host: 'moved.test'), _tracker(2)],
      first.samples,
      at(1),
      details: Int64List.fromList([10, 21]),
    );

    expect(ids(second), [2]);
  });

  test('a slot taken again since the last poll counts as not placed', () {
    final first = placed(_poll([_tracker(1)], TrackerSamples.empty, t0));

    final second = _poll(
      [_tracker(1)],
      first.samples,
      at(1),
      generations: Int32List.fromList([1]),
    );

    expect(ids(second), [1]);
    expect(second.samples.slots[0], -1);
  });
}
