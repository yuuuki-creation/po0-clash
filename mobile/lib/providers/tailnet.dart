import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/plugins/app.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:prism_ui/banner.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';
import 'package:url_launcher/url_launcher.dart';

import 'action.dart';
import 'app.dart';
import 'config.dart';
import 'core.dart';
import 'state.dart';

part 'generated/tailnet.g.dart';

@riverpod
bool tailnetEnabled(Ref ref) {
  return ref.watch(tailscaleSettingProvider.select((state) => state.enable));
}

/// The outbounds the Core adds for the joined networks.
@riverpod
List<String> meshOutbounds(Ref ref) {
  return meshOutboundsOf(ref.watch(tailnetEnabledProvider));
}

@riverpod
List<String> ruleBaseTargets(Ref ref) {
  return [...RuleTarget.baseTargetNames, ...ref.watch(meshOutboundsProvider)];
}

@Riverpod(keepAlive: true)
Future<String> tailnetDefaultHostname(Ref ref) async {
  return defaultTailscaleHostname(await readDeviceNames());
}

extension TailnetSnapshot on AsyncValue<MeshStatus?> {
  MeshStatus? get current => isLoading || hasError ? null : value;
}

extension TailnetNode on MeshStatus {
  (String, String?) get localNode => (name, own?.id);
}

extension TailnetConfig on Tailscale {
  (String, String, bool) get registration => (controlUrl, authKey, ephemeral);
  Tailscale get withoutInbound => copyWith(inbound: const TailscaleInbound());
  Tailscale get nodeSettings => withoutInbound.copyWith(exitNode: '');
}

Tailscale? get appliedTailnet => switch (globalState.appliedConfig) {
  AppliedRunning(:final built) => built.inputs.$2.tailscale,
  _ => null,
};

@riverpod
bool tailnetApplied(Ref ref) {
  final wanted = ref.watch(
    tailscaleSettingProvider.select((s) => s.nodeSettings),
  );
  return wanted.enable && appliedTailnet?.nodeSettings == wanted;
}

@riverpod
Stream<MeshStatus?> tailnetStatus(Ref ref) {
  final settings = ref.watch(
    tailscaleSettingProvider.select((s) => s.nodeSettings),
  );
  if (!settings.enable ||
      !ref.watch(isStartProvider) ||
      ref.watch(coreStatusProvider) != CoreStatus.connected ||
      !ref.watch(tailnetAppliedProvider)) {
    return Stream.value(null);
  }
  return ref.watch(coreHandlerProvider).api.watchTailnet();
}

const _linkTimeout = Duration(seconds: 30);

@Riverpod(keepAlive: true)
class TailnetSignIn extends _$TailnetSignIn {
  @override
  bool build() => false;

  Future<void> signIn() async {
    if (state ||
        ref.read(tailnetStatusProvider).current?.state !=
            MeshState.needsLogin) {
      return;
    }
    state = true;
    final ready = Completer<String?>();
    late final ProviderSubscription<AsyncValue<MeshStatus?>> watch;
    late final Timer timeout;
    void stop() {
      timeout.cancel();
      if (watch.closed) return;
      watch.close();
      if (!ready.isCompleted) ready.complete(null);
      if (ref.mounted) state = false;
    }

    watch = ref.listen(tailnetStatusProvider, (previous, next) {
      final status = next.current;
      if (status == null || status.state != MeshState.needsLogin) {
        stop();
      } else if (!ready.isCompleted &&
          status.login is MeshLoginReady &&
          previous?.current?.loginUrl != status.loginUrl) {
        ready.complete(status.loginUrl);
      }
    });
    timeout = Timer(_linkTimeout, stop);
    final unregister = ref.onDispose(() {
      timeout.cancel();
      if (!ready.isCompleted) ready.complete(null);
    });
    try {
      await ref.read(coreHandlerProvider).api.loginTailnet();
      final url = await ready.future;
      timeout.cancel();
      if (watch.closed ||
          url == null ||
          url.isEmpty ||
          watch.read().current?.loginUrl != url) {
        return;
      }
      if (!url.startsWith(RegExp('https?://'))) {
        final l = currentAppLocalizations;
        final confirmed = await dialogs.showMessage(
          message: TextSpan(text: url),
          title: l.externalLink,
          confirmText: l.go,
        );
        if (confirmed != true ||
            !ref.mounted ||
            watch.closed ||
            watch.read().current?.loginUrl != url) {
          return;
        }
      }
      await launchUrl(Uri.parse(url));
    } catch (error) {
      if (ref.mounted && !watch.closed) {
        dialogs.showBanner(
          userFacingErrorMessage(error, currentAppLocalizations),
          level: BannerLevel.error,
        );
      }
    } finally {
      unregister();
      stop();
    }
  }
}

@Riverpod(keepAlive: true)
class TailnetExit extends _$TailnetExit {
  @override
  String? build() => null;

  Future<void> select(MeshPeer? peer) async {
    if (state != null) return;
    state = peer == null
        ? ''
        : ref.read(tailnetStatusProvider).current?.nameOf(peer) ?? peer.name;
    try {
      final applied = await ref
          .read(setupActionProvider.notifier)
          .selectTailnetExit(peer);
      if (!applied) {
        dialogs.showBanner(
          currentAppLocalizations.tailnetCheckExit,
          level: BannerLevel.warning,
        );
      }
    } catch (error) {
      dialogs.showBanner(compactError(error), level: BannerLevel.error);
    } finally {
      if (ref.mounted) state = null;
    }
  }
}

@riverpod
TailnetPhase tailnetPhase(Ref ref) {
  if (!ref.watch(tailnetEnabledProvider)) {
    return TailnetPhase.off;
  }
  if (!ref.watch(isStartProvider)) {
    return TailnetPhase.idle;
  }
  final status = ref.watch(tailnetStatusProvider);
  if (status.hasError) return TailnetPhase.failed;
  return switch (status.current?.state) {
    null || MeshState.starting || MeshState.stopped =>
      ref.watch(servicePausedProvider)
          ? TailnetPhase.suspended
          : TailnetPhase.connecting,
    MeshState.needsLogin => TailnetPhase.needsLogin,
    MeshState.needsApproval => TailnetPhase.needsApproval,
    MeshState.running => TailnetPhase.connected,
    MeshState.failed => TailnetPhase.failed,
  };
}

@riverpod
bool tailnetLive(Ref ref) {
  final phase = ref.watch(tailnetPhaseProvider);
  return phase != TailnetPhase.off &&
      phase != TailnetPhase.idle &&
      ref.watch(heldCoreStatusProvider) != CoreStatus.disconnected;
}
