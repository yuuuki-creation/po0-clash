part of '../action.dart';

typedef TailnetPick = ({Profile profile, String? name, bool Function() valid});

mixin _SetupTailnet on _$SetupAction {
  SerialTaskScheduler get _setupScheduler;
  RunMark get _runMark;
  void applyProfileDebounce({bool silence, bool force});
  CoreController get _core;
  Future<SetupResult> _applyQueued({bool silence});

  bool _accepts(TailnetPick pick) {
    final (:profile, :name, :valid) = pick;
    final row = ref.read(currentProfileProvider);
    if (!valid() ||
        row?.id != profile.id ||
        row?.overrides.tailscaleDialerProxy !=
            profile.overrides.tailscaleDialerProxy) {
      return false;
    }
    if (name == null) return true;
    final targets = ref.read(tailnetTargetsProvider(profile.id));
    return targets.value?.contains(name) == true;
  }

  Future<void> updateTailnet(
    Object Function(Tailscale) select,
    Tailscale Function(Tailscale) edit, {
    TailnetPick? pick,
    required Future<bool> Function(
      MeshState? state,
      bool disabling,
      bool identity,
    )
    confirm,
  }) async {
    final original = ref.read(tailscaleSettingProvider);
    final proposed = edit(original);
    if (pick == null && original == proposed) return;
    final asked = _runMark;
    final session = _core.session;
    if (proposed.enable &&
        (proposed.hostname.isEmpty ||
            appliedTailnet?.hostname.isEmpty == true)) {
      try {
        await ref.read(tailnetDefaultHostnameProvider.future);
      } catch (_) {
        // An unresolved default cannot establish that the two nodes are the same.
      }
    }
    ({
      Record registration,
      MeshState? phase,
      (String, String?)? boundNode,
      bool disabling,
      bool identity,
    })?
    approved;
    while (ref.mounted) {
      final question = await _setupScheduler.run(() async {
        final run = _runMark;
        if (!ref.mounted ||
            run.request != asked.request ||
            run.confirmedStart != asked.confirmedStart ||
            _core.session != session) {
          return null;
        }
        final current = ref.read(tailscaleSettingProvider);
        final boundToNetwork =
            original.enable ||
            current.enable ||
            proposed.exitNode != original.exitNode;
        if (select(current) != select(original) ||
            boundToNetwork && current.registration != original.registration) {
          return null;
        }
        if (pick != null && !_accepts(pick)) return null;
        final next = edit(current);
        final active =
            ref.read(coreStatusProvider) == CoreStatus.connected && run.settled
            ? appliedTailnet
            : null;
        final status = active?.enable == true
            ? ref.read(tailnetStatusProvider).current
            : null;
        final via = switch (globalState.appliedConfig) {
          AppliedRunning(:final via) when pick != null => via,
          _ => null,
        };
        final evidence = (
          registration: (active?.registration, current.registration, via),
          phase: status?.state,
          boundNode: status?.localNode ?? approved?.boundNode,
          disabling: !next.enable,
          identity: (active ?? current).registration != next.registration,
        );
        if (approved != null &&
            (approved.registration != evidence.registration ||
                approved.boundNode != null &&
                    approved.boundNode != evidence.boundNode)) {
          return null;
        }
        if ((current.enable || next.enable) &&
            !_unaffected(active, next, via != pick?.name) &&
            evidence != approved) {
          return evidence;
        }
        if (pick == null) {
          ref.read(tailscaleSettingProvider.notifier).value = next;
        } else {
          final profiles = ref.read(profilesProvider.notifier);
          profiles.updateProfile(
            pick.profile.id,
            (p) => p.copyWith(
              overrides: p.overrides.copyWith(tailscaleDialerProxy: pick.name),
            ),
          );
          if (current.enable) applyProfileDebounce(silence: true);
        }
        return null;
      });
      if (question == null) return;
      if (!await confirm(
        question.phase,
        question.disabling,
        question.identity,
      )) {
        return;
      }
      approved = question;
    }
  }

  bool _unaffected(Tailscale? active, Tailscale next, bool changedPath) {
    if (_runMark.idle && ref.read(initProvider)) return true;
    if (active == null) return false;
    if (!active.enable) return true;
    if (!next.enable || changedPath) return false;
    if (active.hostname.isNotEmpty && next.hostname.isNotEmpty) {
      return active.withoutInbound == next.withoutInbound;
    }
    final name = ref.read(tailnetDefaultHostnameProvider).asData?.value;
    if (name == null || name.isEmpty) return false;
    Tailscale resolve(Tailscale s) =>
        (s.hostname.isEmpty ? s.copyWith(hostname: name) : s).withoutInbound;
    return resolve(active) == resolve(next);
  }

  Future<bool> selectTailnetExit(MeshPeer? peer) async {
    final wanted = ref.read(tailscaleSettingProvider);
    final address = peer?.addrs.firstOrNull ?? '';
    final run = _runMark.request;
    final session = _core.session;
    final node = ref.read(tailnetStatusProvider).current?.localNode;
    late final ProviderSubscription<AsyncValue<MeshStatus?>> watch;
    watch = ref.listen(tailnetStatusProvider, (_, next) {
      if (next.current?.state != MeshState.running ||
          next.current?.localNode != node) {
        watch.close();
      }
    });
    bool eligible() {
      if (watch.closed ||
          run != _runMark.request ||
          _core.session != session ||
          ref.read(tailscaleSettingProvider) != wanted ||
          !ref.read(tailnetAppliedProvider)) {
        return false;
      }
      final status = watch.read().current;
      return status != null &&
          status.state == MeshState.running &&
          (peer == null ||
              address.isNotEmpty &&
                  status.peers.any(
                    (p) =>
                        p.id == peer.id &&
                        p.online &&
                        p.exitOption &&
                        p.addrs.contains(address),
                  ));
    }

    try {
      return await _setupScheduler.run(() async {
        if (!eligible()) return false;
        final settings = ref.read(tailscaleSettingProvider.notifier);
        settings.update((current) => current.copyWith(exitNode: address));
        if (await _applyQueued(silence: true) is SetupApplied) return true;
        // A Core that never answered may have taken it.
        if (globalState.appliedConfig is! AppliedUnknown) {
          settings.update(
            (current) => current.exitNode == address
                ? current.copyWith(exitNode: wanted.exitNode)
                : current,
          );
        }
        return false;
      });
    } finally {
      watch.close();
    }
  }
}
