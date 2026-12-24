part of '../action.dart';

@Riverpod(keepAlive: true)
class SetupAction extends _$SetupAction
    with _SetupTunAuthorization, _SetupRestart, _SetupTailnet {
  @override
  CoreController get _core => ref.read(coreHandlerProvider);

  late final _profileBuilder = SetupProfileBuilder(() => ref, () => _core);
  late final _applier = SetupConfigApplier(
    ref: () => ref,
    core: () => _core,
    admit: _admit,
    admitsTun: _admitsTun,
    buildProfile: _profileBuilder.build,
    recoverMissing: recoverMissingProfile,
  );
  @override
  final _setupScheduler = SerialTaskScheduler();
  late final _runs = RunLedger(() => ref);

  void observeService() {
    _android?.observe();
  }

  DateTime? _confirmedStart;
  Future<void>? _initialRun;
  var _resumeOnRestart = false;
  var _pendingForceApply = false;

  @override
  void build() {}

  Future<bool> fullSetup() async {
    ref.read(proxiesActionProvider.notifier).cancelDelayTests();
    ref.read(delayDataSourceProvider.notifier).value = {};
    final setupResult = applyProfile(force: true);
    ref.read(logsProvider.notifier).value = FixedList(maxLogsLength);
    ref.read(requestsProvider.notifier).value = ConnectionLog(
      maxRequestsLength,
    );
    ref.read(dnsQueriesProvider.notifier).value = FixedList(
      maxDnsQueriesLength,
    );
    ref.read(dnsQueryCountProvider.notifier).value = 0;
    ref.read(requestCountProvider.notifier).value = 0;
    try {
      return await setupResult;
    } catch (e, s) {
      commonPrint.log('fullSetup ===> ${compactError(e)}, $s');
      return false;
    }
  }

  RunClock get _clock => ref.read(runClockProvider.notifier);

  void _setLocalRunning(bool running) {
    if (!running) _dropPendingApply();
    _clock.setRunning(running);
  }

  void _dropPendingApply() {
    debouncer.cancel(FunctionTag.applyProfile);
    _pendingForceApply = false;
  }

  late final AndroidRun? _android = switch (ref.read(isDeveloperBuildProvider)
      ? null
      : _core.androidService) {
    final service? => AndroidRun(
      _runs,
      ref,
      service,
      resetTraffic: _resetTraffic,
      dropPendingApply: _dropPendingApply,
    ),
    null => null,
  };

  /// Whether a Core restart ends the run, leaving the fresh Core to be told of it.
  bool get _endsWithCore => _android == null;

  /// With no service to have kept a run, only auto-run asks for one.
  @protected
  Future<int?> restoreService(bool autoRun) => Future.value(autoRun ? 0 : null);

  @protected
  Future<void> setListening(bool on) =>
      on ? _core.api.startEngine() : _core.api.stopEngine();

  Future<void> _send(
    RunRequest run, {
    bool policy = false,
    bool preload = false,
  }) =>
      _android?.send(run, policy: policy, preload: preload) ??
      _listen(run, policy: policy, preload: preload);

  /// The desktop run is the Core's listeners.
  Future<void> _listen(
    RunRequest run, {
    required bool policy,
    required bool preload,
  }) async {
    if (!_runs.isCurrent(run) || ref.read(isDeveloperBuildProvider)) return;
    final suspended = ref.read(suspendProvider);
    bool wanted() =>
        _runs.isCurrent(run) &&
        (!run.running || ref.read(suspendProvider) == suspended);
    if (run.running && suspended && !policy) return;
    Future<void> deliver() => _runs.listener.run(() async {
      if (!wanted()) return;
      final listen = run.running && !suspended;
      await setListening(listen);
      if (listen) {
        run.phase = DispatchPhase.sent;
      } else if (!run.running) {
        run.phase = DispatchPhase.stopped;
      }
      _confirm(listen ? clock.now() : null, show: wanted());
    });
    if (policy || preload) return deliver();
    return _acrossRestart(deliver);
  }

  @override
  RunMark get _runMark {
    final request = _runs.latest;
    if (_android case final android?) {
      final view = ref.read(androidServiceViewProvider);
      final value = view.last;
      final ready =
          view.known &&
          value != null &&
          value.seen >= android.minimumSeen &&
          request?.phase != DispatchPhase.stop &&
          value.settled;
      return (
        request: (
          value?.intent,
          value?.run,
          android.generation,
          ref.read(coreStatusProvider),
          android.minimumSeen,
          view.known,
        ),
        confirmedStart: value?.actual?.startedAt,
        settled: ready,
        idle: ready && !value.wanted,
      );
    }
    final start = _confirmedStart;
    final stopped = request == null || request.phase == DispatchPhase.stopped;
    return (
      request: request,
      confirmedStart: start,
      settled: request != null && request.running
          ? request.phase == DispatchPhase.sent && start != null
          : stopped,
      idle: !wantsRunning && start == null && stopped,
    );
  }

  Future<void> initStatus() async {
    observeService();
    if (_initialRun == null) await _restoreStatus();
    if (_initialRun == null) {
      await globalState.safeRun(() => applyProfile(force: true));
    }
    Future<void>? joined;
    while (!identical(joined, _initialRun)) {
      joined = _initialRun;
      await joined;
    }
  }

  Future<void> _restoreStatus() async {
    final previous = _runs.latest;
    final autoRun = ref.read(appSettingProvider).autoRun;
    final (revision, snapshot) =
        _android?.restore(autoRun) ?? (null, restoreService(autoRun));
    final original = RunRequest(revision: revision);
    if (revision != null) _runs.restoring = original;
    final int? time;
    try {
      time = await snapshot;
    } catch (_) {
      if (_runs.restoring == original) _runs.restoring = null;
      rethrow;
    }
    final accepted = await _runs.listener.run(() async {
      if (_runs.restoring == original) _runs.restoring = null;
      if (_runs.latest != previous ||
          _initialRun != null ||
          time == null ||
          _runs.observedStop(original)) {
        return null;
      }
      _beginRun(original);
      final task = _prepare(original);
      if (time > 0 && _endsWithCore) {
        _confirmedStart = DateTime.fromMillisecondsSinceEpoch(time);
        _showConfirmed();
      }
      return task;
    });
    if (accepted != null) await _initialize(accepted);
  }

  bool get wantsRunning => ref.read(isStartProvider) || _resumeOnRestart;

  /// The lost session gets no stop; work begun for the old run stops counting.
  void onCoreLost() {
    if (!_endsWithCore || !_clock.running) return;
    _resumeOnRestart = true;
    final lost = _runs.latest;
    _runs.latest = RunRequest(phase: DispatchPhase.sent);
    if (_runs.preparing?.target == lost) _runs.preparing?.target = _runs.latest;
    _confirmedStart = null;
    _setLocalRunning(false);
  }

  void resumeOnRestart() {
    if (_endsWithCore) {
      _resumeOnRestart = true;
    } else {
      final run = _beginRun(RunRequest());
      if (_runs.preparing case final task?) task.target = run;
    }
  }

  Future<bool> takeServiceStart() => _runs.listener.run(() async {
    if (!ref.read(initProvider) && _runs.preparing == null) return false;
    final previous = _runs.latest;
    final take = _android?.take();
    if (take == null || !await take.$2) return false;
    final accepted = RunRequest(revision: take.$1);
    if (_runs.latest == previous) {
      if (_runs.observedStop(accepted)) {
        accepted.phase = DispatchPhase.stopped;
        _runs.latest = accepted;
        return true;
      }
      unawaited(globalState.safeRun(() => _run(accepted)));
    } else {
      if (_android case final android?) {
        unawaited(globalState.safeRun(() => android.cancel(take.$1)));
      }
      return false;
    }
    return true;
  });

  Future<bool> setRunning(bool running, {bool initialize = false}) {
    if (running &&
        !initialize &&
        !ref.read(initProvider) &&
        _runs.preparing == null) {
      return Future.value(true);
    }
    return _run(
      RunRequest(phase: running ? DispatchPhase.start : DispatchPhase.stop),
      initialize: initialize,
    );
  }

  Future<bool> _run(RunRequest request, {bool initialize = false}) {
    _beginRun(request);
    if (!request.running) return _stop(request);
    if (_runs.preparing case final task?) {
      task.target = request;
      return Future.value(true);
    }
    if (initialize) return _initialize(_prepare(request));
    return _start(request);
  }

  RunRequest _beginRun(RunRequest run) {
    if (run.running && run.revision == null) _android?.claim(run);
    _runs.restoring = null;
    _runs.latest = run;
    _resumeOnRestart = false;
    if (_endsWithCore) _setLocalRunning(run.running);
    return run;
  }

  Preparation _prepare(RunRequest? run) {
    final task = _runs.preparing = Preparation(run);
    _initialRun = task.ended.future;
    return task;
  }

  /// A run taken over from a native start is applied again whole: what that
  /// start replayed is the Core's to know.
  Future<bool> _initialize(Preparation task) async {
    var applied = false;
    try {
      applied = await _settleSetup(await _initializeStep(task));
    } catch (error) {
      _reportStartFailure(task.target, error);
    }
    return _endStart(task, applied);
  }

  Future<SetupResult> _initializeStep(
    Preparation task, {
    CoreRestart? restart,
    _RestartStep step = _RestartStep.idle,
  }) => runSetup(
    force: true,
    preloadInvoke: () async {
      final run = await _runs.listener.run(() async {
        final handingOff = _runs.preparing == task;
        if (handingOff) _runs.preparing = null;
        if (_endsWithCore && step == _RestartStep.fresh) {
          return wantsRunning ? _runs.latest : null;
        }
        if (!handingOff) return null;
        final target = task.target;
        if (target == null ||
            !_runs.isCurrent(target) ||
            !target.running ||
            _runs.observedStop(target)) {
          return null;
        }
        // A new preload takes the control number, never the earlier
        // preparation's mutable rollback target.
        if (!_endsWithCore && target.phase == DispatchPhase.sent) {
          final next = RunRequest(
            phase: target.phase,
            revision: target.revision,
          )..terminalConsumed = target.terminalConsumed;
          task.target = _runs.latest = next;
          return next;
        }
        return target;
      });
      if (run != null) await _send(run, preload: true);
    },
    restart: restart,
  );

  Future<bool> _start(RunRequest request) async {
    try {
      await _send(request);
    } catch (error) {
      if (!_runs.isCurrent(request) && _isUnanswered(error)) return true;
      _rollbackRunning(request);
      rethrow;
    }
    final applied = await inputsApplied();
    if (_runs.isCurrent(request) && !applied) {
      applyProfileDebounce(force: true, silence: true);
    }
    return true;
  }

  void _reportStartFailure(RunRequest? request, Object error) {
    if (request != null && _runs.isCurrent(request)) {
      dialogs.showBanner(
        userFacingErrorMessage(error, currentAppLocalizations),
        level: BannerLevel.error,
      );
    }
  }

  @override
  Future<bool> _endStart(Preparation task, bool applied) async {
    try {
      final rollback = await _runs.listener.run(() async {
        if (_runs.preparing == task) _runs.preparing = null;
        final run = task.target;
        if (applied || run == null || !_runs.isCurrent(run) || !run.running) {
          return null;
        }
        final reply = _android?.rollback(run);
        if (reply != null) {
          run.phase = DispatchPhase.stop;
        }
        return reply == null ? null : (reply: reply, run: run);
      });
      final run = task.target;
      if (rollback != null) {
        try {
          if (await rollback.reply && _runs.isCurrent(rollback.run)) {
            _consumeTerminal(rollback.run);
          }
        } finally {
          rollback.run.phase = DispatchPhase.stopped;
        }
      } else if (!applied &&
          _endsWithCore &&
          run != null &&
          _runs.isCurrent(run)) {
        await globalState.safeRun(() => setRunning(false));
      }
    } finally {
      task.ended.complete();
    }
    return applied;
  }

  Future<bool> _stop(RunRequest request) async {
    (Object, StackTrace)? unanswered;
    try {
      await _send(request);
    } catch (error, stackTrace) {
      if (!_isUnanswered(error)) {
        _rollbackRunning(request);
        rethrow;
      }
      unanswered = (error, stackTrace);
    } finally {
      if (!_endsWithCore) request.phase = DispatchPhase.stopped;
    }
    if (!_runs.isCurrent(request)) {
      return true;
    }
    _resetTraffic();
    // A silent Core is gone or hung; running again would proxy traffic to it.
    if (unanswered case (final error, final stackTrace)) {
      if (_endsWithCore) _confirm(null);
      Error.throwWithStackTrace(error, stackTrace);
    }
    return true;
  }

  void _resetTraffic() {
    resetCoreTraffic();
    ref.read(trafficsProvider.notifier).clear();
    ref.read(totalTrafficProvider.notifier).value = const Traffic();
  }

  void _confirm(DateTime? start, {bool show = true}) {
    _confirmedStart = start;
    if (start != null && show) _showConfirmed();
  }

  Future<bool> resetTrafficOnServiceStop(int revision, [int? control]) =>
      _runs.listener.run(() async {
        final run = _runs.operationOwner(revision, control);
        return run != null && _consumeTerminal(run);
      });

  bool _consumeTerminal(RunRequest run) {
    if (run.terminalConsumed) return false;
    run.terminalConsumed = true;
    _resetTraffic();
    return true;
  }

  bool _isUnanswered(Object error) => isUnansweredCoreError(error);

  void syncSuspend() {
    debouncer.call(FunctionTag.suspend, () async {
      final latest = _runs.latest;
      if (latest == null || !latest.running) return;
      if (_endsWithCore
          ? !ref.read(isStartProvider)
          : _runs.observedStop(latest)) {
        return;
      }
      try {
        await _send(latest, policy: true);
      } catch (error) {
        if (!_isUnanswered(error)) {
          rethrow;
        }
      }
    });
  }

  Future<void> restartVpn(VpnRestartTarget target) async {
    final android = _android;
    final run = _runs.latest;
    if (android == null || run == null) return;
    final restart = VpnRestart(target, android.generation);
    final control = run.revision;
    final task = _runs.preparing;
    if (task == null) await _initialRun;
    final send = await _runs.listener.run(() async {
      if (!_runs.isCurrent(run) ||
          run.revision != control ||
          run.phase != DispatchPhase.sent ||
          !android.canRestart(run, restart)) {
        return false;
      }
      if (_runs.preparing != task || task != null && task.target != run) {
        return false;
      }
      run.phase = restart;
      return task == null;
    });
    if (send) await android.send(run);
  }

  void _rollbackRunning(RunRequest request) {
    if (_endsWithCore && _runs.isCurrent(request)) {
      _showConfirmed();
    }
  }

  void _showConfirmed() {
    _clock.restoreStartTime(_confirmedStart);
    _setLocalRunning(_confirmedStart != null);
  }

  Future<void> updateConfigDebounce() async {
    ref.read(coreStateSyncProvider).patchScheduled();
    debouncer.call(FunctionTag.updateConfig, updateConfig);
  }

  @protected
  void resetCoreTraffic() {
    _core.api.resetTraffic();
  }

  /// Queued with applies, so one built before it cannot land after it.
  @visibleForTesting
  Future<void> updateConfig() async {
    await globalState.safeRun(() async {
      await _settleSetup(await _setupScheduler.run(_patchConfig));
    });
  }

  Future<SetupResult> _patchConfig() async {
    final DesktopCoreSession? session;
    switch (await _admit(null)) {
      case Refused(:final result):
        return result;
      case Admitted(session: final admitted):
        session = admitted;
    }
    final sync = ref.read(coreStateSyncProvider);
    final token = sync.patchStarted();
    final seq = await _core.updateConfig(
      configPatchOf(
        _applier.effectivePatchConfig(
          ref.read(patchClashConfigProvider),
          session,
        ),
        authentication: ref
            .read(networkSettingProvider)
            .authentication
            .credentials,
        hostCredential: ref.read(hostCredentialProvider),
        options: ref.read(coreOptionsProvider),
      ),
      generation: session?.connectionGeneration,
    );
    sync.patched(token, seq);
    return SetupResult.applied;
  }

  @protected
  Duration get minApplyDebounce => const Duration(seconds: 2);

  /// A push held up by a rule-set download or a Core timeout says little
  /// about the load, yet would hold back every apply after it.
  @protected
  Duration get maxApplyDebounce => const Duration(seconds: 10);

  @override
  void applyProfileDebounce({bool silence = false, bool force = false}) {
    _pendingForceApply |= force;
    debouncer.call(
      FunctionTag.applyProfile,
      (silence) {
        final force = _pendingForceApply;
        _pendingForceApply = false;
        applyProfile(silence: silence, force: force);
      },
      args: [silence],
      duration: Duration(
        microseconds: _applier.lastPushDuration.inMicroseconds.clamp(
          minApplyDebounce.inMicroseconds,
          maxApplyDebounce.inMicroseconds,
        ),
      ),
    );
  }

  void changeMode(Mode mode) {
    ref
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith(mode: mode));
    if (mode == Mode.global) {
      ref
          .read(proxiesActionProvider.notifier)
          .updateCurrentGroupName(GroupName.GLOBAL.name);
    }
  }

  /// For leaving an editor: a profile whose inputs match the config the Core
  /// already runs is not rebuilt, which on a large profile takes a while.
  void autoApplyProfile() {
    runAfterFrame(() async {
      if (!await inputsApplied()) {
        await applyProfile();
      }
    });
  }

  void applyIfGlobalRulesUsed() {
    final profile = ref.read(currentProfileProvider);
    if (profile == null || profile.type == ProfileType.custom) {
      return;
    }
    applyProfileDebounce(silence: true);
  }

  /// Whether the Core runs what the current profile and settings make now.
  Future<bool> inputsApplied() => _applier.inputsApplied();

  Future<void> loadConfigWarnings() => _applier.loadConfigWarnings();

  // False means building the profile, the config write, or the Core setup
  // step failed; a profile that fails to build is still pushed to the Core
  // as the empty config so it never keeps serving the previous one.
  // authorizeCore failures still throw.
  Future<bool> applyProfile({bool silence = false, bool force = false}) async {
    return _settleSetup(await runSetup(force: force, silence: silence));
  }

  @protected
  Future<SetupResult> runSetup({
    bool silence = false,
    bool force = false,
    Future<void> Function()? preloadInvoke,
    CoreRestart? restart,
  }) {
    return _setupScheduler.run(
      () => _applyQueued(
        force: force,
        silence: silence,
        preloadInvoke: preloadInvoke,
        restart: restart,
      ),
    );
  }

  @override
  Future<SetupResult> _applyQueued({
    bool silence = false,
    bool force = false,
    Future<void> Function()? preloadInvoke,
    CoreRestart? restart,
  }) {
    return _applier.apply(
      force: force,
      silence: silence,
      preloadInvoke: preloadInvoke,
      restart: restart,
      onUpdated: () async {
        await ref.read(proxiesActionProvider.notifier).reloadGroups();
        await ref.read(providersProvider.notifier).syncProviders();
      },
      onUnchanged: () =>
          ref.read(proxiesActionProvider.notifier).groupsListed(),
    );
  }

  /// Out of the setup queue, which the restart's own apply needs.
  Future<bool> _settleSetup(SetupResult result) {
    return switch (result) {
      SetupApplied() => Future.value(true),
      SetupFailed() => Future.value(false),
      SetupNeedsFreshSession(:final restarted) => restarted,
      SetupWithoutSession() => _joinRunning() ?? Future.value(false),
    };
  }

  @override
  void _prepareRestart(CoreRestart restart) {
    if (_runs.preparing != null || _endsWithCore) return;
    final latest = _runs.latest;
    final run =
        latest != null &&
            latest.running &&
            (wantsRunning || latest.phase == DispatchPhase.start)
        ? latest
        : null;
    restart._run = _prepare(run);
  }

  @override
  Future<SetupResult> _applyAfterRestart(
    CoreRestart restart,
    _RestartStep step,
  ) async {
    var task = restart._run ?? _runs.preparing;
    if (task == null &&
        step == _RestartStep.fresh &&
        wantsRunning &&
        _endsWithCore) {
      task = restart._run = _prepare(_beginRun(RunRequest()));
    }
    if (task == null) return runSetup(force: true, restart: restart);
    try {
      return await _initializeStep(task, restart: restart, step: step);
    } catch (error) {
      _reportStartFailure(task.target, error);
      return SetupResult.failed;
    }
  }

  /// The whole config the profile's recipe makes, as the Core would run it.
  Future<String> getProfileWithId(int profileId) async {
    try {
      final recipe = await _profileBuilder.recipeOf(
        setupState: await ref.read(setupStateProvider(profileId).future),
        inputs: ref.read(configInputsProvider),
      );
      final preview = await _core.previewProfile(recipe, document: true);
      return preview.document ?? '';
    } on CoreMethodException catch (e) {
      dialogs.showBanner(e.rejection, level: BannerLevel.error);
    } catch (e) {
      dialogs.showBanner(e.toString(), level: BannerLevel.error);
    }
    return '';
  }

  /// An empty profile list is left alone: it is the first-run state, and it is
  /// what the profile stream holds before its first emission.
  @visibleForTesting
  Profile? recoverMissingProfile() {
    final profileId = ref.read(currentProfileIdProvider);
    if (profileId == null) return null;
    final profiles = ref.read(profilesProvider);
    if (profiles.isEmpty) return null;
    final fallback = profiles.first;
    commonPrint.log(
      'profile $profileId is missing, falling back to ${fallback.id}',
      logLevel: LogLevel.warning,
    );
    ref.read(currentProfileIdProvider.notifier).value = fallback.id;
    return fallback;
  }
}
