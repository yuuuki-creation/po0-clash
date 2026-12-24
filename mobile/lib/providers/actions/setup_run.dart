import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

typedef VpnRestartTarget = ({ServiceRunId id, VpnOptions options});

sealed class RunDispatch {}

enum DispatchPhase implements RunDispatch { stop, start, paused, sent, stopped }

final class VpnRestart implements RunDispatch {
  const VpnRestart(this.target, this.session);
  final VpnRestartTarget target;
  final int? session;
}

class RunRequest {
  RunRequest({this.phase = DispatchPhase.start, this.revision});

  RunDispatch phase;
  int? revision;
  bool terminalConsumed = false;

  bool get running =>
      phase != DispatchPhase.stop && phase != DispatchPhase.stopped;
}

class Preparation {
  Preparation(this.target);

  RunRequest? target;
  final ended = Completer<void>();
}

/// What a reader outside the run intent may know of it. [request] and
/// [confirmedStart] only tell two moments apart.
typedef RunMark = ({
  Object? request,
  DateTime? confirmedStart,
  bool settled,
  bool idle,
});

class RunLedger {
  RunLedger(this._readRef);

  final Ref Function() _readRef;
  final listener = SerialTaskScheduler();
  RunRequest? latest;
  RunRequest? restoring;
  Preparation? preparing;

  RunRequest? operationOwner(int operation, int? control) {
    final revision = control ?? operation;
    if (restoring?.revision == revision) return restoring;
    return latest?.revision == revision ? latest : null;
  }

  bool isCurrent(RunRequest request) => identical(latest, request);

  bool observedStop(RunRequest run) {
    if (run.revision == null) return false;
    final view = _readRef().read(androidServiceViewProvider);
    final observed = view.last;
    return observed != null &&
        observed.seen >= run.revision! &&
        !observed.wanted;
  }
}
