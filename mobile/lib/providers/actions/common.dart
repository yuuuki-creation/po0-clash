part of '../action.dart';

@Riverpod(keepAlive: true)
class CommonAction extends _$CommonAction {
  CoreController get _core => ref.read(coreHandlerProvider);
  StreamSubscription<TrafficSample>? _trafficSubscription;
  var _trafficFeed = TrafficFeed.off;

  @override
  void build() {
    ref.onDispose(() => _trafficSubscription?.cancel());
    ref.listen(coreStatusProvider, (_, _) => _syncTrafficFeed());
    ref.listen(
      appSettingProvider.select((state) => state.onlyStatisticsProxy),
      (_, _) => _syncTrafficFeed(),
    );
  }

  void toggleRunning() {
    final running = !ref.read(isStartProvider);
    if (!ref.read(isDeveloperBuildProvider) && _core.androidService != null) {
      final view = ref.read(androidServiceViewProvider);
      if (running && (!view.known || view.animation == true)) return;
      ref.read(androidServiceViewProvider.notifier).animate(running);
    }
    if (running && ref.read(coreStatusProvider) == CoreStatus.disconnected) {
      ref.read(setupActionProvider.notifier).resumeOnRestart();
      unawaited(
        globalState.safeRun(ref.read(coreActionProvider.notifier).restartCore),
      );
      return;
    }
    unawaited(
      globalState.safeRun(
        () => ref
            .read(setupActionProvider.notifier)
            .setRunning(
              running,
              initialize: running && !ref.read(initProvider),
            ),
      ),
    );
  }

  void updateSpeedStatistics() {
    ref
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(showTrayTitle: !state.showTrayTitle));
  }

  void updateMonochromeTrayIcon() {
    ref
        .read(appSettingProvider.notifier)
        .update(
          (state) =>
              state.copyWith(monochromeTrayIcon: !state.monochromeTrayIcon),
        );
  }

  void updateMode() {
    ref.read(patchClashConfigProvider.notifier).update((state) {
      final index = Mode.values.indexWhere((item) => item == state.mode);
      if (index == -1) return state;
      final nextIndex = index + 1 > Mode.values.length - 1 ? 0 : index + 1;
      return state.copyWith(mode: Mode.values[nextIndex]);
    });
  }

  /// The subscription ends with [TrafficFeed.off], so a feed nobody shows
  /// costs the Core nothing.
  void setTrafficFeed(TrafficFeed feed) {
    if (_trafficFeed == feed) {
      return;
    }
    _trafficFeed = feed;
    _syncTrafficFeed();
  }

  void _syncTrafficFeed() {
    unawaited(_trafficSubscription?.cancel());
    _trafficSubscription = null;
    if (_trafficFeed == TrafficFeed.off ||
        ref.read(coreStatusProvider) != CoreStatus.connected) {
      return;
    }
    final onlyProxy = ref.read(
      appSettingProvider.select((state) => state.onlyStatisticsProxy),
    );
    _trafficSubscription = _core.api
        .watchTraffic(
          intervalMs: 1000,
          onlyProxy: onlyProxy,
          changesOnly: _trafficFeed == TrafficFeed.changesOnly,
        )
        .listen(
          (sample) {
            ref
                .read(trafficsProvider.notifier)
                .addTraffic(trafficOf(sample.up, sample.down));
            ref.read(totalTrafficProvider.notifier).value = trafficOf(
              sample.totalUp,
              sample.totalDown,
            );
          },
          onError: (Object error) => commonPrint.log(
            'traffic feed error: ${compactError(error)}',
            logLevel: coreFailureLogLevel(error),
          ),
        );
  }
}
