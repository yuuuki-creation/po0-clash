import 'dart:async';

import 'package:fl_clash/common/print.dart';
import 'package:fl_clash/enum/enum.dart';

typedef ExitStep = Future<void> Function();

final class SystemExitCoordinator {
  final Duration watchdogDuration;
  final Duration restoreDeadline;
  final ExitStep restoreSystemProxy;
  final ExitStep closeWindow;
  final ExitStep closeCore;
  final ExitStep exitApplication;

  Future<void>? _operation;
  Future<void>? _applicationExitOperation;

  SystemExitCoordinator({
    required this.watchdogDuration,
    required this.restoreDeadline,
    required this.restoreSystemProxy,
    required this.closeWindow,
    required this.closeCore,
    required this.exitApplication,
  });

  Future<void> exit({required ExitStep cleanup}) {
    final activeOperation = _operation;
    if (activeOperation != null) {
      return activeOperation;
    }
    final operation = _run(cleanup);
    _operation = operation;
    return operation;
  }

  Future<void> _run(ExitStep cleanup) async {
    Object? firstError;
    StackTrace? firstStackTrace;

    Future<void> runStep(ExitStep step) async {
      try {
        await step();
      } catch (error, stackTrace) {
        firstError ??= error;
        firstStackTrace ??= stackTrace;
      }
    }

    final restored = runStep(restoreSystemProxy).timeout(
      restoreDeadline,
      onTimeout: () => commonPrint.log(
        'system proxy restore did not finish in $restoreDeadline',
        logLevel: LogLevel.warning,
      ),
    );
    final watchdog = Timer(watchdogDuration, () {
      unawaited(
        restored.then((_) => _exitApplicationOnce()).catchError((_) {}),
      );
    });
    try {
      await runStep(cleanup);
      await runStep(closeWindow);
      await runStep(closeCore);
    } finally {
      watchdog.cancel();
      await restored;
      await runStep(_exitApplicationOnce);
    }
    final error = firstError;
    if (error != null) {
      Error.throwWithStackTrace(error, firstStackTrace!);
    }
  }

  Future<void> _exitApplicationOnce() {
    final activeOperation = _applicationExitOperation;
    if (activeOperation != null) {
      return activeOperation;
    }
    final operation = Future<void>.sync(exitApplication);
    _applicationExitOperation = operation;
    return operation;
  }
}
