import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/launch.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/plugins/app.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

class AndroidManager extends ConsumerStatefulWidget {
  final Widget child;

  const AndroidManager({super.key, required this.child});

  @override
  ConsumerState<AndroidManager> createState() => _AndroidContainerState();
}

class _AndroidContainerState extends ConsumerState<AndroidManager>
    with ServiceListener {
  @override
  void initState() {
    super.initState();
    ref.listenManual(appSettingProvider.select((state) => state.hidden), (
      prev,
      next,
    ) {
      app?.updateExcludeFromRecents(next);
    }, fireImmediately: true);
    ref.listenManual(appSettingProvider.select((state) => state.autoLaunch), (
      prev,
      next,
    ) {
      if (prev != next) {
        unawaited(autoLaunch?.updateStatus(next));
      }
    });
    ref.listenManual(loadedLocaleProvider, (prev, next) {
      if (prev != null && prev != next && !developerBuild) {
        app?.initShortcuts();
      }
    });
    ref.listenManual(sharedStateProvider, (prev, next) {
      if (prev != next) {
        debouncer.call(FunctionTag.saveSharedFile, () async {
          await preferences.saveShareState(ref.read(sharedStateProvider));
        }, duration: const Duration(seconds: 1));
        service?.syncState(next);
      }
    });
    ref.listenManual(
      appSettingProvider.select((state) => state.trafficStatistics),
      (_, next) => _setUsageRecording(next),
      fireImmediately: true,
    );
    ref.read(setupActionProvider.notifier).observeService();
    service?.addListener(this);
    app?.onPackagesChanged = _reloadPackages;
  }

  /// What a close kept is stored once the service has answered it.
  void _setUsageRecording(bool on) {
    service?.setUsageRecording(on).then(
      (_) {
        if (mounted) {
          ref.read(usageActionProvider.notifier).collect();
        }
      },
      onError: (Object error) => commonPrint.log(
        'usage recording not switched: ${compactError(error)}',
        logLevel: LogLevel.warning,
      ),
    );
  }

  /// A reload reads every installed app's label, and a round of store updates
  /// reports each app on its own.
  void _reloadPackages() {
    if (ref.read(packagesProvider).isEmpty) {
      return;
    }
    debouncer.call(FunctionTag.reloadPackages, () async {
      if (mounted) {
        await ref.read(systemActionProvider.notifier).getPackages();
      }
    }, duration: const Duration(seconds: 2));
  }

  @override
  void dispose() {
    debouncer.cancel(FunctionTag.reloadPackages);
    if (app?.onPackagesChanged == _reloadPackages) {
      app?.onPackagesChanged = null;
    }
    service?.removeListener(this);
    super.dispose();
  }

  /// An app that is away stores what has piled up when it is back.
  @override
  void onUsageKept() {
    if (ref.read(appVisibleProvider)) {
      unawaited(ref.read(usageActionProvider.notifier).storeKept());
    }
    super.onUsageKept();
  }

  @override
  Future<bool> onServiceStart() async {
    final taken = await ref
        .read(setupActionProvider.notifier)
        .takeServiceStart();
    if (taken) unawaited(app?.tip(currentAppLocalizations.startVpn));
    return taken;
  }

  @override
  void onServiceStopped(int revision, [int? control]) {
    unawaited(
      ref
          .read(setupActionProvider.notifier)
          .resetTrafficOnServiceStop(revision, control),
    );
  }

  @override
  Widget build(BuildContext context) {
    return widget.child;
  }
}
