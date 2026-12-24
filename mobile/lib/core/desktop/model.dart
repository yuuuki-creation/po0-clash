import 'dart:async';
import 'dart:math';

enum CoreProcessOwner { direct, helper }

enum CoreLifecycleOutcome { applied, coalesced, superseded }

enum DesktopCorePhase { idle, starting, running, stopping, closed }

final class CoreLifecycleResult {
  final int revision;
  final CoreLifecycleOutcome outcome;
  final DesktopCoreSession? session;

  const CoreLifecycleResult({
    required this.revision,
    required this.outcome,
    this.session,
  });
}

final class DesktopCoreTimeouts {
  final Duration ready;
  final Duration connection;
  final Duration disconnection;

  /// The exit's two stops add to 2.5 s from the start of the Core step.
  /// `SystemAction.exitWatchdogDuration` counts 3 s from the start of the whole
  /// exit and ends the process regardless, so the steps before the Core's
  /// take their time out of what it leaves the second stop.
  final Duration closing;
  final Duration kill;

  const DesktopCoreTimeouts({
    this.ready = const Duration(seconds: 10),
    this.connection = const Duration(seconds: 10),
    this.disconnection = const Duration(seconds: 10),
    this.closing = const Duration(milliseconds: 1500),
    this.kill = const Duration(seconds: 1),
  });
}

final class CoreProcessStopResult {
  final bool exitConfirmed;

  const CoreProcessStopResult({required this.exitConfirmed});
}

abstract interface class CoreProcessLease {
  String get sessionId;

  CoreProcessOwner get owner;

  int get pid;

  Future<CoreProcessStopResult> stop(Duration timeout, {bool force = false});
}

final class DesktopCoreSession {
  final String sessionId;
  final CoreProcessLease lease;
  final int connectionGeneration;

  /// The newest lifecycle revision issued before its launcher was chosen.
  final int launchEpoch;

  /// What its launch needed the Helper for, as the asker named it; null when
  /// it did not.
  final Object? helperDemand;

  const DesktopCoreSession({
    required this.sessionId,
    required this.lease,
    required this.connectionGeneration,
    required this.launchEpoch,
    this.helperDemand,
  });

  CoreProcessOwner get owner => lease.owner;

  int get pid => lease.pid;
}

final class DesktopCoreFailure implements Exception {
  final String code;
  final DesktopCorePhase phase;
  final int revision;
  final String? sessionId;
  final CoreProcessOwner? owner;
  final int? pid;
  final int? connectionGeneration;
  final Object? cause;
  final StackTrace? stackTrace;

  const DesktopCoreFailure({
    required this.code,
    required this.phase,
    required this.revision,
    this.sessionId,
    this.owner,
    this.pid,
    this.connectionGeneration,
    this.cause,
    this.stackTrace,
  });

  @override
  String toString() {
    return 'DesktopCoreFailure($code, $phase, revision: $revision, '
        'sessionId: $sessionId, owner: $owner, pid: $pid, '
        'generation: $connectionGeneration, cause: $cause)';
  }
}

String createCoreSessionId() {
  final random = Random.secure();
  return List.generate(
    16,
    (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0'),
  ).join();
}
