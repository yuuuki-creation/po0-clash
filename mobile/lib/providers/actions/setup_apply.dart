import 'dart:async';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/actions/setup_profile.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

sealed class SetupResult {
  const SetupResult();

  static const applied = SetupApplied();
  static const failed = SetupFailed();
}

sealed class _Build {
  const _Build();
}

final class _Built extends _Build {
  const _Built(this.state, this.profile);

  final SetupState state;
  final BuiltProfile profile;
}

final class _Unbuilt extends _Build {
  const _Unbuilt(this.failure);

  final String failure;
}

final class SetupApplied extends SetupResult {
  const SetupApplied();
}

final class SetupFailed extends SetupResult {
  const SetupFailed();
}

/// [restarted] was joined as the grant was made.
final class SetupNeedsFreshSession extends SetupResult {
  final Future<bool> restarted;

  const SetupNeedsFreshSession(this.restarted);
}

final class SetupWithoutSession extends SetupResult {
  const SetupWithoutSession();
}

sealed class SetupAdmission {
  const SetupAdmission();
}

final class Admitted extends SetupAdmission {
  final DesktopCoreSession? session;

  const Admitted(this.session);
}

final class Refused extends SetupAdmission {
  final SetupResult result;

  const Refused(this.result);
}

typedef BuildProfileFn =
    Future<BuiltProfile> Function({
      required SetupState setupState,
      required ConfigInputs inputs,
    });

class SetupConfigApplier {
  SetupConfigApplier({
    required Ref Function() ref,
    required CoreController Function() core,
    required Future<SetupAdmission> Function(CoreRestart? restart) admit,
    required bool Function(DesktopCoreSession? session) admitsTun,
    required BuildProfileFn buildProfile,
    required Profile? Function() recoverMissing,
  }) : _readRef = ref,
       _core = core,
       _admit = admit,
       _admitsTun = admitsTun,
       _buildProfile = buildProfile,
       _recoverMissing = recoverMissing;

  final Ref Function() _readRef;
  final CoreController Function() _core;
  final Future<SetupAdmission> Function(CoreRestart? restart) _admit;
  final bool Function(DesktopCoreSession? session) _admitsTun;
  final BuildProfileFn _buildProfile;
  final Profile? Function() _recoverMissing;

  var lastPushDuration = Duration.zero;
  DesktopCoreSession? _pushedTo;

  Ref get _ref => _readRef();

  /// What [session] is to run; a write of it goes to that session only.
  PatchClashConfig effectivePatchConfig(
    PatchClashConfig config,
    DesktopCoreSession? session,
  ) => effectiveConfigOf(
    config,
    trafficStatistics: _ref.read(appSettingProvider).trafficStatistics,
    tunAllowed: _admitsTun(session),
    developerBuild: _ref.read(isDeveloperBuildProvider),
  );

  ConfigInputs _effectiveInputs(DesktopCoreSession? session) {
    final inputs = _ref.read(configInputsProvider);
    return inputs.copyWith(
      patchConfig: effectivePatchConfig(inputs.patchConfig, session),
    );
  }

  Future<bool> inputsApplied() async {
    final applied = switch (globalState.appliedConfig) {
      AppliedRunning(:final built) => built.inputs,
      _ => null,
    };
    if (applied == null) {
      return false;
    }
    final profileId = _ref.read(currentProfileIdProvider);
    final SetupState setupState;
    try {
      setupState = await _ref.read(setupStateProvider(profileId).future);
    } catch (_) {
      return false;
    }
    return applied ==
        (
          setupState,
          _effectiveInputs(_core().session),
          _ref.read(coreOptionsProvider),
        );
  }

  void _reportIgnoredInbounds(int? profileId, int? count) {
    _ref
        .read(ignoredInboundsProvider.notifier)
        .value = profileId == null || count == null || count == 0
        ? null
        : (profileId: profileId, count: count);
  }

  Future<void> loadConfigWarnings() async {
    try {
      final warnings = await _core().getConfigWarnings();
      _ref.read(configWarningsStateProvider.notifier).report(warnings);
    } catch (error) {
      commonPrint.log(
        'config warnings unavailable: ${compactError(error)}',
        logLevel: coreFailureLogLevel(error),
      );
    }
  }

  /// An unchanged config applies nothing, so what an apply carries beside it
  /// goes as a patch.
  Future<void> _patchHostSettings(
    PatchClashConfig config,
    DesktopCoreSession? session,
  ) async {
    try {
      await _core().updateConfig(
        ConfigPatch(
          host: hostSettingsOf(
            config,
            credential: _ref.read(hostCredentialProvider),
            developerBuild: _ref.read(isDeveloperBuildProvider),
          ),
          options: coreOptionsArgOf(_ref.read(coreOptionsProvider)),
        ),
        generation: session?.connectionGeneration,
      );
    } catch (error) {
      commonPrint.log(
        'host settings: ${compactError(error)}',
        logLevel: coreFailureLogLevel(error),
      );
    }
  }

  Future<Profile?> _refreshCurrentProfile() async {
    Profile? current() =>
        _ref.read(currentProfileProvider) ?? _recoverMissing();
    final profile = current();
    if (profile == null) return null;
    // A refresh failure is surfaced by safeRun; setup keeps the old profile.
    await globalState.safeRun(
      () => _ref.read(profilesActionProvider.notifier).restoreFile(profile),
    );
    // The profile may have been deleted or edited while its file downloaded.
    return current();
  }

  /// Returns what the Core took, with a preload that failed beside it.
  Future<({ConfigApplyResult result, (Object, StackTrace)? preloadFailure})>
  _pushToCore({
    required Profile? profile,
    required _Build build,
    required CoreOptions options,
    required TailscaleInbound tailscaleInbound,
    required HostSettings host,
    required DesktopCoreSession? session,
    required void Function() keep,
    required Future<void> Function()? preloadInvoke,
    required FutureOr Function() onUpdated,
  }) async {
    final profileId = profile?.id;
    if (profileId != null) {
      // A Core that ran elevated may have left these root-owned; it
      // reclaims them once it runs elevated again, so the config goes on.
      try {
        await appPath.ensureProviderDirs(profileId);
      } on FileSystemException catch (error) {
        commonPrint.log(
          'provider directories unavailable: ${compactError(error)}',
          logLevel: LogLevel.warning,
        );
      }
    }
    final source = switch (build) {
      _Built(:final profile) => ComposeProfile(profile.recipe),
      _Unbuilt(:final failure) => FallbackProfile(failure),
    };
    final sync = _ref.read(coreStateSyncProvider);
    var outcome = ApplyOutcome.failed;
    sync.applyStarted();
    try {
      final pushed = await _core().setupConfig(
        profile: source,
        selection: _ref.read(selectedMapProvider),
        options: options,
        host: host,
        tailscaleInbound: tailscaleInbound,
        generation: session?.connectionGeneration,
        preloadInvoke: preloadInvoke,
      );
      outcome = build is _Unbuilt
          ? ApplyOutcome.rejected
          : ApplyOutcome.applied;
      return pushed;
    } on CoreMethodException catch (error) {
      if (error.kind != 'rejected') {
        rethrow;
      }
      if (error.details case {'fellBack': true}) {
        outcome = ApplyOutcome.rejected;
      } else {
        keep();
        throw MessageException(error.rejection);
      }
      _reportIgnoredInbounds(profileId, null);
      await loadConfigWarnings();
      _ref.invalidate(activeRulesProvider);
      recordConfig(const AppliedFallback());
      await globalState.safeRun(onUpdated);
      throw MessageException(error.rejection);
    } finally {
      sync.applyEnded(profileId, outcome: outcome);
    }
  }

  /// The group the tailnet dials through; the Core refuses a profile that
  /// lacks it.
  String? _tailnetDialerOf(
    SetupState state,
    ConfigInputs inputs,
    ComposeReport? report,
  ) {
    if (!inputs.tailscale.enable || report == null) {
      return null;
    }
    return state.overrides.tailscaleDialerProxy;
  }

  void recordConfig(AppliedConfig value) {
    globalState.appliedConfig = value;
    _ref.invalidate(tailnetAppliedProvider);
  }

  /// Nothing is known until the push ends. The returned callback puts the record
  /// back for a Core that refused the config and kept running its own.
  void Function() _markUnknown(DesktopCoreSession? session) {
    final config = globalState.appliedConfig;
    final sameCore = session == _pushedTo;
    _pushedTo = session;
    recordConfig(const AppliedUnknown());
    return () {
      if (sameCore) recordConfig(config);
    };
  }

  Future<void> _recordApplied(
    AppliedConfig applied, {
    required FutureOr Function() onUpdated,
  }) async {
    await loadConfigWarnings();
    recordConfig(applied);
    _ref.invalidate(activeRulesProvider);
    await onUpdated();
  }

  Future<_Build> _build(Profile? profile, ConfigInputs inputs) async {
    _Unbuilt? failed;
    final built = await globalState.safeRun<_Build>(() async {
      try {
        final state = await _ref.read(setupStateProvider(profile?.id).future);
        final built = await _buildProfile(setupState: state, inputs: inputs);
        return _Built(state, built);
      } catch (error) {
        failed = _Unbuilt('build profile: ${compactError(error)}');
        rethrow;
      }
    }, title: 'build profile');
    return built ?? failed!;
  }

  AppliedConfig _appliedOf(
    _Build build, {
    required ConfigInputs inputs,
    required CoreOptions options,
    required TailscaleInbound tailscaleInbound,
    required HostSettings host,
  }) => switch (build) {
    _Built(:final state, profile: final built) => AppliedRunning(
      (
        digest: built.digest,
        recipe: built.recipe,
        tailscaleInbound: tailscaleInbound,
        host: host.toJson(),
        options: options,
      ),
      (counts: built.counts, inputs: (state, inputs, options)),
      switch (globalState.appliedConfig) {
        AppliedRunning(:final via) => via,
        _ => null,
      },
    ),
    _Unbuilt() => const AppliedFallback(),
  };

  AppliedConfig _pushedOf(
    AppliedConfig applied,
    _Build build,
    ConfigInputs inputs,
    ConfigApplyResult result,
  ) => switch ((applied, build)) {
    (AppliedRunning(:final built, :final key), _Built(:final state)) =>
      AppliedRunning(
        (
          digest: result.digest,
          recipe: key.recipe,
          tailscaleInbound: key.tailscaleInbound,
          host: key.host,
          options: key.options,
        ),
        built,
        _tailnetDialerOf(state, inputs, result.compose),
      ),
    _ => applied,
  };

  Future<SetupResult> apply({
    bool force = false,
    bool silence = false,
    Future<void> Function()? preloadInvoke,
    required FutureOr Function() onUpdated,
    required FutureOr Function() onUnchanged,
    CoreRestart? restart,
  }) async {
    final profile = await _refreshCurrentProfile();
    commonPrint.log('setup ===> ${profile?.realLabel}');
    final DesktopCoreSession? session;
    switch (await _admit(restart)) {
      case Refused(:final result):
        return result;
      case Admitted(session: final admitted):
        session = admitted;
    }
    final pushWatch = Stopwatch()..start();
    final inputs = _effectiveInputs(session);
    // Recaptured so _start's catch can roll back after safeRun swallows it.
    (Object, StackTrace)? handoffFailure;
    // Rethrown once the progress ends, so it reaches the caller and not safeRun's banner.
    (Object, StackTrace)? prepareFailure;
    var setupFailed = false;
    var profileFailed = false;
    AppliedConfig? unchanged;
    await globalState.loadingRun(
      () async {
        final build = await _build(profile, inputs);
        profileFailed = build is _Unbuilt;
        final CoreOptions options;
        final TailscaleInbound tailscaleInbound;
        final HostSettings host;
        final AppliedConfig onceApplied;
        final void Function() keep;
        try {
          options = _ref.read(coreOptionsProvider);
          tailscaleInbound = switch (build) {
            _Built() => inputs.tailscale.openInbound(
              developerBuild: _ref.read(isDeveloperBuildProvider),
            ),
            _Unbuilt() => const TailscaleInbound(),
          };
          host = hostSettingsOf(
            _ref.read(patchClashConfigProvider),
            credential: _ref.read(hostCredentialProvider),
            developerBuild: _ref.read(isDeveloperBuildProvider),
          );
          onceApplied = _appliedOf(
            build,
            inputs: inputs,
            options: options,
            tailscaleInbound: tailscaleInbound,
            host: host,
          );
          if (onceApplied case AppliedRunning(
            :final key,
          ) when !force && canSkipApply(globalState.appliedConfig, key)) {
            unchanged = onceApplied;
            return;
          }
          keep = _markUnknown(session);
        } catch (e, s) {
          prepareFailure = (e, s);
          return;
        }
        final ({ConfigApplyResult result, (Object, StackTrace)? preloadFailure})
        pushed;
        try {
          pushed = await _pushToCore(
            profile: profile,
            build: build,
            options: options,
            tailscaleInbound: tailscaleInbound,
            host: host,
            session: session,
            keep: keep,
            preloadInvoke: preloadInvoke,
            onUpdated: onUpdated,
          );
        } catch (e, s) {
          setupFailed = true;
          if (preloadInvoke != null) {
            handoffFailure = (e, s);
          }
          rethrow;
        }
        // Kept first: what runs after the apply may fail and end the closure.
        handoffFailure = pushed.preloadFailure;
        _reportIgnoredInbounds(profile?.id, pushed.result.compose?.inbounds);
        await _recordApplied(
          _pushedOf(onceApplied, build, inputs, pushed.result),
          onUpdated: onUpdated,
        );
      },
      silence: true,
      tag: !silence ? LoadingTag.proxies : null,
    );
    if (prepareFailure != null) {
      Error.throwWithStackTrace(prepareFailure!.$1, prepareFailure!.$2);
    }
    if (unchanged != null) {
      recordConfig(unchanged!);
      await loadConfigWarnings();
      await _patchHostSettings(inputs.patchConfig, session);
      await onUnchanged();
      return SetupResult.applied;
    }
    lastPushDuration = pushWatch.elapsed;
    if (handoffFailure != null) {
      Error.throwWithStackTrace(handoffFailure!.$1, handoffFailure!.$2);
    }
    if (setupFailed || profileFailed) {
      return SetupResult.failed;
    }
    return SetupResult.applied;
  }
}
