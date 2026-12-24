part of '../action.dart';

enum _RestartStep { idle, reapply, fresh }

final class CoreRestart {
  final _done = Completer<bool>();
  TunGrant? _grant;
  Preparation? _run;
  _RestartStep _pending = _RestartStep.fresh;

  CoreRestart._();

  void _hold(TunGrant grant) => _grant = grant;

  void _ask(_RestartStep step) {
    if (_pending != _RestartStep.fresh) {
      _pending = step;
    }
  }

  _RestartStep _take() {
    final step = _pending;
    _pending = _RestartStep.idle;
    return step;
  }
}

mixin _SetupRestart on _$SetupAction, _SetupTunAuthorization {
  Future<SetupResult> _applyAfterRestart(
    CoreRestart restart,
    _RestartStep step,
  );
  void _prepareRestart(CoreRestart restart);
  Future<bool> _endStart(Preparation task, bool applied);

  CoreRestart? _restart;

  Future<bool> restartCore() => _joinRunning() ?? _runRestart(CoreRestart._());

  Future<bool>? _joinRunning() {
    final running = _restart;
    running?._ask(_RestartStep.reapply);
    return running?._done.future;
  }

  /// A Core being replaced refuses a listener command, so one refused during a
  /// restart goes again to the Core that restart leaves. Not for the sends a
  /// restart waits on.
  Future<void> _acrossRestart(Future<void> Function() send) async {
    final earlier = _restart;
    try {
      await send();
    } catch (_) {
      final restart = _restart ?? earlier;
      if (restart == null) {
        rethrow;
      }
      await restart._done.future.then<void>((_) {}, onError: (Object _) {});
      await send();
    }
  }

  @override
  Future<bool> _restartFor(TunGrant grant) {
    final running = _restart;
    if (running == null) {
      return _runRestart(CoreRestart._().._hold(grant));
    }
    running
      .._ask(_RestartStep.fresh)
      .._hold(grant);
    return running._done.future;
  }

  Future<bool> _runRestart(CoreRestart request) {
    _restart = request;
    _prepareRestart(request);
    request._done.complete(_work(request));
    return request._done.future;
  }

  Future<bool> _work(CoreRestart request) async {
    final core = ref.read(coreActionProvider.notifier);
    var succeeded = false;
    try {
      await requestAdmin(
        ref.read(patchClashConfigProvider).tun.enable,
        onGrant: request._hold,
      );
      for (
        var step = request._take();
        step != _RestartStep.idle;
        step = request._take()
      ) {
        if (step == _RestartStep.fresh && !await core._relaunch()) {
          succeeded = false;
          break;
        }
        succeeded = await _applyAfterRestart(request, step) is SetupApplied;
      }
    } catch (error) {
      await _finish(request, false);
      core._markStopped(error);
      rethrow;
    }
    await _finish(request, succeeded);
    return succeeded;
  }

  /// A restart that does not succeed takes back the grants it held and ends
  /// the run it began, before anyone hears of it.
  Future<void> _finish(CoreRestart request, bool succeeded) async {
    _restart = null;
    if (request._grant case final grant? when !succeeded) {
      _revokeTunGrant(grant);
    }
    if (request._run case final run?) {
      await _endStart(run, succeeded);
    }
  }
}
