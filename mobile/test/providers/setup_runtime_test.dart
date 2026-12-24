import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/providers/actions/setup_runtime.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets(
    'SetupRuntimeTicker ticks every second and stops cleanly on disable',
    (tester) async {
      int? runTime;
      final feeds = <TrafficFeed>[];
      final ticker = SetupRuntimeTicker(
        onFeedChanged: feeds.add,
        readRunTime: () => runTime,
        writeRunTime: (value) => runTime = value,
      );

      ticker.setRunning(true, feed: () => TrafficFeed.everySecond);
      expect(ticker.startTime, isNotNull);
      expect(feeds, [TrafficFeed.everySecond]);
      expect(runTime, 0);

      await tester.pump(const Duration(seconds: 1));
      expect(runTime, 1000);

      await tester.pump(const Duration(seconds: 1));
      expect(runTime, 2000);

      ticker.setRunning(false, feed: () => TrafficFeed.off);
      expect(ticker.startTime, isNull);
      expect(runTime, isNull);
      expect(feeds.last, TrafficFeed.off);

      await tester.pump(const Duration(seconds: 3));
      expect(runTime, isNull);
    },
  );

  testWidgets(
    'tickWithTraffic debounces beats within 500ms and resumes self-tick after 1500ms',
    (tester) async {
      int? runTime;
      final ticker = SetupRuntimeTicker(
        onFeedChanged: (_) {},
        readRunTime: () => runTime,
        writeRunTime: (value) => runTime = value,
      );

      ticker.setRunning(true, feed: () => TrafficFeed.everySecond);
      expect(runTime, 0);

      await tester.pump(const Duration(milliseconds: 300));
      ticker.tickWithTraffic();
      expect(runTime, 0);

      await tester.pump(const Duration(milliseconds: 700));
      ticker.tickWithTraffic();
      expect(runTime, 1000);

      await tester.pump(const Duration(milliseconds: 1400));
      expect(runTime, 1000);

      await tester.pump(const Duration(milliseconds: 100));
      expect(runTime, 2000);

      await tester.pump(const Duration(seconds: 1));
      expect(runTime, 3000);

      ticker.stop();
    },
  );

  testWidgets('restoreStartTime sets start time without starting timers', (
    tester,
  ) async {
    int? runTime;
    final feeds = <TrafficFeed>[];
    final ticker = SetupRuntimeTicker(
      onFeedChanged: feeds.add,
      readRunTime: () => runTime,
      writeRunTime: (value) => runTime = value,
    );

    final restored = DateTime(2026, 1, 1);
    ticker.restoreStartTime(restored);
    expect(ticker.startTime, restored);
    expect(feeds, isEmpty);
    expect(runTime, isNull);
  });
}
