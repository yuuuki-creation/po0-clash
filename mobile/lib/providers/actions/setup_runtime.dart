import 'dart:async';

import 'package:clock/clock.dart' show clock;
import 'package:fl_clash/enum/enum.dart';

const _trafficLapse = Duration(milliseconds: 1500);
const _closestBeats = Duration(milliseconds: 500);

int _nextRunTime(int? shown, Duration elapsed) {
  final rounded = (elapsed.inMilliseconds / 1000).round() * 1000;
  if (shown == null) {
    return rounded;
  }
  final next = shown + 1000;
  return (next - elapsed.inMilliseconds).abs() > 1000 ? rounded : next;
}

class SetupRuntimeTicker {
  SetupRuntimeTicker({
    required this.onFeedChanged,
    required this.readRunTime,
    required this.writeRunTime,
  });

  final void Function(TrafficFeed feed) onFeedChanged;
  final int? Function() readRunTime;
  final void Function(int? value) writeRunTime;

  Timer? _timer;
  DateTime? _startTime;
  DateTime? _movedAt;

  DateTime? get startTime => _startTime;

  void restoreStartTime(DateTime? value) {
    _startTime = value;
    _movedAt = null;
  }

  void setRunning(bool running, {required TrafficFeed Function() feed}) {
    stop();
    if (!running) {
      _startTime = null;
      onFeedChanged(TrafficFeed.off);
      _updateRunTime();
      return;
    }
    _startTime ??= clock.now();
    _updateRunTime();
    sync(feed());
  }

  void sync(TrafficFeed feed) {
    onFeedChanged(feed);
    if (feed != TrafficFeed.everySecond) {
      stop();
      return;
    }
    if (_timer != null) {
      return;
    }
    _tickOnItsOwn();
  }

  void _tickOnItsOwn() {
    _updateRunTime();
    _timer = Timer.periodic(
      const Duration(seconds: 1),
      (_) => _updateRunTime(),
    );
  }

  void tickWithTraffic() {
    final timer = _timer;
    if (timer == null) {
      return;
    }
    timer.cancel();
    _updateRunTime();
    _timer = Timer(_trafficLapse, _tickOnItsOwn);
  }

  void stop() {
    _timer?.cancel();
    _timer = null;
  }

  void _updateRunTime() {
    final started = _startTime;
    if (started == null) {
      _movedAt = null;
      writeRunTime(null);
      return;
    }
    final now = clock.now();
    final movedAt = _movedAt;
    // A sample landing just after the ticker's own beat is the same second.
    if (movedAt != null && now.difference(movedAt) < _closestBeats) {
      return;
    }
    _movedAt = now;
    final shown = movedAt == null ? null : readRunTime();
    writeRunTime(_nextRunTime(shown, now.difference(started)));
  }
}
