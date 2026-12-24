part of '../action.dart';

mixin _SetupTunAuthorization on _$SetupAction {
  CoreController get _core;
  Future<bool> _restartFor(TunGrant grant);

  static final _unauthorizedHelper = Object();

  var _authorizing = false;

  TunAuthorization get _tun => ref.read(tunAuthorizationStateProvider);

  set _tun(TunAuthorization next) =>
      ref.read(tunAuthorizationStateProvider.notifier).value = next;

  /// Claims a grant as it is published: by [restart], or by a fresh restart.
  Future<SetupAdmission> _admit(CoreRestart? restart) async {
    Future<bool>? restarted;
    await requestAdmin(
      ref.read(patchClashConfigProvider).tun.enable,
      onGrant: (grant) {
        if (_admitsTun(_core.session)) {
          restart?._hold(grant);
        } else {
          restarted = _restartFor(grant);
        }
      },
    );
    if (restarted case final restarted?) {
      return Refused(SetupNeedsFreshSession(restarted));
    }
    final session = _core.session;
    if (session == null && _core.bindsSessions) {
      return const Refused(SetupWithoutSession());
    }
    return Admitted(session);
  }

  void _revokeTunGrant(TunGrant grant) {
    if (identical(grant, _tun)) {
      _tun = const TunUnasked();
    }
  }

  bool _admitsTun(DesktopCoreSession? session) {
    final grant = _tun;
    if (grant is! TunGrant || session == null) {
      return false;
    }
    final fresh = switch (grant.freshAfter) {
      null => true,
      final after => session.launchEpoch > after,
    };
    return fresh &&
        (!helperGrantsTun || session.owner == CoreProcessOwner.helper);
  }

  /// What the next launch needs the Helper for: the grant it is to use, or an
  /// installed Helper not yet asked this run. The session keeps the answer.
  Object? helperDemand() {
    if (!helperGrantsTun ||
        !_tunWanted(ref.read(patchClashConfigProvider).tun.enable)) {
      return null;
    }
    return switch (_tun) {
      final TunGrant grant => grant,
      TunDisabled() => null,
      TunUnasked() ||
      TunAsking() => helperInstalled ? _unauthorizedHelper : null,
    };
  }

  @protected
  bool get helperGrantsTun => system.hasHelperService;

  @protected
  bool get helperInstalled => system.helperServiceInstalled;

  /// A launch that needed the Helper and ran without it fails the TUN
  /// authorization, unless what it needed it for has changed since.
  void _refuseUnprivilegedTun(DesktopCoreSession? session) {
    final demand = session?.helperDemand;
    if (demand == null ||
        session!.owner == CoreProcessOwner.helper ||
        !identical(demand, helperDemand())) {
      return;
    }
    disableTunThisRun(currentAppLocalizations.tunAuthorizationFailed);
  }

  /// Every TUN switch writes here. Turning one on that this run disabled asks
  /// again, so each attempt that fails says so.
  void setTun(bool enable) {
    if (enable && _tun is TunDisabled) {
      _tun = _authorizing ? const TunAsking() : const TunUnasked();
    }
    ref
        .read(patchClashConfigProvider.notifier)
        .update((state) => state.copyWith.tun(enable: enable));
  }

  /// Failure affects only this run and leaves the saved option and switch unchanged.
  void disableTunThisRun(String message) {
    if (_tun is TunDisabled) {
      return;
    }
    _tun = const TunDisabled();
    dialogs.showBanner(message, level: BannerLevel.error);
  }

  @protected
  Future<AuthorizeCode> authorizeCore() {
    return corePrivilege.authorizeCore();
  }

  /// Android's TUN comes from VpnService or the root mode, never from the
  /// app's TUN setting, which a desktop backup can still carry there.
  @protected
  bool get tunNeedsAuthorization => system.isDesktop;

  bool _tunWanted(bool enableTun) =>
      enableTun && tunNeedsAuthorization && !ref.read(isDeveloperBuildProvider);

  @visibleForTesting
  Future<TunGrant?> requestAdmin(
    bool enableTun, {
    void Function(TunGrant grant)? onGrant,
  }) async {
    if (!_tunWanted(enableTun) || _tun is! TunUnasked) {
      return null;
    }
    _tun = const TunAsking();

    final AuthorizeCode code;
    _authorizing = true;
    try {
      code = await authorizeCore();
    } catch (_) {
      if (_tun is TunAsking) {
        _tun = const TunUnasked();
      }
      rethrow;
    } finally {
      _authorizing = false;
    }
    // A Core TUN fault or _refuseUnprivilegedTun may have disabled it meanwhile.
    if (_tun is! TunAsking) {
      return null;
    }

    switch (code) {
      case AuthorizeCode.success || AuthorizeCode.none:
        final grant = TunGrant(
          code == AuthorizeCode.success ? _core.lifecycleRevision : null,
        );
        _tun = grant;
        onGrant?.call(grant);
        return grant;
      case AuthorizeCode.error || AuthorizeCode.insecureInstallDir:
        disableTunThisRun(
          code == AuthorizeCode.insecureInstallDir
              ? currentAppLocalizations.helperInsecureDirTip
              : currentAppLocalizations.tunAuthorizationFailed,
        );
        return null;
    }
  }
}
