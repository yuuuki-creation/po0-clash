part of '../action.dart';

@Riverpod(keepAlive: true)
class RunClock extends _$RunClock {
  late final _ticker = SetupRuntimeTicker(
    onFeedChanged: (feed) =>
        ref.read(commonActionProvider.notifier).setTrafficFeed(feed),
    readRunTime: () => ref.read(runTimeProvider),
    writeRunTime: (value) => ref.read(runTimeProvider.notifier).value = value,
  );
  var _exiting = false;

  @override
  void build() {
    ref.onDispose(_ticker.stop);
    ref.listen(trafficsProvider, (_, _) => _ticker.tickWithTraffic());
    ref.listen(appVisibleProvider, (_, _) => _sync());
    ref.listen(screensSeenProvider, (_, _) => _sync());
    ref.listen(
      appSettingProvider.select((state) => state.showTrayTitle),
      (_, _) => _sync(),
    );
  }

  /// The macOS menu bar title, all a hidden window shows, needs only the samples that change it.
  TrafficFeed get _feed {
    if (_exiting || !running || !ref.read(screensSeenProvider)) {
      return TrafficFeed.off;
    }
    if (ref.read(appVisibleProvider)) {
      return TrafficFeed.everySecond;
    }
    final titled =
        system.isMacOS &&
        !ref.read(isDeveloperBuildProvider) &&
        ref.read(appSettingProvider).showTrayTitle;
    return titled ? TrafficFeed.changesOnly : TrafficFeed.off;
  }

  bool get running => _ticker.startTime != null;

  void setRunning(bool running) =>
      _ticker.setRunning(running, feed: () => _feed);

  void restoreStartTime(DateTime? value) => _ticker.restoreStartTime(value);

  /// Exit closes the window before the Core, which a title watch opened now would outlive.
  void endFeedForExit() {
    _exiting = true;
    _sync();
  }

  void _sync() => _ticker.sync(_feed);
}
