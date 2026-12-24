import 'package:fl_clash/core/core.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_mocks.dart';

StateChangedEvent _selected(
  int seq,
  String group,
  String proxy, {
  ChangeOrigin origin = ChangeOrigin.controller,
}) => StateChangedEvent(
  seq: seq,
  origin: origin,
  change: SelectedChange(group: group, proxy: proxy),
);

StateChangedEvent _mode(
  int seq,
  String mode, {
  ChangeOrigin origin = ChangeOrigin.controller,
}) => StateChangedEvent(
  seq: seq,
  origin: origin,
  change: generalState(seq, general: generalSettings(mode: mode)),
);

GeneralStateDto _state(
  int seq, {
  Map<String, String> selections = const {},
  String mode = 'rule',
}) => generalState(
  seq,
  general: generalSettings(mode: mode),
  selections: selections,
);

List<String?> _modes(List<StateWrite> writes) => [
  for (final write in writes)
    if (write case GeneralWrite(:final general)) general.mode,
];

List<SelectionWrite> _picks(List<StateWrite> writes) =>
    writes.whereType<SelectionWrite>().toList();

CoreStateSync _settled(int seq) {
  final sync = CoreStateSync();
  sync.settle(sync.resync()!, _state(seq));
  return sync;
}

void main() {
  test('events before the baseline answers wait for it and are dropped at '
      'or below its seq', () {
    final sync = CoreStateSync();
    final generation = sync.resync()!;
    expect(sync.take(_selected(3, 'G', 'old')), isEmpty);
    expect(sync.take(_selected(5, 'G', 'new')), isEmpty);
    final writes = sync.settle(
      generation,
      _state(4, selections: {'G': 'base'}),
    );
    expect(_picks(writes), const [
      SelectionWrite('G', 'base'),
      SelectionWrite('G', 'new'),
    ]);
  });

  test('a baseline a newer one replaced writes nothing', () {
    final sync = CoreStateSync();
    final stale = sync.resync()!;
    final current = sync.resync()!;
    expect(sync.settle(stale, _state(9, selections: {'G': 'a'})), isEmpty);
    expect(_picks(sync.settle(current, _state(2, selections: {'G': 'b'}))), [
      const SelectionWrite('G', 'b'),
    ]);
  });

  test('the host\'s own changes only move the seq on', () {
    final sync = _settled(1);
    expect(
      sync.take(_selected(2, 'G', 'mine', origin: ChangeOrigin.host)),
      isEmpty,
    );
    expect(sync.take(_mode(3, 'global', origin: ChangeOrigin.host)), isEmpty);
    expect(sync.take(_selected(2, 'G', 'late')), isEmpty);
  });

  test('a dashboard pick and a pick the Core drops are written back', () {
    final sync = _settled(1);
    expect(sync.take(_selected(2, 'G', 'HK')), [
      const SelectionWrite('G', 'HK'),
    ]);
    expect(sync.take(_selected(3, 'F', '', origin: ChangeOrigin.core)), [
      const SelectionWrite('F', ''),
    ]);
    expect(_modes(sync.take(_mode(4, 'direct'))), ['direct']);
  });

  test('a dashboard change older than the app\'s own answered one is '
      'dropped', () {
    final sync = _settled(1);
    sync.selectStarted('G');
    sync.selectEnded('G', 5);
    expect(sync.take(_selected(4, 'G', 'dashboard')), isEmpty);
    expect(sync.take(_selected(6, 'G', 'later')), [
      const SelectionWrite('G', 'later'),
    ]);

    sync.patchScheduled();
    sync.patched(sync.patchStarted(), 8);
    expect(sync.take(_mode(7, 'global')), isEmpty);
    expect(_modes(sync.take(_mode(9, 'global'))), ['global']);
  });

  test('a dashboard pick of a group whose own pick is unanswered is '
      'dropped', () {
    final sync = _settled(1);

    sync.selectStarted('G');
    sync.selectStarted('G');
    expect(sync.take(_selected(2, 'G', 'dashboard')), isEmpty);
    sync.selectEnded('G', 3);
    expect(sync.take(_selected(4, 'G', 'later')), isEmpty);
    expect(sync.take(_selected(5, 'H', 'other')), const [
      SelectionWrite('H', 'other'),
    ]);
    sync.selectEnded('G', null);
    expect(sync.take(_selected(6, 'G', 'after')), const [
      SelectionWrite('G', 'after'),
    ]);
  });

  test('picks reported while the app applies a config are dropped, and the '
      'apply ending asks for a new baseline', () {
    final sync = _settled(1);
    var resyncs = 0;
    sync.onApplied = () => resyncs++;
    sync.applyStarted();
    expect(sync.take(_selected(2, 'G', 'old-profile')), isEmpty);
    expect(_modes(sync.take(_mode(3, 'global'))), ['global']);
    sync.applyEnded(7, outcome: ApplyOutcome.applied);
    expect(resyncs, 1);
    expect(sync.profileId, 7);
    expect(sync.take(_selected(4, 'G', 'HK')), [
      const SelectionWrite('G', 'HK'),
    ]);
  });

  test('a failed apply keeps the profile the Core still runs and asks for a '
      'new baseline', () {
    final sync = _settled(1);
    var resyncs = 0;
    sync.onApplied = () => resyncs++;
    sync.applyStarted();
    sync.applyEnded(3, outcome: ApplyOutcome.applied);
    expect(resyncs, 1);

    sync.applyStarted();
    sync.applyEnded(null, outcome: ApplyOutcome.failed);
    expect(sync.profileId, 3);
    expect(sync.rejected, isFalse);
    expect(resyncs, 2);
  });

  test('a rejected apply blocks resync and drops in-flight baselines until a '
      'later apply succeeds', () {
    final sync = _settled(1);
    var resyncs = 0;
    sync.onApplied = () {
      if (sync.resync() != null) {
        resyncs++;
      }
    };
    sync.applyStarted();
    sync.applyEnded(3, outcome: ApplyOutcome.applied);
    expect(resyncs, 1);

    final inFlight = sync.resync()!;
    sync.applyStarted();
    sync.applyEnded(null, outcome: ApplyOutcome.rejected);
    expect(sync.rejected, isTrue);
    expect(sync.profileId, isNull);
    expect(sync.resync(), isNull);
    expect(resyncs, 1);
    expect(sync.settle(inFlight, generalState(2)), isEmpty);

    sync.applyStarted();
    sync.applyEnded(4, outcome: ApplyOutcome.applied);
    expect(sync.rejected, isFalse);
    expect(sync.profileId, 4);
    expect(sync.resync(), isNotNull);
    expect(resyncs, 2);
  });

  test('a failed apply after a rejection stays rejected and resync stays '
      'blocked', () {
    final sync = _settled(1);
    var startedResyncs = 0;
    sync.onApplied = () {
      if (sync.resync() != null) {
        startedResyncs++;
      }
    };
    sync.applyStarted();
    sync.applyEnded(null, outcome: ApplyOutcome.rejected);
    expect(sync.rejected, isTrue);
    expect(startedResyncs, 0);

    sync.applyStarted();
    sync.applyEnded(9, outcome: ApplyOutcome.failed);
    expect(sync.rejected, isTrue);
    expect(sync.profileId, isNull);
    expect(sync.resync(), isNull);
    expect(startedResyncs, 0);
  });

  test('a fellBack baseline marks rejected and skips the fallback\'s writes, '
      'held changes of it included', () {
    final sync = CoreStateSync();
    final generation = sync.resync()!;
    expect(sync.take(_mode(4, 'direct')), isEmpty);
    expect(sync.take(_mode(6, 'global')), isEmpty);

    final writes = sync.settle(
      generation,
      generalState(5, selections: {'G': 'old'}, fellBack: true),
    );
    expect(sync.rejected, isTrue);
    expect(sync.profileId, isNull);
    expect(sync.resync(), isNull);
    expect(writes, isEmpty);

    sync.applyStarted();
    sync.applyEnded(4, outcome: ApplyOutcome.applied);
    expect(sync.rejected, isFalse);
    expect(sync.profileId, 4);
    expect(sync.resync(), isNotNull);
  });

  test('events held while rejected with no baseline are discarded when a later '
      'apply resyncs, and post-resync events filter by seq', () {
    final sync = CoreStateSync();
    expect(sync.resync(), isNotNull);
    sync.applyStarted();
    sync.applyEnded(null, outcome: ApplyOutcome.rejected);
    expect(sync.resync(), isNull);
    expect(sync.take(_mode(2, 'global')), isEmpty);
    expect(sync.take(_mode(5, 'direct')), isEmpty);

    sync.applyStarted();
    sync.applyEnded(4, outcome: ApplyOutcome.applied);
    final generation = sync.resync()!;
    expect(sync.take(_mode(2, 'global')), isEmpty);
    expect(sync.take(_mode(6, 'direct')), isEmpty);
    final writes = sync.settle(generation, _state(3, mode: 'rule'));
    expect(_modes(writes), ['rule', 'direct']);
  });

  test('reset clears rejected so resync resumes on reconnect', () {
    final sync = _settled(1);
    sync.applyStarted();
    sync.applyEnded(null, outcome: ApplyOutcome.rejected);
    expect(sync.rejected, isTrue);
    expect(sync.resync(), isNull);

    sync.reset();
    expect(sync.rejected, isFalse);
    final generation = sync.resync();
    expect(generation, isNotNull);
    expect(_modes(sync.settle(generation!, _state(0))), ['rule']);
  });

  test('a general change of the empty fallback is dropped like its '
      'baseline', () {
    final sync = _settled(1);
    sync.applyStarted();
    sync.applyEnded(null, outcome: ApplyOutcome.rejected);
    expect(sync.resync(), isNull);

    expect(sync.take(_mode(2, 'global')), isEmpty);

    sync.applyStarted();
    sync.applyEnded(4, outcome: ApplyOutcome.applied);
    expect(_modes(sync.take(_mode(3, 'direct'))), ['direct']);
  });

  test('a general change does not undo a setting the app has in flight', () {
    final sync = _settled(1);
    sync.patchScheduled();
    expect(sync.take(_mode(2, 'global')), isEmpty);

    sync.patched(sync.patchStarted(), 3);
    expect(_modes(sync.take(_mode(4, 'direct'))), ['direct']);
  });

  test('a baseline taken during an apply leaves the picks alone', () {
    final sync = CoreStateSync();
    sync.applyStarted();
    final writes = sync.settle(
      sync.resync()!,
      _state(2, selections: {'G': 'a'}),
    );
    expect(_picks(writes), isEmpty);
    expect(_modes(writes), ['rule']);
  });

  test('a baseline does not undo a pick or setting the app has in flight', () {
    final sync = CoreStateSync();
    sync.selectStarted('G');
    sync.patchScheduled();
    final generation = sync.resync()!;
    final writes = sync.settle(
      generation,
      _state(3, selections: {'G': 'old', 'H': 'kept'}),
    );
    expect(_picks(writes), const [SelectionWrite('H', 'kept')]);
    expect(_modes(writes), isEmpty);
  });

  test('a baseline read before the app\'s answered change leaves it alone', () {
    final sync = CoreStateSync();
    final generation = sync.resync()!;
    sync.selectStarted('G');
    sync.selectEnded('G', 6);
    sync.patchScheduled();
    sync.patched(sync.patchStarted(), 7);
    final writes = sync.settle(generation, _state(5, selections: {'G': 'old'}));
    expect(writes, isEmpty);
  });

  test('a restarted Core numbers its changes from the start again', () {
    final sync = _settled(40);
    sync.selectStarted('G');
    sync.selectEnded('G', 41);
    sync.reset();
    expect(_picks(sync.settle(sync.resync()!, _state(0))), isEmpty);
    expect(sync.take(_selected(1, 'G', 'HK')), [
      const SelectionWrite('G', 'HK'),
    ]);
  });

  test('a failed patch keeps the app\'s settings until a later patch '
      'answers or the Core restarts', () {
    final sync = CoreStateSync();
    sync.patchScheduled();
    sync.patchStarted();
    expect(_modes(sync.settle(sync.resync()!, _state(1))), isEmpty);

    sync.patchScheduled();
    sync.patched(sync.patchStarted(), 2);
    expect(_modes(sync.settle(sync.resync()!, _state(3))), ['rule']);

    sync.patchScheduled();
    sync.patchStarted();
    sync.reset();
    expect(_modes(sync.settle(sync.resync()!, _state(0))), ['rule']);
  });
}
