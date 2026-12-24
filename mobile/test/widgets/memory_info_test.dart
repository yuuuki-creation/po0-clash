import 'dart:async';

import 'package:clock/clock.dart';
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/dashboard/layout.dart';
import 'package:fl_clash/views/dashboard/status_settings.dart';
import 'package:fl_clash/views/dashboard/widgets/card.dart';
import 'package:fl_clash/views/dashboard/widgets/memory_info.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';

import '../helpers/core_mocks.dart';
import '../helpers/test_app.dart';
import '../helpers/host_scaffold.dart';

void main() {
  testWidgets('MemoryInfo refreshes only while the app is resumed', (
    tester,
  ) async {
    var readCount = 0;

    Future<MemorySnapshot> readMemory() async {
      readCount++;
      return MemorySnapshot(app: readCount);
    }

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        child: MemoryInfo(memoryReader: readMemory),
        homeBuilder: (child) => HostScaffold(body: child),
      ),
    );
    await tester.pump();

    expect(readCount, 0);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();

    expect(readCount, 1);

    await tester.pump(const Duration(seconds: 29));
    expect(readCount, 1);
    await tester.pump(const Duration(seconds: 1));
    await tester.pump();

    expect(readCount, 2);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pump(const Duration(seconds: 10));

    expect(readCount, 2);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();

    expect(readCount, 3);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a desktop MemoryInfo splits the total between app and core', (
    tester,
  ) async {
    Future<MemorySnapshot> readMemory() async => const MemorySnapshot(
      app: 300 * 1024 * 1024,
      coreTotal: 100 * 1024 * 1024,
    );

    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        child: SizedBox(
          width: 300,
          height: 176,
          child: DashboardDensityScope(
            density: DashboardDensity.standard,
            scale: 1,
            child: MemoryInfo(memoryReader: readMemory),
          ),
        ),
        homeBuilder: (child) => HostScaffold(body: Center(child: child)),
      ),
    );
    await tester.pump();

    String shown(int bytes) => '${bytes.traffic.value} ${bytes.traffic.unit}';
    expect(
      find.text(shown(400 * 1024 * 1024), findRichText: true),
      findsOneWidget,
    );
    expect(find.text(shown(300 * 1024 * 1024)), findsOneWidget);
    expect(find.text(shown(100 * 1024 * 1024)), findsOneWidget);
    expect(find.byTooltip('Memory info details'), findsOneWidget);
    expect(tester.takeException(), isNull);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets(
    'desktop switches the card without polling again and keeps detail shares',
    (tester) async {
      tester.view.physicalSize = const Size(800, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      final container = _containerWith(
        coreMocks().controller,
        CoreStatus.connected,
      );
      addTearDown(container.dispose);
      var reads = 0;
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            homeBuilder: _scaffoldBody,
            child: SizedBox(
              width: 208,
              height: 152,
              child: DashboardDensityScope(
                density: DashboardDensity.compact,
                scale: 1,
                child: MemoryInfo(
                  coreInProcess: false,
                  memoryReader: () async {
                    reads++;
                    return MemorySnapshot.resolve(
                      rss: 200 << 20,
                      core: const CoreMemoryStats(rss: 56 << 20),
                      coreInProcess: false,
                    );
                  },
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pump();
      expect(find.text('App'), findsOneWidget);
      expect(find.text('Core'), findsOneWidget);
      expect(find.text('Now'), findsNothing);
      container
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(memoryTrend: true));
      await tester.pump();
      expect(_memoryGraph, findsOneWidget);
      expect(find.text('Now'), findsNothing);
      expect(find.text('256 MB', findRichText: true), findsOneWidget);
      expect(find.byType(ProportionBar), findsNothing);
      expect(reads, 1);
      await tester.pump(const Duration(seconds: 1));
      await tester.pumpAndSettle();
      expect(reads, 2);
      container
          .read(appSettingProvider.notifier)
          .update((s) => s.copyWith(memoryTrend: false));
      await tester.pump(const Duration(seconds: 28));
      expect(reads, 2);
      await tester.tap(find.byType(MemoryInfo));
      await tester.pumpAndSettle();
      final detail = find.byType(MemoryDetailSheet);
      expect(
        find.descendant(of: detail, matching: find.text('Now')),
        findsOneWidget,
      );
      final bar = tester.widget<ProportionBar>(
        find.descendant(of: detail, matching: find.byType(ProportionBar)),
      );
      expect(bar.segments.map((s) => s.value), [200 << 20, 56 << 20]);
      expect(reads, greaterThanOrEqualTo(3));
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets('a narrow card still shows separate desktop processes', (
    tester,
  ) async {
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        child: SizedBox(
          width: 380,
          child: MemoryInfo(
            coreInProcess: false,
            memoryReader: () async =>
                const MemorySnapshot(app: 300 << 20, coreTotal: 100 << 20),
          ),
        ),
        homeBuilder: (child) => HostScaffold(body: Center(child: child)),
      ),
    );
    await tester.pump();
    expect(find.text('300 MB'), findsOneWidget);
    expect(find.text('100 MB'), findsOneWidget);
    expect(find.text('App'), findsOneWidget);
    expect(find.text('Core'), findsOneWidget);
    expect(find.byTooltip('Memory info details'), findsNothing);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a poll that barely moves the split leaves the bar still', (
    tester,
  ) async {
    var app = 300 * 1024 * 1024;
    var reads = 0;
    Future<MemorySnapshot> readMemory() async {
      reads++;
      return MemorySnapshot(app: app, coreTotal: 100 * 1024 * 1024);
    }

    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        child: SizedBox(
          width: 380,
          child: MemoryInfo(memoryReader: readMemory),
        ),
        homeBuilder: (child) => HostScaffold(body: Center(child: child)),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(seconds: 29));

    app += 512 * 1024;
    await tester.pump(const Duration(seconds: 1));
    await tester.pump();
    expect(reads, 2);
    expect(tester.hasRunningAnimations, isFalse);

    app = 100 * 1024 * 1024;
    await tester.pump(const Duration(seconds: 30));
    await tester.pump();
    expect(reads, 3);
    expect(tester.hasRunningAnimations, isTrue);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('MemoryInfo ignores a request completed in the background', (
    tester,
  ) async {
    final requests = <Completer<MemorySnapshot>>[];

    Future<MemorySnapshot> readMemory() {
      final request = Completer<MemorySnapshot>();
      requests.add(request);
      return request.future;
    }

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        child: MemoryInfo(memoryReader: readMemory),
        homeBuilder: (child) => HostScaffold(body: child),
      ),
    );
    await tester.pump();

    expect(requests, hasLength(1));

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    requests.first.complete(const MemorySnapshot(app: 1));
    await tester.pump();
    await tester.pump(const Duration(seconds: 30));

    expect(requests, hasLength(1));

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();

    expect(requests, hasLength(2));

    requests.last.complete(const MemorySnapshot(app: 2));
    await tester.pump();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('MemoryInfo keeps polling after a failed read', (tester) async {
    var readCount = 0;

    Future<MemorySnapshot> readMemory() async {
      readCount++;
      if (readCount == 1) {
        throw StateError('core unavailable');
      }
      return MemorySnapshot(app: readCount);
    }

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        child: MemoryInfo(memoryReader: readMemory),
        homeBuilder: (child) => HostScaffold(body: child),
      ),
    );
    await tester.pump();

    expect(readCount, 1);
    expect(tester.takeException(), null);

    await tester.pump(const Duration(seconds: 30));
    await tester.pump();

    expect(readCount, 2);
    expect(tester.takeException(), null);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('MemoryInfo refreshes only while the page is active', (
    tester,
  ) async {
    var readCount = 0;

    Future<MemorySnapshot> readMemory() async {
      readCount++;
      return MemorySnapshot(app: readCount);
    }

    Widget buildApp({required bool isPageActive}) {
      return TestApp(
        wrapInProviderScope: true,
        child: PageActivityScope(
          isActive: isPageActive,
          child: MemoryInfo(memoryReader: readMemory),
        ),
        homeBuilder: (child) => HostScaffold(body: child),
      );
    }

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(buildApp(isPageActive: false));
    await tester.pump(const Duration(seconds: 10));

    expect(readCount, 0);

    await tester.pumpWidget(buildApp(isPageActive: true));
    await tester.pump();

    expect(readCount, 1);

    await tester.pump(const Duration(seconds: 30));
    await tester.pump();

    expect(readCount, 2);

    await tester.pumpWidget(buildApp(isPageActive: false));
    await tester.pump(const Duration(seconds: 10));

    expect(readCount, 2);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('MemoryInfo rests while a page covers it', (tester) async {
    var readCount = 0;

    Future<MemorySnapshot> readMemory() async {
      readCount++;
      return MemorySnapshot(app: readCount);
    }

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        child: MemoryInfo(memoryReader: readMemory),
        homeBuilder: (child) => HostScaffold(body: child),
      ),
    );
    await tester.pump();
    expect(readCount, 1);

    final navigator = tester.state<NavigatorState>(find.byType(Navigator));
    unawaited(
      navigator.push(HostPageRoute<void>(builder: (_) => const HostScaffold())),
    );
    await tester.pumpAndSettle();
    final covered = readCount;
    await tester.pump(const Duration(seconds: 6));

    expect(readCount, covered);

    navigator.pop();
    await tester.pump();

    expect(readCount, covered + 1);
    await tester.pumpAndSettle();

    unawaited(
      navigator.push(
        PageRouteBuilder<void>(
          opaque: false,
          pageBuilder: (_, _, _) => const SizedBox.expand(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.pump(const Duration(seconds: 6));
    expect(readCount, covered + 1);
    navigator.pop();
    await tester.pumpAndSettle();
    expect(readCount, covered + 2);

    await tester.pumpAndSettle();
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('the default reader adds Core memory while connected', (
    tester,
  ) async {
    final mocks = coreMocks();
    when(
      () => mocks.api.stats(view: StatsView.summary),
    ).thenAnswer((_) async => const CoreStats(rss: 4096));
    final container = _containerWith(mocks.controller, CoreStatus.connected);
    addTearDown(container.dispose);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(homeBuilder: _scaffoldBody, child: MemoryInfo()),
      ),
    );
    await tester.pump();
    await tester.pump();

    verify(
      () => mocks.api.stats(view: StatsView.summary),
    ).called(greaterThanOrEqualTo(1));

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets(
    'shared polls skip summaries and read diagnostics only in detail',
    (tester) async {
      final mocks = coreMocks();
      when(
        () => mocks.api.stats(view: StatsView.detail),
      ).thenAnswer((_) async => const CoreStats(rss: 10, sharedIdleBytes: 512));
      when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
      final container = _containerWith(mocks.controller, CoreStatus.connected);
      addTearDown(container.dispose);
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(
            homeBuilder: _scaffoldBody,
            child: MemoryInfo(coreInProcess: true),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.pump(const Duration(seconds: 30));
      await tester.pumpAndSettle();
      verifyNever(() => mocks.api.stats(view: StatsView.summary));
      verifyNever(() => mocks.api.stats(view: StatsView.detail));
      expect(find.byType(ProportionBar), findsNothing);
      await tester.tap(find.byType(MemoryInfo));
      await tester.pumpAndSettle();
      verify(() => mocks.api.stats(view: StatsView.detail)).called(1);
      expect(find.text('512 B'), findsOneWidget);
      await tester.tap(find.byTooltip('Release memory'));
      await tester.pump(const Duration(milliseconds: 500));
      await tester.pump();
      verify(() => mocks.api.releaseMemory()).called(1);
      verify(() => mocks.api.stats(view: StatsView.detail)).called(1);
      verifyNever(() => mocks.api.stats(view: StatsView.summary));
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets('the default reader skips Core memory while disconnected', (
    tester,
  ) async {
    final mocks = coreMocks();
    when(
      () => mocks.api.stats(view: StatsView.summary),
    ).thenAnswer((_) async => const CoreStats(rss: 4096));
    final container = _containerWith(mocks.controller, CoreStatus.disconnected);
    addTearDown(container.dispose);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(homeBuilder: _scaffoldBody, child: MemoryInfo()),
      ),
    );
    await tester.pump();
    await tester.pump();

    verifyNever(() => mocks.api.stats(view: StatsView.summary));

    await tester.pumpWidget(const SizedBox.shrink());
  });

  for (final (width, density) in [
    (358.0, DashboardDensity.mobile),
    (208.0, DashboardDensity.compact),
    (540.0, DashboardDensity.standard),
  ]) {
    testWidgets('shared RSS alone holds its geometry in $density', (
      tester,
    ) async {
      final first = Completer<MemorySnapshot>();
      var sample = first.future;
      const neighbor = Key('next card');
      final container = _containerWith(
        coreMocks().controller,
        CoreStatus.connected,
      );
      addTearDown(container.dispose);
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            locale: const Locale('zh'),
            homeBuilder: _scaffoldBody,
            child: DashboardDensityScope(
              density: density,
              scale: 1,
              child: Column(
                children: [
                  SizedBox(
                    width: width,
                    height: density.isDesktop
                        ? DashboardRowHeights(density, 1).middle
                        : null,
                    child: MemoryInfo(
                      coreInProcess: true,
                      memoryReader: () => sample,
                    ),
                  ),
                  const SizedBox(key: neighbor, width: 100, height: 32),
                ],
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final card = tester.getRect(find.byType(MemoryInfo));
      final next = tester.getRect(find.byKey(neighbor));
      void check(String reading) {
        expect(find.text(reading, findRichText: true), findsOneWidget);
        expect(find.byType(ProportionBar), findsNothing);
        for (final name in ['核心', '其他', '总计']) {
          expect(find.text(name), findsNothing);
        }
        expect(tester.getRect(find.byType(MemoryInfo)), card);
        expect(tester.getRect(find.byKey(neighbor)), next);
      }

      check('—');
      first.complete(const MemorySnapshot());
      await tester.pumpAndSettle();
      check('0 B');
      sample = Future.value(const MemorySnapshot(app: 256 << 20));
      await tester.pump(const Duration(seconds: 30));
      await tester.pumpAndSettle();
      check('256 MB');
      sample = Future.value(const MemorySnapshot(app: 128 << 20));
      container.read(coreStatusProvider.notifier).value =
          CoreStatus.disconnected;
      await tester.pumpAndSettle();
      check('128 MB');
      await tester.pumpWidget(const SizedBox.shrink());
    });
  }

  for (final (density, size) in [
    (DashboardDensity.mobile, const Size(402, 940)),
    (DashboardDensity.compact, const Size(820, 740)),
    (DashboardDensity.standard, const Size(1100, 940)),
  ]) {
    testWidgets(
      'trend uses available space on the card and in detail ($density)',
      (tester) async {
        tester.view.physicalSize = size;
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);
        final desktop = density.isDesktop;
        final container = _containerWith(
          coreMocks().controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        container.read(viewSizeProvider.notifier).value = size;
        container
            .read(appSettingProvider.notifier)
            .update((s) => s.copyWith(memoryTrend: true));
        var reads = 0;
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: DashboardDensityScope(
                density: density,
                scale: 1,
                child: SizedBox(
                  width: 380,
                  height: desktop
                      ? DashboardRowHeights(density, 1).middle
                      : null,
                  child: MemoryInfo(
                    coreInProcess: !desktop,
                    memoryReader: () async =>
                        MemorySnapshot(app: (++reads) * 100 << 20),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        await tester.pumpAndSettle();
        final card = tester.getRect(find.byType(MemoryInfo));
        await tester.pump(const Duration(seconds: 1));
        await tester.pumpAndSettle();
        final graph = tester.getRect(_memoryGraph);
        expect(tester.getRect(find.byType(MemoryInfo)), card);
        if (desktop) {
          expect(card.height, DashboardRowHeights(density, 1).middle);
        } else {
          expect(graph.height, 60);
          expect(
            card.bottom - graph.bottom,
            dashboardCardPadding(density).bottom,
          );
        }
        final labels = desktop && !density.isCompact;
        expect(find.text('Now'), labels ? findsOneWidget : findsNothing);
        expect(find.text('1s ago'), labels ? findsOneWidget : findsNothing);
        if (!labels) expect(_graphRange('1s ago'), findsOneWidget);
        expect(
          tester.renderObject(_memoryGraph),
          paints
            ..path()
            ..circle(),
        );
        await tester.tap(find.byType(MemoryInfo));
        await tester.pumpAndSettle();
        final sheet = find.byType(MemoryDetailSheet);
        final plot = find.descendant(of: sheet, matching: _memoryGraph);
        final now = find.descendant(of: sheet, matching: find.text('Now'));
        if (desktop) {
          expect(tester.getSize(plot).height + tester.getSize(now).height, 132);
        } else {
          expect(now, findsNothing);
          expect(tester.getSize(plot).height, 108);
          expect(
            find.descendant(
              of: sheet,
              matching: find.byWidgetPredicate(
                (w) =>
                    w is Semantics &&
                    (w.properties.label?.endsWith(' – Now') ?? false),
              ),
            ),
            findsOneWidget,
          );
        }
        expect(
          tester.renderObject(plot),
          paints
            ..path()
            ..circle(),
        );
        expect(reads, greaterThanOrEqualTo(3));
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );
  }

  testWidgets(
    'RSS follows stepped 1/2/3/5s cadence, rolls at 40 points and stays continuous across sleep',
    (tester) async {
      var reads = 0;
      var mb = 128;
      await tester.pumpWidget(
        TestApp(
          wrapInProviderScope: true,
          homeBuilder: _scaffoldBody,
          child: MemoryInfo(
            coreInProcess: true,
            memoryReader: () async {
              reads++;
              return MemorySnapshot(app: mb << 20);
            },
          ),
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 500));
      final graph = _memoryGraph;
      final frame = tester.getRect(graph);
      Path line() {
        Path? result;
        Offset? dot;
        double? guide;
        expect(
          tester.renderObject(graph),
          paints..everything((method, args) {
            if (method == #drawPath) result = args.first as Path;
            if (method == #drawCircle) dot = args.first as Offset;
            if (method == #drawLine) guide = (args.first as Offset).dy;
            return true;
          }),
        );
        expect(tester.getRect(graph), frame);
        expect(guide, isNotNull);
        expect(result, isNotNull);
        expect(dot, isNotNull);
        expect(guide, closeTo(dot!.dy, 0.01));
        return result!;
      }

      Future<void> advance(Duration time) async {
        await tester.pump(time);
        await tester.pump();
      }

      // First reading spans full width via auxiliary point and lights up right end.
      expect(reads, 1);
      final firstBounds = line().getBounds();
      expect(firstBounds.width, closeTo(frame.width - 16, 0.5));
      expect(firstBounds.height, 0);

      // First 10s: 1s cadence -> 11 total valid points at t=10s.
      mb = 256;
      for (var i = 1; i <= 10; i++) {
        await advance(const Duration(seconds: 1));
        expect(reads, i + 1);
      }
      await tester.pump(const Duration(milliseconds: 600));
      expect(_graphRange('10s ago'), findsOneWidget);
      final full = line().getBounds();
      expect(full.width, closeTo(frame.width - 16, 0.5));
      expect(full.height, greaterThan(0));

      // 10s..30s: 2s cadence -> 21 total valid points at t=30s.
      for (var i = 1; i <= 10; i++) {
        await advance(const Duration(seconds: 2));
        expect(reads, 11 + i);
      }
      expect(_graphRange('30s ago'), findsOneWidget);

      // 30s..60s: 3s cadence -> 31 total valid points at t=60s.
      for (var i = 1; i <= 10; i++) {
        await advance(const Duration(seconds: 3));
        expect(reads, 21 + i);
      }
      expect(_graphRange('1m ago'), findsOneWidget);

      // 60s..105s: 5s cadence -> reaches 40 valid points at t=105s (aux exits).
      for (var i = 1; i <= 9; i++) {
        await advance(const Duration(seconds: 5));
        expect(reads, 31 + i);
      }
      expect(reads, 40);
      await tester.pump(const Duration(milliseconds: 600));
      // Spike at v0 (128 MB) is still the 1st of 40 real points.
      expect(line().getBounds().height, greaterThan(0));

      // 41st valid point rolls out v0 (128 MB); all 40 points are now 256 MB.
      await advance(const Duration(seconds: 5));
      expect(reads, 41);
      await tester.pump(const Duration(milliseconds: 600));
      expect(line().getBounds().height, closeTo(0, 0.01));

      // 15-minute background stops polling and connects smoothly on resume.
      mb = 260;
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      await advance(const Duration(minutes: 15));
      expect(reads, 41);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await advance(Duration.zero);
      await tester.pump(const Duration(milliseconds: 600));
      expect(reads, 42);
      expect(line().computeMetrics().length, 1);

      // 2-hour background in the same session keeps valid display and connects smoothly.
      mb = 270;
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      await advance(const Duration(hours: 2));
      expect(reads, 42);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await advance(Duration.zero);
      await tester.pump(const Duration(milliseconds: 600));
      expect(reads, 43);
      expect(line().computeMetrics().length, 1);
      expect(_graphRange('2h ago'), findsOneWidget);
      expect(tester.binding.hasScheduledFrame, isFalse);
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  for (final brightness in Brightness.values) {
    testWidgets(
      'RSS paints empty baseline, monotone spline, bounds-safe glow and survives failure ($brightness)',
      (tester) async {
        final first = Completer<MemorySnapshot>();
        int? mb;
        var calls = 0;
        await tester.pumpWidget(
          TestApp(
            theme: ThemeData(brightness: brightness),
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: MediaQuery(
              data: const MediaQueryData(disableAnimations: true),
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async {
                  calls++;
                  if (calls == 1) return first.future;
                  if (mb == null) throw StateError('unavailable');
                  return MemorySnapshot(app: mb! << 20);
                },
              ),
            ),
          ),
        );
        await tester.pump();
        final graph = _memoryGraph;
        final size = tester.getSize(graph);
        final bounds = Rect.fromLTRB(4, 12, size.width - 12, size.height - 12);

        // Empty state: low-opacity solid baseline + coincident dashed guide, no dot.
        final emptyCircles = <double>[];
        var emptyLines = 0;
        expect(
          tester.renderObject(graph),
          paints..everything((method, args) {
            expect(method, isNot(#saveLayer));
            if (method == #drawCircle) emptyCircles.add(args[1] as double);
            if (method == #drawLine) {
              emptyLines++;
              expect(
                (args.first as Offset).dy,
                closeTo(bounds.center.dy, 0.01),
              );
            }
            return true;
          }),
        );
        expect(emptyCircles, isEmpty);
        expect(emptyLines, greaterThan(1));

        Future<void> sample(int? value) async {
          mb = value;
          await tester.pump(const Duration(seconds: 1));
          await tester.pump();
        }

        void check(double fraction) {
          final end = Offset(
            bounds.right,
            bounds.top + bounds.height * fraction,
          );
          final strokes = <Paint>[];
          final paths = <Path>[];
          final radii = <double>[];
          var guides = 0;
          expect(
            tester.renderObject(graph),
            paints..everything((method, args) {
              expect(method, isNot(#saveLayer));
              if (method == #drawLine) {
                guides++;
                expect((args.first as Offset).dy, closeTo(end.dy, 0.01));
              }
              if (method == #drawPath) {
                paths.add(args.first as Path);
                strokes.add(args.last as Paint);
              }
              if (method == #drawCircle) {
                final center = args.first as Offset;
                final r = args[1] as double;
                expect((center - end).distance, lessThan(0.01));
                expect(center.dx + r, lessThanOrEqualTo(size.width));
                expect(center.dy - r, greaterThanOrEqualTo(0));
                expect(center.dy + r, lessThanOrEqualTo(size.height));
                radii.add(r);
              }
              return true;
            }),
          );
          expect(guides, greaterThan(0));
          expect(radii, [11.0, 7.0, 3.5]);
          expect(paths, hasLength(2));
          expect(paths.first, same(paths.last));
          expect(paths.last.computeMetrics().length, 1);
          expect(strokes.last.strokeWidth, closeTo(2.2, 0.001));
          expect(strokes.last.style, PaintingStyle.stroke);
          expect(strokes.last.color.a, 1);
        }

        first.complete(const MemorySnapshot(app: 800 << 20));
        await tester.pump();
        check(0.5);
        await sample(800);
        check(0.5);
        await sample(801);
        check(0.4);
        await sample(1600);
        check(0.1);
        // Failure preserves the previous curve, dot and latest fraction.
        await sample(null);
        check(0.1);
        // Recovery smoothly connects in a single continuous contour.
        // Low bound clamps at 0 B so 0 MB sits on bounds.bottom (fraction 1.0).
        await sample(0);
        check(1.0);
        await sample(800);
        check(0.6);
        expect(tester.binding.hasScheduledFrame, isFalse);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );
  }

  for (final (long, lifecycle) in [
    (true, AppLifecycleState.paused),
    (false, AppLifecycleState.paused),
    (false, AppLifecycleState.inactive),
  ]) {
    testWidgets(
      'settings pause (${lifecycle.name}) ${long ? "keeps same-session preview" : "resumes smoothly"}',
      (tester) async {
        const size = Size(1200, 840);
        tester.view.physicalSize = size;
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);
        final container = _containerWith(
          coreMocks().controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        container.read(viewSizeProvider.notifier).value = size;
        container
            .read(appSettingProvider.notifier)
            .update((s) => s.copyWith(memoryTrend: true));
        final start = tester.binding.clock.now();
        final times = <int>[];
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: DashboardDensityScope(
                density: DashboardDensity.of(size),
                scale: 1,
                child: Column(
                  children: [
                    SizedBox(
                      width: 380,
                      height: 176,
                      child: MemoryInfo(
                        coreInProcess: false,
                        memoryReader: () async {
                          times.add(
                            tester.binding.clock
                                .now()
                                .difference(start)
                                .inSeconds,
                          );
                          return const MemorySnapshot(app: 200 << 20);
                        },
                      ),
                    ),
                    const MemorySettingsBadge(),
                  ],
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
        await tester.tap(find.byType(MemorySettingsBadge));
        await tester.pumpAndSettle();
        final sheet = find.byType(SideSheet);
        final graph = _memoryGraph;
        final preview = find.descendant(of: sheet, matching: graph);
        expect(preview, findsOneWidget);
        expect(
          find.descendant(of: sheet, matching: find.text('1s ago')),
          findsOneWidget,
        );
        tester.binding.handleAppLifecycleStateChanged(lifecycle);
        await tester.pump(
          long
              ? const Duration(hours: 2)
              : start
                    .add(const Duration(seconds: 82))
                    .difference(tester.binding.clock.now()),
        );
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pump();
        await tester.pump();
        expect(times, [0, 1]);
        expect(
          tester.renderObject(preview),
          paints
            ..path()
            ..circle(),
        );
        if (!long) {
          Navigator.of(tester.element(sheet)).pop();
          await tester.pumpAndSettle();
          expect(times.take(3).toList(), [0, 1, 82]);
          Path? line;
          expect(
            tester.renderObject(graph),
            paints..everything((method, args) {
              if (method == #drawPath) line = args.first as Path;
              return true;
            }),
          );
          expect(line!.computeMetrics().length, 1);
          await tester.pump(
            start
                .add(const Duration(seconds: 85))
                .difference(tester.binding.clock.now()),
          );
          await tester.pump();
          expect(times, [0, 1, 82, 85]);
        }
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );
  }

  for (final shared in [true, false]) {
    testWidgets('history keeps its deadlines across remounts (shared=$shared)', (
      tester,
    ) async {
      final container = _containerWith(
        coreMocks().controller,
        CoreStatus.connected,
      );
      addTearDown(container.dispose);
      container.listen(appSettingProvider, (_, _) {});
      container
          .read(appSettingProvider.notifier)
          .update((s) => s.copyWith(memoryTrend: true));
      var reads = 0;
      final slow = Completer<MemorySnapshot>();
      const sample = MemorySnapshot(app: 100);
      Future<void> mount(bool visible) async {
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: visible
                  ? MemoryInfo(
                      coreInProcess: shared,
                      memoryReader: () async {
                        reads++;
                        if (reads == 1) throw StateError('unavailable');
                        if (reads == 12) return slow.future;
                        return sample;
                      },
                    )
                  : const SizedBox.shrink(),
            ),
          ),
        );
        await tester.pump();
      }

      await mount(true);
      expect(reads, 1);
      // Initial failure retries after 1s on trend cadence.
      await tester.pump(const Duration(milliseconds: 999));
      expect(reads, 1);
      await tester.pump(const Duration(milliseconds: 1));
      expect(reads, 2);
      for (var i = 1; i <= 10; i++) {
        await tester.pump(const Duration(seconds: 1));
        expect(reads, i + 2);
      }
      // Slow 12th read at t=10s (elapsed=10s -> next due is 12s) completes late at 13s.
      await tester.pump(const Duration(seconds: 3));
      expect(reads, 12);
      slow.complete(sample);
      await tester.pump();
      await tester.pump(Duration.zero);
      await tester.pump();
      expect(reads, 13);
      expect(_graphRange('13s ago'), findsOneWidget);
      await mount(false);
      await tester.pump(const Duration(milliseconds: 500));
      await mount(true);
      expect(reads, 14);
      await tester.pump(const Duration(milliseconds: 499));
      expect(reads, 14);
      await tester.pump(const Duration(milliseconds: 1));
      expect(reads, 15);
      await mount(false);
    });
  }

  for (final slow in [true, false]) {
    testWidgets(
      'mode change preserves a ${slow ? "pending" : "covered"} trend deadline',
      (tester) async {
        final container = _containerWith(
          coreMocks().controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        void trend(bool value) => container
            .read(appSettingProvider.notifier)
            .update((s) => s.copyWith(memoryTrend: value));
        trend(true);
        var reads = 0;
        final pending = Completer<MemorySnapshot>();
        const sample = MemorySnapshot(app: 100 << 20);
        Future<void> mount(bool active) async {
          await tester.pumpWidget(
            UncontrolledProviderScope(
              container: container,
              child: TestApp(
                homeBuilder: _scaffoldBody,
                child: MediaQuery(
                  data: const MediaQueryData(disableAnimations: true),
                  child: PageActivityScope(
                    isActive: active,
                    child: MemoryInfo(
                      coreInProcess: false,
                      memoryReader: () async {
                        reads++;
                        if (reads == 2) {
                          return const MemorySnapshot(app: 200 << 20);
                        }
                        if (slow && reads == 3) return pending.future;
                        return sample;
                      },
                    ),
                  ),
                ),
              ),
            ),
          );
          await tester.pump();
        }

        await mount(true);
        await tester.pump(const Duration(seconds: 1));
        await tester.pump(const Duration(seconds: 1));
        if (!slow) await mount(false);
        trend(false);
        await tester.pump(const Duration(seconds: 4));
        if (slow) {
          pending.complete(sample);
          await tester.pump();
        } else {
          await mount(true);
        }
        trend(true);
        await tester.pump();
        final graph = _memoryGraph;
        Path? line;
        expect(
          tester.renderObject(graph),
          paints..everything((method, args) {
            if (method == #drawPath) line = args.first as Path;
            return true;
          }),
        );
        expect(line!.computeMetrics().length, 1);
        expect(
          line!.getBounds().width,
          closeTo(tester.getSize(graph).width - 16, 0.5),
        );
        expect(reads, slow ? 3 : 4);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );
  }

  testWidgets(
    'opening detail after a breakdown connects smoothly without inventing skipped ticks',
    (tester) async {
      var reads = 0;
      await tester.pumpWidget(
        TestApp(
          wrapInProviderScope: true,
          homeBuilder: _scaffoldBody,
          child: MediaQuery(
            data: const MediaQueryData(disableAnimations: true),
            child: MemoryInfo(
              coreInProcess: false,
              memoryReader: () async => MemorySnapshot(app: ++reads << 20),
            ),
          ),
        ),
      );
      await tester.pump(const Duration(seconds: 10));
      await tester.tap(find.byType(MemoryInfo));
      await tester.pumpAndSettle();
      expect(reads, 2);
      final graph = find.descendant(
        of: find.byType(MemoryDetailSheet),
        matching: _memoryGraph,
      );
      expect(
        tester.renderObject(graph),
        paints
          ..path()
          ..circle(),
      );
      // Next tick follows the 2s cadence at t=12s.
      await tester.pump(const Duration(seconds: 2));
      await tester.pump();
      expect(reads, 3);
      final width = tester.getSize(graph).width - 16;
      expect(
        tester.renderObject(graph),
        paints..everything((method, args) {
          if (method == #drawPath) {
            final path = args.first as Path;
            expect(path.computeMetrics().length, 1);
            expect(path.getBounds().width, closeTo(width, 0.5));
          }
          return true;
        }),
      );
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets('continuous failures preserve the last valid curve and dot', (
    tester,
  ) async {
    var reads = 0;
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        homeBuilder: _scaffoldBody,
        child: MemoryInfo(
          coreInProcess: true,
          memoryReader: () async {
            if (++reads > 3) throw StateError('unavailable');
            return const MemorySnapshot(app: 256 << 20);
          },
        ),
      ),
    );
    await tester.pump();
    for (var i = 1; i <= 15; i++) {
      await tester.pump(Duration(seconds: i <= 10 ? 1 : 2));
      await tester.pump();
    }
    expect(reads, 16);
    expect(
      tester.renderObject(_memoryGraph),
      paints
        ..path()
        ..circle(),
    );
    expect(find.text('256 MB', findRichText: true), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  for (final scenario in ['return', 'failed catch-up', 'new session']) {
    testWidgets('published RSS stays together on $scenario', (tester) async {
      final container = _containerWith(
        coreMocks().controller,
        CoreStatus.connected,
      );
      addTearDown(container.dispose);
      container
          .read(appSettingProvider.notifier)
          .update((s) => s.copyWith(memoryTrend: true));
      final failing = scenario == 'failed catch-up';
      if (failing) container.read(runTimeProvider.notifier).value = 1;
      final pending = Completer<MemorySnapshot>();
      final nextSession = Completer<MemorySnapshot>();
      const home = MemorySnapshot(app: 160 << 20, coreTotal: 40 << 20);
      const updated = MemorySnapshot(app: 180 << 20, coreTotal: 60 << 20);
      var reads = 0;
      var phase = 'card';
      Future<MemorySnapshot> read() async {
        reads++;
        if (reads == 1) return home;
        if (failing) {
          if (reads == 2) return pending.future;
          throw StateError('catch-up failed');
        }
        if (phase == 'card') return home;
        if (phase == 'detail') return updated;
        if (phase == 'return') {
          phase = 'next';
          return pending.future;
        }
        return nextSession.future;
      }

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            homeBuilder: _scaffoldBody,
            child: MediaQuery(
              data: const MediaQueryData(disableAnimations: true),
              child: MemoryInfo(coreInProcess: false, memoryReader: read),
            ),
          ),
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(seconds: 1));
      await tester.pump();
      final graph = _memoryGraph;
      void check(int? mb, {Finder? sheet}) {
        double? dot;
        double? guide;
        expect(
          tester.renderObject(
            sheet == null ? graph : find.descendant(of: sheet, matching: graph),
          ),
          paints..everything((method, args) {
            if (method == #drawCircle) dot = (args.first as Offset).dy;
            if (method == #drawLine) guide = (args.first as Offset).dy;
            return true;
          }),
        );
        if (dot != null) expect(guide, closeTo(dot!, 0.01));
        if (mb == null) {
          expect(guide, isNotNull);
          expect(dot, isNull);
          expect(find.text('—', findRichText: true), findsOneWidget);
        } else {
          final height = tester
              .getSize(
                sheet == null
                    ? graph
                    : find.descendant(of: sheet, matching: graph),
              )
              .height;
          expect(
            guide,
            closeTo(mb == 240 ? 12 + (height - 24) / 10 : height / 2, 0.01),
          );
          expect(
            sheet == null
                ? find.text('$mb MB', findRichText: true)
                : find.descendant(of: sheet, matching: find.text('$mb')),
            findsOneWidget,
          );
        }
      }

      check(200);
      if (failing) {
        await tester.pump(const Duration(seconds: 2));
        pending.complete(updated);
        await tester.pump();
        await tester.pump(Duration.zero);
        await tester.pump();
        expect(reads, 3);
        check(200);
        await tester.pump(const Duration(seconds: 2));
        await tester.pump();
      } else {
        phase = 'detail';
        await tester.tap(find.byType(MemoryInfo));
        await tester.pumpAndSettle();
        final sheet = find.byType(MemoryDetailSheet);
        check(240, sheet: sheet);
        phase = 'return';
        Navigator.of(tester.element(sheet)).pop();
        await tester.pumpAndSettle();
        expect(sheet, findsNothing);
        final afterReturn = reads;
        expect(afterReturn, greaterThanOrEqualTo(4));
        if (scenario == 'new session') {
          container.read(coreStatusProvider.notifier).value =
              CoreStatus.disconnected;
          await tester.pump();
          check(null);
          nextSession.complete(home);
          await tester.pumpAndSettle();
          check(200);
          pending.complete(updated);
          await tester.pumpAndSettle();
          check(200);
          await tester.pumpWidget(const SizedBox.shrink());
          return;
        }
      }
      check(240);
      container
          .read(appSettingProvider.notifier)
          .update((s) => s.copyWith(memoryTrend: false));
      await tester.pump();
      final bar = tester.widget<ProportionBar>(find.byType(ProportionBar));
      expect(bar.segments.map((s) => s.value), [180 << 20, 60 << 20]);
      if (!failing) {
        final beforePreview = reads;
        pending.completeError(StateError('return failed'));
        await tester.pumpAndSettle();
        expect(find.text('240 MB', findRichText: true), findsOneWidget);
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: const TestApp(
              homeBuilder: _scaffoldBody,
              child: MemoryStylePreview(trend: true, title: 'Trend'),
            ),
          ),
        );
        await tester.pump();
        check(240);
        expect(reads, beforePreview);
      }
      await tester.pumpWidget(const SizedBox.shrink());
    });
  }

  testWidgets('the traffic beat delays drawing but not the next tick', (
    tester,
  ) async {
    final container = _containerWith(
      coreMocks().controller,
      CoreStatus.connected,
    );
    addTearDown(container.dispose);
    container.read(runTimeProvider.notifier).value = 1;
    var reads = 0;
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(
          homeBuilder: _scaffoldBody,
          child: MemoryInfo(
            coreInProcess: true,
            memoryReader: () async =>
                MemorySnapshot(app: (200 + ++reads) << 20),
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    await tester.pump();
    expect(reads, 2);
    expect(find.text('201 MB', findRichText: true), findsOneWidget);
    await tester.pump(const Duration(milliseconds: 600));
    await tester.pump();
    expect(find.text('201 MB', findRichText: true), findsOneWidget);
    await tester.pump(const Duration(milliseconds: 1000));
    await tester.pump();
    expect(find.text('203 MB', findRichText: true), findsOneWidget);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pump(const Duration(hours: 2));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    await tester.pump();
    await tester.pump(const Duration(seconds: 2));
    expect(find.text('204 MB', findRichText: true), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  for (final action in ['detail', 'release', 'feedback', 'late release']) {
    testWidgets('$action across the deadline preserves the original cadence', (
      tester,
    ) async {
      final mocks = coreMocks();
      when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
      final container = _containerWith(mocks.controller, CoreStatus.connected);
      addTearDown(container.dispose);
      final pending = Completer<MemorySnapshot>();
      final start = tester.binding.clock.now();
      final times = <int>[];
      const sample = MemorySnapshot(app: 200 << 20);
      Future<void> at(int ms) async {
        await tester.pump(
          start
              .add(Duration(milliseconds: ms))
              .difference(tester.binding.clock.now()),
        );
        await tester.pump();
      }

      var stallNext = false;
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            homeBuilder: _scaffoldBody,
            child: MediaQuery(
              data: const MediaQueryData(disableAnimations: true),
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async {
                  final time = tester.binding.clock
                      .now()
                      .difference(start)
                      .inMilliseconds;
                  times.add(time);
                  if (stallNext) {
                    stallNext = false;
                    return pending.future;
                  }
                  return sample;
                },
              ),
            ),
          ),
        ),
      );
      await tester.pump();
      // Advance into the 2s cadence phase (t=10s) so sheet animation stays within one beat.
      for (var s = 1; s <= 10; s++) {
        await at(s * 1000);
      }
      if (action == 'detail') {
        stallNext = true;
        await at(12000);
      }
      await tester.tap(find.byType(MemoryInfo));
      await tester.pump();
      await tester.pumpAndSettle();
      if (action != 'detail') {
        final releaseAt = action == 'feedback' ? 11750 : 11200;
        await at(releaseAt);
        stallNext = action != 'feedback';
        await tester.tap(find.byTooltip('Release memory'));
        await tester.pump(const Duration(milliseconds: 500));
      }
      final late = action == 'late release';
      await at(late ? 17000 : 14000);
      if (!pending.isCompleted) pending.complete(sample);
      await tester.pump();
      await tester.pump();
      if (late) {
        await tester.pump(Duration.zero);
        await tester.pump();
        final graph = find.descendant(
          of: find.byType(MemoryDetailSheet),
          matching: find.byWidgetPredicate(
            (w) =>
                w is CustomPaint &&
                w.painter.runtimeType.toString() == '_MemoryTrend',
          ),
        );
        expect(
          tester.renderObject(graph),
          paints..everything((method, args) {
            if (method == #drawPath) {
              expect((args.first as Path).computeMetrics().length, 1);
            }
            return true;
          }),
        );
      }
      await at(late ? 18000 : 16000);
      expect(times.last, late ? 18000 : 16000);
      await tester.pumpWidget(const SizedBox.shrink());
    });
  }

  testWidgets('resume keeps same-session curve even if the first read fails', (
    tester,
  ) async {
    var failing = false;
    var reads = 0;
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        homeBuilder: _scaffoldBody,
        child: MemoryInfo(
          coreInProcess: true,
          memoryReader: () async {
            reads++;
            if (failing) throw StateError('unavailable');
            return const MemorySnapshot(app: 256 << 20);
          },
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    await tester.pump();
    expect(_graphRange('1s ago'), findsOneWidget);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pump(const Duration(hours: 2));
    failing = true;
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    await tester.pump();
    expect(
      tester.renderObject(_memoryGraph),
      paints
        ..path()
        ..circle(),
    );
    expect(find.text('256 MB', findRichText: true), findsOneWidget);
    await tester.pump(const Duration(milliseconds: 3900));
    expect(reads, 3);
    failing = false;
    await tester.pump(const Duration(milliseconds: 200));
    await tester.pump();
    expect(reads, 4);
    expect(_graphRange('2h ago'), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets(
    'detail and release share the card cadence without dropping peaks',
    (tester) async {
      final mocks = coreMocks();
      when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
      final container = _containerWith(mocks.controller, CoreStatus.connected);
      addTearDown(container.dispose);
      var reads = 0;
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            homeBuilder: _scaffoldBody,
            child: MediaQuery(
              data: const MediaQueryData(disableAnimations: true),
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async =>
                    MemorySnapshot(app: (100 + ++reads) << 20),
              ),
            ),
          ),
        ),
      );
      await tester.pump();
      // Advance into the 2s phase (t=10s) so sheet open/close stays within one beat.
      for (var i = 1; i <= 10; i++) {
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
      }
      expect(reads, 11);
      final due = tester.binding.clock.now().add(const Duration(seconds: 2));
      await tester.tap(find.byType(MemoryInfo));
      await tester.pumpAndSettle();
      expect(reads, 12);
      Finder inSheet(String label) => find.descendant(
        of: find.byType(MemoryDetailSheet),
        matching: find.text(label),
      );
      expect(inSheet('10s ago'), findsOneWidget);
      await tester.pump(const Duration(milliseconds: 100));
      await tester.tap(find.byTooltip('Release memory'));
      await tester.pump(const Duration(milliseconds: 600));
      await tester.pump();
      expect(reads, 13);
      expect(inSheet('113'), findsOneWidget);
      await tester.pump(due.difference(tester.binding.clock.now()));
      await tester.pump();
      expect(reads, 14);
      expect(inSheet('12s ago'), findsOneWidget);
      Navigator.of(tester.element(find.byType(MemoryDetailSheet))).pop();
      await tester.pumpAndSettle();
      expect(find.byType(MemoryDetailSheet), findsNothing);
      expect(_graphRange('12s ago'), findsOneWidget);
      final returned = reads;
      await tester.pump(const Duration(seconds: 2));
      await tester.pump();
      expect(reads, returned + 1);
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets('accessible legend readings keep the unit on the same line', (
    tester,
  ) async {
    final dispatcher = tester.platformDispatcher;
    dispatcher.accessibilityFeaturesTestValue = const FakeAccessibilityFeatures(
      boldText: true,
    );
    dispatcher.letterSpacingOverrideTestValue = 1;
    addTearDown(dispatcher.clearAccessibilityFeaturesTestValue);
    addTearDown(dispatcher.clearLetterSpacingOverrideTestValue);
    final first = Completer<MemorySnapshot>();
    final container = _containerWith(
      coreMocks().controller,
      CoreStatus.connected,
    );
    addTearDown(container.dispose);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(
          homeBuilder: _scaffoldBody,
          child: SizedBox(
            width: 358,
            child: Column(
              children: [
                MemoryInfo(memoryReader: () => first.future),
                const Text('Next card'),
              ],
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    final legend = find.descendant(
      of: find.byType(MemoryInfo),
      matching: find.byType(Wrap),
    );
    List<Rect> geometry() => [
      tester.getRect(legend),
      tester.getRect(find.byType(ProportionBar)),
      tester.getRect(find.byType(MemoryInfo)),
      tester.getRect(find.text('Next card')),
    ];
    final pending = geometry();
    final line = tester
        .getSize(find.descendant(of: legend, matching: find.text('—')).first)
        .height;
    const bytes = (1 << 30) - (100 << 10);
    first.complete(const MemorySnapshot(app: bytes, coreTotal: bytes));
    await tester.pumpAndSettle();
    final readings = find.text('1023.9 MB');
    expect(readings, findsNWidgets(2));
    expect(tester.getSize(readings.first).height, line);
    expect(tester.getSize(readings.last).height, line);
    expect(geometry(), pending);
    expect(tester.takeException(), isNull);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  for (final (width, density, stacked, language) in [
    (300.0, DashboardDensity.mobile, true, 'en'),
    (270.0, DashboardDensity.mobile, true, 'ru'),
    (300.0, DashboardDensity.standard, true, 'en'),
    (540.0, DashboardDensity.standard, false, 'en'),
  ]) {
    testWidgets('legend reserves space at $width in $density ($language)', (
      tester,
    ) async {
      final container = _containerWith(
        coreMocks().controller,
        CoreStatus.disconnected,
      );
      addTearDown(container.dispose);
      var next = Completer<MemorySnapshot>();
      const neighbor = Key('next card');
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            locale: Locale(language),
            homeBuilder: _scaffoldBody,
            child: DashboardDensityScope(
              density: density,
              scale: 1,
              child: Column(
                children: [
                  SizedBox(
                    width: width,
                    height: density.isDesktop
                        ? DashboardRowHeights(density, 1).middle
                        : null,
                    child: MemoryInfo(memoryReader: () => next.future),
                  ),
                  const SizedBox(key: neighbor, width: 100, height: 32),
                ],
              ),
            ),
          ),
        ),
      );
      await tester.pump();
      final l = tester.element(find.byType(MemoryInfo)).appLocalizations;
      List<Rect> geometry() => [
        tester.getRect(find.byType(MemoryInfo)),
        tester.getRect(find.byType(ProportionBar)),
        tester.getRect(find.byKey(neighbor)),
        tester.getRect(find.text(l.app)),
      ];
      final empty = geometry();
      Rect? coreRect;
      void checkPair() {
        expect(geometry(), empty);
        final app = tester.getCenter(find.text(l.app));
        final bounds = tester.getRect(find.text(l.core));
        coreRect ??= bounds;
        expect(bounds, coreRect);
        final core = bounds.center;
        expect(core.dy > app.dy, stacked);
        expect(tester.takeException(), isNull);
      }

      next.complete(const MemorySnapshot(app: 12));
      await tester.pumpAndSettle();
      expect(geometry(), empty);
      next = Completer<MemorySnapshot>();
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      await tester.pumpAndSettle();
      checkPair();
      next.complete(const MemorySnapshot(app: 0, coreTotal: 0));
      await tester.pumpAndSettle();
      checkPair();
      next = Completer<MemorySnapshot>()
        ..complete(
          const MemorySnapshot(
            app: (1 << 30) - (100 << 10),
            coreTotal: (1 << 30) - (100 << 10),
          ),
        );
      await tester.pump(const Duration(seconds: 30));
      await tester.pumpAndSettle();
      expect(find.text('1023.9 MB'), findsNWidgets(2));
      checkPair();
      next = Completer<MemorySnapshot>();
      container.read(coreStatusProvider.notifier).value =
          CoreStatus.disconnected;
      await tester.pumpAndSettle();
      expect(geometry(), empty);
      expect(find.text(l.core), findsNothing);
      await tester.pumpWidget(const SizedBox.shrink());
    });
  }

  testWidgets('a card waiting for its first sample keeps its layout', (
    tester,
  ) async {
    final first = Completer<MemorySnapshot>();
    final container = _containerWith(
      coreMocks().controller,
      CoreStatus.connected,
    );
    addTearDown(container.dispose);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(
          homeBuilder: (child) => HostScaffold(body: Center(child: child)),
          child: SizedBox(
            width: 380,
            child: MemoryInfo(memoryReader: () => first.future),
          ),
        ),
      ),
    );
    await tester.pump();
    final height = tester.getSize(find.byType(MemoryInfo)).height;
    expect(find.text('App'), findsOneWidget);
    expect(find.text('Core'), findsOneWidget);
    expect(find.byType(ProportionBar), findsOneWidget);

    first.complete(
      const MemorySnapshot(app: 300 * 1024 * 1024, coreTotal: 1024 * 1024),
    );
    await tester.pumpAndSettle();
    expect(find.text('300 MB'), findsOneWidget);
    expect(tester.getSize(find.byType(MemoryInfo)).height, height);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('a remounted card never reuses a disposed notifier', (
    tester,
  ) async {
    var readCount = 0;

    Future<MemorySnapshot> readMemory() async {
      readCount++;
      return MemorySnapshot(app: readCount);
    }

    Widget app() => TestApp(
      wrapInProviderScope: true,
      homeBuilder: _scaffoldBody,
      child: MemoryInfo(memoryReader: readMemory),
    );

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(app());
    await tester.pump();

    expect(readCount, 1);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pumpWidget(app());
    await tester.pump();
    await tester.pump(const Duration(seconds: 30));
    await tester.pump();

    expect(tester.takeException(), isNull);
    expect(readCount, greaterThan(1));

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('the detail sheet keeps reading once its card is gone', (
    tester,
  ) async {
    var readCount = 0;

    Future<MemorySnapshot> readMemory() async {
      readCount++;
      return MemorySnapshot(app: readCount);
    }

    final showCard = ValueNotifier(true);
    addTearDown(showCard.dispose);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        homeBuilder: _scaffoldBody,
        child: ValueListenableBuilder(
          valueListenable: showCard,
          builder: (_, show, _) => show
              ? MemoryInfo(memoryReader: readMemory)
              : const SizedBox.shrink(),
        ),
      ),
    );
    await tester.pump();

    await tester.tap(find.byType(MemoryInfo));
    await tester.pumpAndSettle();
    expect(find.byType(MemoryDetailSheet), findsOneWidget);

    showCard.value = false;
    await tester.pump();
    final before = readCount;
    await tester.pump(const Duration(seconds: 30));
    await tester.pump();

    expect(find.byType(MemoryInfo), findsNothing);
    expect(readCount, greaterThan(before));
    expect(tester.takeException(), isNull);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  group('MemorySnapshot.resolve', () {
    const core = CoreMemoryStats(
      rss: 4096,
      captureBytes: (used: 1000, limit: 2000),
      mainTableBytes: 500,
      sharedIdleBytes: 200,
      goBytes: 100,
      bodyBytes: (used: 300, limit: 500),
      quickJsBytes: (used: 600, limit: 700),
      jqTreeBytes: (used: 500, limit: 700),
    );

    test('adds a separate Core process on top of the app', () {
      final snapshot = MemorySnapshot.resolve(
        rss: 10000,
        core: core,
        coreInProcess: false,
      );
      expect(snapshot.app, 10000);
      expect(snapshot.coreTotal, 4096);
      expect(snapshot.total, 14096);
    });

    test('shared RSS ignores component estimates and retains diagnostics', () {
      for (final program in [null, 0, 800, 0x7fffffffffffffff]) {
        final sample = core.copyWith(
          programEstimatedBytes: program,
          providerEstimatedBytes: 1000,
          rssAnonBytes: 9000,
          recordEstimatedBytes: 300,
          cacheStorageEstimatedBytes: 400,
          cachedLeafDerBytes: 200,
          siteEstimatedBytes: 700,
          fakeIpV4: (used: 8, limit: 16),
        );
        final shared = MemorySnapshot.resolve(
          rss: 10000,
          core: sample,
          coreInProcess: true,
        );
        expect(shared.coreTotal, isNull);
        expect(shared.core, same(sample));
        expect(shared.app, 10000);
        expect(shared.total, 10000);
        final desktop = MemorySnapshot.resolve(
          rss: 10000,
          core: sample,
          coreInProcess: false,
        );
        expect(desktop.coreTotal, 4096);
        expect(desktop.total, 14096);
      }
    });

    test('a stopped Core leaves only the app', () {
      final snapshot = MemorySnapshot.resolve(
        rss: 10000,
        core: null,
        coreInProcess: false,
      );
      expect(snapshot.core, isNull);
      expect(snapshot.coreTotal, isNull);
      expect(snapshot.total, 10000);
    });

    test('a stopped in-process Core leaves RSS intact', () {
      final snapshot = MemorySnapshot.resolve(
        rss: 10000,
        core: null,
        coreInProcess: true,
      );
      expect(snapshot.coreTotal, isNull);
      expect(snapshot.app, 10000);
    });
  });

  group('memory detail sheet', () {
    const goNote =
        'The Go runtime reports this Tailscale value. The system measures memory differently.';
    const stats = CoreMemoryStats(
      rss: 4 * 1024 * 1024,
      captureBytes: (used: 2 * 1024 * 1024, limit: 8 * 1024 * 1024),
      quickJsSlots: (used: 0, limit: 4),
      mainTableBytes: 1024 * 1024,
      sharedIdleBytes: 512 * 1024,
      goBytes: 256 * 1024,
      runtime: (workers: 2, aliveTasks: 300, globalQueueDepth: 0),
    );

    Future<void> openSheet(
      WidgetTester tester, {
      required Future<MemorySnapshot> Function() reader,
      CoreMocks? mocks,
      CoreStatus status = CoreStatus.connected,
      double height = 1600,
      bool coreInProcess = false,
    }) async {
      final container = _containerWith(
        (mocks ?? coreMocks()).controller,
        status,
      );
      addTearDown(container.dispose);
      tester.view.physicalSize = Size(600, height);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            homeBuilder: _scaffoldBody,
            child: MemoryInfo(
              coreInProcess: coreInProcess,
              memoryReader: reader,
            ),
          ),
        ),
      );
      await tester.pump();
      await tester.pump();

      await tester.tap(find.byType(MemoryInfo));
      await tester.pumpAndSettle();
    }

    Finder inSheet(String text) => find.descendant(
      of: find.byType(MemoryDetailSheet),
      matching: find.text(text),
    );

    String? rowValue(WidgetTester tester, String name) {
      final item = find.ancestor(
        of: inSheet(name),
        matching: find.byType(ListItem),
      );
      if (item.evaluate().isEmpty) {
        return null;
      }
      return tester
          .widgetList<Text>(
            find.descendant(of: item.first, matching: find.byType(Text)),
          )
          .last
          .data;
    }

    void expectOverview(WidgetTester tester, int totalMb, List<int> segments) {
      expect(inSheet('Total'), findsOneWidget);
      expect(inSheet('$totalMb'), findsOneWidget);
      expect(inSheet('MB'), findsOneWidget);
      final bar = tester.widget<ProportionBar>(
        find.descendant(
          of: find.byType(MemoryDetailSheet),
          matching: find.byType(ProportionBar),
        ),
      );
      expect(bar.segments.map((part) => part.value), segments);
      expect(inSheet('App'), findsNothing);
      expect(inSheet('Core'), findsNothing);
      expect(inSheet('Other'), findsNothing);
    }

    testWidgets('tapping the card lists the Core breakdown', (tester) async {
      await openSheet(
        tester,
        height: 3000,
        reader: () async => MemorySnapshot.resolve(
          rss: 12 * 1024 * 1024,
          core: stats,
          coreInProcess: false,
        ),
      );

      expect(find.byType(MemoryDetailSheet), findsOneWidget);
      expectOverview(tester, 16, [12 * 1024 * 1024, 4 * 1024 * 1024]);
      expect(inSheet('12 MB'), findsNothing);
      expect(inSheet('4 MB'), findsNothing);
      expect(inSheet('Captures'), findsOneWidget);
      expect(inSheet('2 / 8 MB'), findsOneWidget);
      expect(inSheet('Main rule table'), findsOneWidget);
      expect(inSheet('Idle shared buffers'), findsOneWidget);
      expect(inSheet('Tailscale (including Go runtime)'), findsOneWidget);
      expect(inSheet(goNote), findsNothing);
      expect(inSheet('Global ready queue'), findsNothing);
      await tester.ensureVisible(inSheet('Diagnostics'));
      await tester.pumpAndSettle();
      await tester.tap(inSheet('Diagnostics'));
      await tester.pumpAndSettle();
      expect(inSheet(goNote), findsOneWidget);
      expect(inSheet('Global ready queue'), findsNothing);
      expect(inSheet('0 / 4'), findsOneWidget);
      expect(inSheet(_estimateDesc), findsOneWidget);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets(
      'resident size alone updates the bar without settling pending rows',
      (tester) async {
        await openSheet(
          tester,
          reader: () async => MemorySnapshot.resolve(
            rss: 12 * 1024 * 1024,
            core: const CoreMemoryStats(rss: 4 * 1024 * 1024),
            coreInProcess: false,
          ),
        );

        expectOverview(tester, 16, [12 * 1024 * 1024, 4 * 1024 * 1024]);
        expect(inSheet('Diagnostics'), findsOneWidget);
        expect(rowValue(tester, 'Idle shared buffers'), '—');
        expect(inSheet('Captures'), findsNothing);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets('a shared RSS fallback preserves the pending rows', (
      tester,
    ) async {
      await openSheet(
        tester,
        coreInProcess: true,
        reader: () async => MemorySnapshot.resolve(
          rss: 12 * 1024 * 1024,
          core: const CoreMemoryStats(rss: 12 * 1024 * 1024),
          coreInProcess: true,
        ),
      );

      expect(inSheet('12'), findsOneWidget);
      expect(inSheet('Diagnostics'), findsOneWidget);
      expect(rowValue(tester, 'Idle shared buffers'), '—');
      expect(inSheet(_estimateDesc), findsNothing);
      expect(find.byType(ProportionBar), findsNothing);
      expect(find.text('Core is not running'), findsNothing);
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets(
      'shared detail refreshes RSS independently of diagnostic bytes',
      (tester) async {
        var rss = 12;
        var measured = 1536 * 1024;
        await openSheet(
          tester,
          coreInProcess: true,
          reader: () async => MemorySnapshot.resolve(
            rss: rss << 20,
            core: CoreMemoryStats(sharedIdleBytes: measured),
            coreInProcess: true,
          ),
        );
        expect(inSheet('12'), findsOneWidget);
        expect(inSheet('1.5 MB'), findsOneWidget);
        expect(find.byType(ProportionBar), findsNothing);
        expect(find.textContaining('Other process memory'), findsNothing);
        expect(inSheet(_estimateDesc), findsNothing);
        measured = 0;
        rss = 15;
        await tester.pump(const Duration(seconds: 30));
        await tester.pump();
        expect(inSheet('15'), findsOneWidget);
        expect(inSheet('0 B'), findsOneWidget);
        expect(find.byType(ProportionBar), findsNothing);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    Future<void> setStatus(WidgetTester tester, CoreStatus status) async {
      final ctx = tester.element(find.byType(MemoryDetailSheet));
      ProviderScope.containerOf(
        ctx,
        listen: false,
      ).read(coreStatusProvider.notifier).value = status;
      await tester.pump();
    }

    testWidgets('optional detail values refresh and clear on disconnect', (
      tester,
    ) async {
      var sample = stats.copyWith(
        programEstimatedBytes: 0,
        providerCount: 0,
        fakeIpV4: (used: 1, limit: 4),
        nativeHeapInUseBytes: 56,
      );
      await openSheet(
        tester,
        height: 3000,
        coreInProcess: true,
        reader: () async => MemorySnapshot.resolve(
          rss: 12 * 1024 * 1024,
          core: sample,
          coreInProcess: true,
        ),
      );
      expect(rowValue(tester, 'Rule program (incl. table)'), '0 B');
      expect(inSheet('Main rule table'), findsNothing);
      expect(inSheet('Process memory'), findsNothing);
      await tester.tap(inSheet('Diagnostics'));
      await tester.pumpAndSettle();
      expect(rowValue(tester, 'Rule sets'), '0');
      expect(rowValue(tester, 'Fake-IP (IPv4)'), '1 / 4');
      expect(inSheet('Fake-IP (IPv6)'), findsNothing);
      expect(rowValue(tester, 'Native heap in use'), '56 B');
      sample = sample.copyWith(
        nativeHeapInUseBytes: null,
        providerCount: 2,
        programEstimatedBytes: null,
      );
      await tester.pump(const Duration(seconds: 30));
      await tester.pump();
      expect(inSheet('Process memory'), findsNothing);
      expect(rowValue(tester, 'Rule sets'), '2');
      expect(inSheet('Rule program (incl. table)'), findsNothing);
      expect(rowValue(tester, 'Main rule table'), '1 MB');
      await setStatus(tester, CoreStatus.disconnected);
      expect(inSheet('Rule sets'), findsNothing);
      expect(inSheet('Rule program (incl. table)'), findsNothing);
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('the Core status, not the sample, says whether the Core runs', (
      tester,
    ) async {
      var next = Completer<MemorySnapshot>();
      await openSheet(
        tester,
        status: CoreStatus.connecting,
        reader: () => next.future,
      );

      expect(inSheet('Starting core'), findsOneWidget);
      expect(inSheet('Core is not running'), findsNothing);
      expect(inSheet('—'), findsOneWidget);

      next.complete(const MemorySnapshot(app: 8 * 1024 * 1024));
      await tester.pumpAndSettle();
      expect(inSheet('8'), findsOneWidget);
      expect(inSheet('Starting core'), findsOneWidget);
      expect(inSheet('Core is not running'), findsNothing);

      next = Completer<MemorySnapshot>();
      await setStatus(tester, CoreStatus.connected);
      await tester.pumpAndSettle();
      expect(inSheet('Starting core'), findsNothing);
      expect(inSheet('Core is not running'), findsNothing);
      await tester.tap(inSheet('Diagnostics'));
      await tester.pumpAndSettle();
      expect(rowValue(tester, 'Connections'), '—');
      expect(rowValue(tester, 'UDP flows'), '—');

      next.complete(
        const MemorySnapshot(
          app: 8 * 1024 * 1024,
          core: CoreMemoryStats(
            sharedIdleBytes: 0,
            connections: (open: 4, udpFlows: 2, natSlots: 1),
            runtime: (workers: 1, aliveTasks: 9, globalQueueDepth: 0),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(rowValue(tester, 'Connections'), '4');
      expect(rowValue(tester, 'UDP flows'), '2');

      await setStatus(tester, CoreStatus.disconnected);
      expect(inSheet('Core is not running'), findsOneWidget);
      expect(inSheet('Connections'), findsNothing);

      next = Completer<MemorySnapshot>();
      await setStatus(tester, CoreStatus.connecting);
      next.complete(const MemorySnapshot(app: 8 * 1024 * 1024));
      await tester.pumpAndSettle();
      expect(inSheet('Starting core'), findsOneWidget);
      expect(inSheet('Core is not running'), findsNothing);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    for (final shared in [true, false]) {
      testWidgets(
        'slow detail keeps its rows through failure and reopen (shared=$shared)',
        (tester) async {
          var reads = 0;
          var next = Completer<MemorySnapshot>();
          final summary = MemorySnapshot.resolve(
            rss: 32 << 20,
            core: shared ? null : const CoreMemoryStats(rss: 4096),
            coreInProcess: shared,
          );
          final detail = MemorySnapshot.resolve(
            rss: 64 << 20,
            core: const CoreMemoryStats(
              rss: 4096,
              mainTableBytes: 1 << 20,
              sharedIdleBytes: 512 << 10,
              connections: (open: 4, udpFlows: 1, natSlots: 2),
              mainCache: (used: 5, limit: 10),
              mainCount: 28,
            ),
            coreInProcess: shared,
          );
          await openSheet(
            tester,
            coreInProcess: shared,
            reader: () async {
              reads++;
              if (reads == 1 || reads == 5) return summary;
              return next.future;
            },
          );
          expect(reads, 2);
          const rules = 'Main rule table';
          const buffers = 'Idle shared buffers';
          const rows = ['Total', rules, buffers, 'Diagnostics'];
          List<Rect> positions() => [
            for (final name in rows)
              tester.getRect(
                name == 'Total'
                    ? inSheet(name)
                    : find.ancestor(
                        of: inSheet(name),
                        matching: find.byType(ListItem),
                      ),
              ),
          ];
          for (final name in [rules, buffers]) {
            expect(rowValue(tester, name), '—', reason: name);
            final item = find.ancestor(
              of: inSheet(name),
              matching: find.byType(ListItem),
            );
            expect(tester.widget<ListItem>(item).leading, isA<GlyphIcon>());
          }
          final initial = positions();
          Future<void> frames() async {
            for (var i = 0; i < 5; i++) {
              await tester.pump(const Duration(milliseconds: 16));
              expect(positions(), initial, reason: 'frame $i');
            }
          }

          await frames();
          next.complete(detail);
          await frames();
          expect(rowValue(tester, rules), '1 MB');
          expect(rowValue(tester, buffers), '512 KB');
          next = Completer<MemorySnapshot>();
          await tester.pump(const Duration(seconds: 1));
          next.completeError(StateError('unavailable'));
          await frames();
          expect(
            inSheet('Update failed. Showing the last reading.'),
            findsOneWidget,
          );
          expect(rowValue(tester, buffers), '512 KB');
          final beforeRecover = reads;
          next = Completer<MemorySnapshot>();
          await tester.pump(const Duration(seconds: 1));
          next.complete(detail);
          await frames();
          expect(reads, beforeRecover + 1);
          final beforeClose = reads;
          Navigator.of(tester.element(find.byType(MemoryDetailSheet))).pop();
          await tester.pumpAndSettle();
          expect(reads, greaterThanOrEqualTo(beforeClose + 1));
          final beforeReopen = reads;
          next = Completer<MemorySnapshot>();
          await tester.tap(find.byType(MemoryInfo));
          await tester.pumpAndSettle();
          expect(reads, beforeReopen + 1);
          expect(rowValue(tester, rules), '1 MB');
          expect(rowValue(tester, buffers), '512 KB');
          expect(positions(), initial);
          await tester.tap(inSheet('Diagnostics'));
          await tester.pumpAndSettle();
          expect(rowValue(tester, 'Connections'), '4');
          await setStatus(tester, CoreStatus.disconnected);
          expect(inSheet(rules), findsNothing);
          await setStatus(tester, CoreStatus.connected);
          expect(rowValue(tester, buffers), '—');
          expect(rowValue(tester, 'Connections'), '—');
          await tester.pumpWidget(const SizedBox.shrink());
        },
      );
    }

    testWidgets('a first failure keeps pending rows until support is known', (
      tester,
    ) async {
      final start = tester.binding.clock.now();
      final first = Completer<MemorySnapshot>();
      var reads = 0;
      await openSheet(
        tester,
        coreInProcess: true,
        reader: () async {
          if (++reads <= 2) return first.future;
          return const MemorySnapshot(
            app: 1024,
            core: CoreMemoryStats(rss: 1024),
          );
        },
      );
      final before = tester.getTopLeft(inSheet('Diagnostics'));
      first.completeError(StateError('unavailable'));
      await tester.pump();
      await tester.pump();
      expect(inSheet('Update failed'), findsOneWidget);
      expect(rowValue(tester, 'Idle shared buffers'), '—');
      expect(tester.getTopLeft(inSheet('Diagnostics')), before);
      final retryAt = start.add(const Duration(seconds: 1));
      final wait = retryAt.difference(tester.binding.clock.now());
      if (wait > const Duration(milliseconds: 1)) {
        await tester.pump(wait - const Duration(milliseconds: 1));
        expect(reads, 2);
        await tester.pump(const Duration(milliseconds: 1));
      } else {
        await tester.pump(const Duration(seconds: 1));
      }
      await tester.pump();
      await tester.pump();
      expect(inSheet('Update failed'), findsNothing);
      expect(inSheet('Diagnostics'), findsOneWidget);
      expect(rowValue(tester, 'Idle shared buffers'), '—');
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets(
      'pending feature groups follow enabled services and the detail reply',
      (tester) async {
        final pending = Completer<MemorySnapshot>();
        final container = _containerWith(
          coreMocks().controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        container.listen(tailscaleSettingProvider, (_, _) {});
        container.listen(patchClashConfigProvider, (_, _) {});
        container
            .read(tailscaleSettingProvider.notifier)
            .update((s) => s.copyWith(enable: true));
        container
            .read(patchClashConfigProvider.notifier)
            .update((s) => s.copyWith(mitm: s.mitm.copyWith(enable: true)));
        tester.view.physicalSize = const Size(600, 3000);
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () => pending.future,
              ),
            ),
          ),
        );
        await tester.tap(find.byType(MemoryInfo));
        await tester.pumpAndSettle();
        const names = [
          'MITM body pool',
          'Captures',
          'QuickJS quota',
          'jq parse trees',
          'Main rule table',
          'Tailscale (including Go runtime)',
          'Idle shared buffers',
        ];
        for (final name in names) {
          expect(rowValue(tester, name), '—', reason: name);
        }
        await tester.tap(inSheet('Diagnostics'));
        await tester.pumpAndSettle();
        expect(inSheet(goNote), findsOneWidget);
        List<double> tops() => [
          for (final name in [...names, 'Diagnostics', goNote, 'Connections'])
            tester.getTopLeft(inSheet(name)).dy,
        ];
        final before = tops();
        pending.complete(
          MemorySnapshot(
            app: 64 << 20,
            core: stats.copyWith(
              connections: (open: 1, udpFlows: 0, natSlots: 0),
              jqSlots: (used: 1, limit: 3),
              mainCount: 2,
              mainCache: (used: 1, limit: 3),
              bodyBytes: (used: 1, limit: 8),
              quickJsBytes: (used: 1, limit: 8),
              jqTreeBytes: (used: 1, limit: 8),
            ),
          ),
        );
        await tester.pumpAndSettle();
        expect(tops(), before);
        expect(inSheet('—'), findsNothing);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets('extended summary retires absent groups before a slow reopen', (
      tester,
    ) async {
      var reads = 0;
      var phase = 'initial';
      final pending = Completer<MemorySnapshot>();
      await openSheet(
        tester,
        height: 3000,
        reader: () async {
          reads++;
          if (phase == 'initial') {
            return const MemorySnapshot(app: 100, core: stats);
          }
          if (phase == 'summary') {
            return const MemorySnapshot(
              app: 200,
              core: CoreMemoryStats(sharedIdleBytes: 12, mainTableBytes: 32),
            );
          }
          return pending.future;
        },
      );
      expect(inSheet('Captures'), findsOneWidget);
      phase = 'summary';
      Navigator.of(tester.element(find.byType(MemoryDetailSheet))).pop();
      await tester.pumpAndSettle();
      phase = 'reopen';
      final afterSummary = reads;
      await tester.tap(find.byType(MemoryInfo));
      await tester.pumpAndSettle();
      expect(reads, afterSummary + 1);
      expect(inSheet('Captures'), findsNothing);
      expect(inSheet('MITM body pool'), findsNothing);
      expect(inSheet('Tailscale (including Go runtime)'), findsNothing);
      expect(rowValue(tester, 'Idle shared buffers'), '12 B');
      pending.complete(
        const MemorySnapshot(app: 300, core: CoreMemoryStats(rss: 50)),
      );
      await tester.pump();
      await tester.pump();
      expect(rowValue(tester, 'Idle shared buffers'), '12 B');
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('a partial refresh keeps readings only for reporting groups', (
      tester,
    ) async {
      var sample = stats.copyWith(
        mainCount: 42,
        bodyBytes: (used: 1, limit: 8),
        connections: (open: 7, udpFlows: 2, natSlots: 1),
      );
      await openSheet(
        tester,
        height: 3000,
        reader: () async => MemorySnapshot(core: sample),
      );
      await tester.tap(inSheet('Diagnostics'));
      await tester.pumpAndSettle();
      sample = stats.copyWith(
        sharedIdleBytes: null,
        connections: (open: null, udpFlows: 0, natSlots: 2),
      );
      await tester.pump(const Duration(seconds: 3));
      await tester.pump();
      expect(rowValue(tester, 'Connections'), '7');
      expect(rowValue(tester, 'UDP flows'), '0');
      expect(rowValue(tester, 'MITM body pool'), '1 / 8 B');
      expect(rowValue(tester, 'Main rules'), '42');
      expect(rowValue(tester, 'Idle shared buffers'), '512 KB');
      sample = const CoreMemoryStats(sharedIdleBytes: 16);
      await tester.pump(const Duration(seconds: 3));
      await tester.pump();
      expect(inSheet('MITM body pool'), findsNothing);
      expect(inSheet('Main rules'), findsNothing);
      expect(rowValue(tester, 'Idle shared buffers'), '16 B');
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('detail rows are laid out before the detail read lands', (
      tester,
    ) async {
      final detail = Completer<MemorySnapshot>();
      var reads = 0;
      await openSheet(
        tester,
        height: 3000,
        reader: () async {
          if (++reads == 1) {
            return const MemorySnapshot(
              app: 1024,
              core: CoreMemoryStats(
                captureBytes: (used: 0, limit: 8),
                sharedIdleBytes: 0,
                mainTableBytes: 0,
              ),
            );
          }
          return detail.future;
        },
      );
      for (final name in ['Connections', 'UDP flows', 'Main DNS cache']) {
        expect(inSheet(name), findsNothing, reason: name);
      }
      await tester.tap(inSheet('Diagnostics'));
      await tester.pumpAndSettle();

      const pending = [
        'MITM body pool',
        'QuickJS quota',
        'jq parse trees',
        'Connections',
        'UDP flows',
        'Main DNS cache',
        'QuickJS slots',
        'jq slots',
        'NAT slots',
        'Main rules',
      ];
      for (final name in pending) {
        expect(rowValue(tester, name), '—', reason: name);
      }
      expect(rowValue(tester, 'Captures'), '0 / 8 B');
      expect(rowValue(tester, 'Main rule table'), '0 B');
      expect(rowValue(tester, 'Idle shared buffers'), '0 B');
      expect(inSheet('Tailscale (including Go runtime)'), findsNothing);
      expect(inSheet('TUN'), findsNothing);
      final rows = tester.widgetList(find.byType(ListItem)).length;

      detail.complete(
        const MemorySnapshot(
          app: 1024,
          core: CoreMemoryStats(
            captureBytes: (used: 0, limit: 8),
            bodyBytes: (used: 1, limit: 16),
            quickJsBytes: (used: 2, limit: 32),
            jqTreeBytes: (used: 3, limit: 64),
            quickJsSlots: (used: 0, limit: 4),
            jqSlots: (used: 1, limit: 5),
            sharedIdleBytes: 0,
            mainTableBytes: 0,
            mainCount: 0,
            mainCache: (used: 6, limit: 7),
            connections: (open: 11, udpFlows: 12, natSlots: 13),
            tun: (
              rxPackets: 12,
              rxDropped: 1,
              txErrors: 2,
              tcpAccepted: 3,
              tcpRefused: 0,
              tcpActive: 2,
              udpPackets: 4,
              udpReplies: 3,
              udpOversize: 0,
              udpSessions: 1,
              dnsHijacked: 1,
              icmpEcho: 0,
            ),
            runtime: (workers: 21, aliveTasks: 22, globalQueueDepth: 0),
          ),
        ),
      );
      await tester.pumpAndSettle();
      const filled = {
        'MITM body pool': '1 / 16 B',
        'QuickJS quota': '2 / 32 B',
        'jq parse trees': '3 / 64 B',
        'Connections': '11',
        'UDP flows': '12',
        'Main DNS cache': '6 / 7',
        'QuickJS slots': '0 / 4',
        'jq slots': '1 / 5',
        'NAT slots': '13',
        'Main rules': '0',
      };
      for (final MapEntry(key: name, value: value) in filled.entries) {
        expect(rowValue(tester, name), value, reason: name);
      }
      expect(inSheet('—'), findsNothing);
      for (final name in [
        'TUN',
        'Packets received',
        'Tokio runtime',
        'Worker threads',
        'Live tasks',
        'Global ready queue',
      ]) {
        expect(inSheet(name), findsNothing, reason: name);
      }
      expect(tester.widgetList(find.byType(ListItem)).length, rows);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('a summary implies only the rows its fields vouch for', (
      tester,
    ) async {
      await openSheet(
        tester,
        height: 3000,
        reader: () async => const MemorySnapshot(
          app: 1024,
          core: CoreMemoryStats(sharedIdleBytes: 0),
        ),
      );
      await tester.tap(inSheet('Diagnostics'));
      await tester.pumpAndSettle();

      for (final name in ['Connections', 'UDP flows', 'NAT slots']) {
        expect(rowValue(tester, name), '—', reason: name);
      }
      for (final name in [
        'MITM body pool',
        'QuickJS slots',
        'Main DNS cache',
        'Main rules',
        'Captures',
      ]) {
        expect(inSheet(name), findsNothing, reason: name);
      }

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('resident size alone cannot settle diagnostic support', (
      tester,
    ) async {
      await openSheet(
        tester,
        reader: () async =>
            const MemorySnapshot(app: 1024, core: CoreMemoryStats(rss: 1)),
      );

      expect(inSheet('Connections'), findsNothing);
      expect(inSheet('Diagnostics'), findsOneWidget);
      expect(rowValue(tester, 'Idle shared buffers'), '—');
      expect(inSheet('Core is not running'), findsNothing);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('the sheet follows later polls', (tester) async {
      var mainTableBytes = 1536 * 1024;
      await openSheet(
        tester,
        reader: () async => MemorySnapshot.resolve(
          rss: 8 * 1024 * 1024,
          core: stats.copyWith(mainTableBytes: mainTableBytes),
          coreInProcess: false,
        ),
      );

      expect(inSheet('1.5 MB'), findsOneWidget);
      expect(inSheet('3 MB'), findsNothing);

      mainTableBytes = 3 * 1024 * 1024;
      await tester.pump(const Duration(seconds: 3));
      await tester.pump();

      expect(inSheet('3 MB'), findsOneWidget);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    for (final cover in ['nested', 'sheet', 'popup']) {
      testWidgets(
        '$cover cover pauses detail and discards the pending result',
        (tester) async {
          final pending = Completer<MemorySnapshot>();
          var reads = 0;
          var stallNext = false;
          Future<MemorySnapshot> read() async {
            reads++;
            if (stallNext) {
              stallNext = false;
              return pending.future;
            }
            return const MemorySnapshot(app: 1024, core: stats);
          }

          await openSheet(tester, reader: read);
          stallNext = true;
          final beforePending = reads;
          await tester.pump(const Duration(seconds: 1));
          expect(reads, beforePending + 1);
          final ctx = tester.element(find.byType(MemoryDetailSheet));
          unawaited(
            cover == 'popup'
                ? showGeneralDialog<void>(
                    context: ctx,
                    pageBuilder: (_, _, _) => const SizedBox.expand(),
                  )
                : cover == 'nested'
                ? showNestedSheet<void>(
                    ctx,
                    builder: (_) => const SizedBox.expand(),
                  )
                : showSheet<void>(
                    context: ctx,
                    builder: (_) => const SizedBox.expand(),
                  ),
          );
          await tester.pumpAndSettle();
          pending.complete(const MemorySnapshot(app: 0));
          await tester.pump();
          await tester.pump();
          if (cover == 'popup') {
            expect(inSheet('Captures'), findsOneWidget);
          }
          await tester.pump(const Duration(seconds: 6));
          expect(reads, beforePending + 1);
          expect(inSheet('Core is not running'), findsNothing);
          if (cover == 'nested') {
            Navigator.of(ctx).pop();
          } else {
            sheetNavigatorOf(ctx).pop();
          }
          await tester.pumpAndSettle();
          expect(reads, greaterThanOrEqualTo(beforePending + 2));
          await tester.pumpWidget(const SizedBox.shrink());
        },
      );
    }

    testWidgets('zero Tailscale memory is shown and missing memory is hidden', (
      tester,
    ) async {
      int? bytes = 0;
      await openSheet(
        tester,
        reader: () async => MemorySnapshot(
          core: CoreMemoryStats(
            goBytes: bytes,
            runtime: (workers: 1, aliveTasks: 0, globalQueueDepth: 0),
          ),
        ),
      );
      expect(inSheet('Tailscale (including Go runtime)'), findsOneWidget);
      expect(inSheet('Tailscale'), findsNothing);
      expect(inSheet(goNote), findsNothing);
      await tester.tap(inSheet('Diagnostics'));
      await tester.pumpAndSettle();
      expect(inSheet(goNote), findsOneWidget);
      bytes = null;
      await tester.pump(const Duration(seconds: 30));
      await tester.pump();
      expect(inSheet('Tailscale (including Go runtime)'), findsNothing);
      expect(inSheet(goNote), findsNothing);
      expect(inSheet('Diagnostics'), findsNothing);
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('a failed first read has no previous sample or stopped state', (
      tester,
    ) async {
      await openSheet(
        tester,
        reader: () async => throw StateError('unavailable'),
      );
      expect(inSheet('Core is not running'), findsNothing);
      expect(inSheet('Update failed. Showing the last reading.'), findsNothing);
      expect(inSheet('Update failed'), findsOneWidget);
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('a failed refresh keeps the previous snapshot', (tester) async {
      var fail = false;
      await openSheet(
        tester,
        reader: () async {
          if (fail) {
            throw StateError('offline');
          }
          return const MemorySnapshot(app: 1024, core: stats);
        },
      );
      fail = true;
      await tester.pump(const Duration(seconds: 3));
      await tester.pump();
      expect(inSheet('Captures'), findsOneWidget);
      expect(
        inSheet('Update failed. Showing the last reading.'),
        findsOneWidget,
      );
      fail = false;
      await tester.pump(const Duration(seconds: 3));
      await tester.pump();
      expect(inSheet('Update failed. Showing the last reading.'), findsNothing);
      await tester.pumpWidget(const SizedBox.shrink());
    });

    List<String> captureBanners() {
      final banners = <String>[];
      final previousPrint = debugPrint;
      debugPrint = (message, {wrapWidth}) {
        if (message != null && message.startsWith('[APP] banner:')) {
          banners.add(message);
        }
      };
      addTearDown(() => debugPrint = previousPrint);
      return banners;
    }

    for (final (shared, after, expected) in [
      (true, 190, 'Observed memory decrease of 10MB'),
      (true, 210, 'Memory release requested'),
      (false, 100, 'Memory release requested'),
    ]) {
      testWidgets(
        'release during first detail read (shared $shared, $after MB)',
        (tester) async {
          final banners = captureBanners();
          final mocks = coreMocks();
          when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
          final pending = Completer<MemorySnapshot>();
          var reads = 0;
          await openSheet(
            tester,
            mocks: mocks,
            coreInProcess: shared,
            reader: () async => switch (++reads) {
              1 => const MemorySnapshot(app: 200 << 20),
              2 => pending.future,
              _ => MemorySnapshot.resolve(
                rss: after << 20,
                core: stats,
                coreInProcess: shared,
              ),
            },
          );
          expect(reads, 2);
          await tester.tap(find.byTooltip('Release memory'));
          await tester.pump(const Duration(milliseconds: 600));
          await tester.pump();
          expect(reads, 3);
          expect(banners, ['[APP] banner: $expected']);
          pending.complete(const MemorySnapshot(app: 300 << 20));
          await tester.pump();
          expect(inSheet('300'), findsNothing);
          expect(banners, hasLength(1));
          await tester.pumpWidget(const SizedBox.shrink());
        },
      );
    }

    testWidgets('release during resume ignores an expired baseline', (
      tester,
    ) async {
      final banners = captureBanners();
      final mocks = coreMocks();
      when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
      final pending = Completer<MemorySnapshot>();
      var reads = 0;
      var stallResume = false;
      var postRelease = false;
      await openSheet(
        tester,
        mocks: mocks,
        coreInProcess: true,
        reader: () async {
          reads++;
          if (stallResume) {
            stallResume = false;
            return pending.future;
          }
          return MemorySnapshot(app: (postRelease ? 190 : 200) << 20);
        },
      );
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      await tester.pump(const Duration(hours: 2));
      stallResume = true;
      final beforeResume = reads;
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pump();
      expect(reads, beforeResume + 1);
      postRelease = true;
      await tester.tap(find.byTooltip('Release memory'));
      await tester.pump(const Duration(milliseconds: 600));
      await tester.pump();
      pending.complete(const MemorySnapshot(app: 300 << 20));
      await tester.pump();
      expect(reads, beforeResume + 2);
      expect(inSheet('190'), findsOneWidget);
      expect(banners, ['[APP] banner: Memory release requested']);
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets(
      'release before the first new session sample ignores the old session',
      (tester) async {
        final banners = captureBanners();
        final mocks = coreMocks();
        when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
        final pending = Completer<MemorySnapshot>();
        var reads = 0;
        var phase = 0;
        MemorySnapshot sample(int mb) =>
            MemorySnapshot(app: mb * 1024 * 1024, core: stats);
        await openSheet(
          tester,
          mocks: mocks,
          reader: () async {
            reads++;
            if (phase == 1) {
              phase = 2;
              return pending.future;
            }
            return sample(
              phase == 0
                  ? 400
                  : phase == 2
                  ? 200
                  : 190,
            );
          },
        );
        final ctx = tester.element(find.byType(MemoryDetailSheet));
        final container = ProviderScope.containerOf(ctx, listen: false);
        tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
        container.read(coreStatusProvider.notifier).value =
            CoreStatus.disconnected;
        container.read(coreStatusProvider.notifier).value =
            CoreStatus.connected;
        await tester.pump();
        phase = 1;
        final beforeResume = reads;
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pump();
        expect(reads, beforeResume + 1);
        Future<void> release() async {
          await tester.tap(find.byTooltip('Release memory'));
          await tester.pump(const Duration(milliseconds: 500));
          await tester.pump();
        }

        await release();
        pending.complete(sample(350));
        await tester.pump();
        expect(reads, beforeResume + 2);
        expect(banners, ['[APP] banner: Memory release requested']);
        banners.clear();
        expect(inSheet('200'), findsOneWidget);
        phase = 3;
        await release();
        expect(reads, beforeResume + 3);
        expect(banners, ['[APP] banner: Observed memory decrease of 10MB']);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets('changing sessions clears the card before opening detail', (
      tester,
    ) async {
      tester.view.physicalSize = const Size(800, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      final container = _containerWith(
        coreMocks().controller,
        CoreStatus.connected,
      );
      addTearDown(container.dispose);
      final waiting = Completer<MemorySnapshot>();
      var reads = 0;
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            homeBuilder: _scaffoldBody,
            child: MemoryInfo(
              memoryReader: () async {
                if (++reads == 1) {
                  return const MemorySnapshot(
                    app: 400 * 1024 * 1024,
                    core: stats,
                    coreTotal: 4 * 1024 * 1024,
                  );
                }
                return waiting.future;
              },
            ),
          ),
        ),
      );
      await tester.pump();
      expect(find.text('400 MB'), findsOneWidget);
      container.read(coreStatusProvider.notifier).value =
          CoreStatus.disconnected;
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      await tester.pump();
      expect(find.text('400 MB'), findsNothing);
      await tester.tap(find.byType(MemoryInfo));
      await tester.pumpAndSettle();
      expect(inSheet('Captures'), findsNothing);
      expect(inSheet('Core is not running'), findsNothing);
      waiting.complete(const MemorySnapshot(app: 2, core: stats));
      await tester.pumpAndSettle();
      expect(inSheet('Captures'), findsOneWidget);
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('release discards an in-flight read across a session change', (
      tester,
    ) async {
      final banners = captureBanners();
      final releasing = Completer<void>();
      final mocks = coreMocks();
      when(() => mocks.api.releaseMemory()).thenAnswer((_) => releasing.future);
      final pending = Completer<MemorySnapshot>();
      var reads = 0;
      await openSheet(
        tester,
        mocks: mocks,
        reader: () async {
          reads++;
          if (reads == 3) {
            return pending.future;
          }
          return MemorySnapshot.resolve(
            rss: 8 * 1024 * 1024,
            core: stats,
            coreInProcess: false,
          );
        },
      );
      await tester.pump(const Duration(seconds: 3));
      expect(reads, 3);
      await tester.tap(find.byTooltip('Release memory'));
      await tester.pump();
      pending.complete(const MemorySnapshot(app: 0));
      await tester.pump();
      expect(inSheet('Captures'), findsOneWidget);
      final container = ProviderScope.containerOf(
        tester.element(find.byType(MemoryDetailSheet)),
        listen: false,
      );
      container.read(coreStatusProvider.notifier).value =
          CoreStatus.disconnected;
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      await tester.pump(const Duration(seconds: 10));
      expect(reads, 3);
      releasing.complete();
      await tester.pumpAndSettle();
      expect(reads, 4);
      expect(banners, isEmpty);
      await tester.tap(find.byTooltip('Release memory'));
      await tester.pump(const Duration(milliseconds: 600));
      await tester.pumpAndSettle();
      expect(banners, ['[APP] banner: Memory release requested']);
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets(
      'the sheet requests the detailed view and the card the summary',
      (tester) async {
        final mocks = coreMocks();
        when(
          () => mocks.api.stats(view: StatsView.summary),
        ).thenAnswer((_) async => const CoreStats(rss: 10));
        when(
          () => mocks.api.stats(view: StatsView.detail),
        ).thenAnswer((_) async => const CoreStats(rss: 20, sharedIdleBytes: 5));
        final container = _containerWith(
          mocks.controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: const TestApp(
              homeBuilder: _scaffoldBody,
              child: SizedBox(
                width: 320,
                height: 176,
                child: DashboardDensityScope(
                  density: DashboardDensity.standard,
                  scale: 1,
                  child: MemoryInfo(),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        verify(() => mocks.api.stats(view: StatsView.summary)).called(1);
        verifyNever(() => mocks.api.stats(view: StatsView.detail));
        verifyNever(() => mocks.api.stats());
        await tester.tap(find.byType(MemoryInfo));
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 500));
        expect(find.byType(MemoryDetailSheet), findsOneWidget);
        verify(() => mocks.api.stats(view: StatsView.detail)).called(1);
        await tester.pump(const Duration(milliseconds: 400));
        verifyNever(() => mocks.api.stats(view: StatsView.detail));
        await tester.pump(const Duration(milliseconds: 200));
        await tester.pump();
        verifyNever(() => mocks.api.stats(view: StatsView.summary));
        verifyNever(() => mocks.api.stats());
        verify(() => mocks.api.stats(view: StatsView.detail)).called(1);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'a resident-only detail read preserves the summary\'s pending rows',
      (tester) async {
        final mocks = coreMocks();
        final detail = Completer<CoreStats>();
        when(() => mocks.api.stats(view: StatsView.summary)).thenAnswer(
          (_) async => const CoreStats(
            rss: 10,
            sharedIdleBytes: 0,
            captureBytes: (used: 0, limit: 8),
            mainTableBytes: 0,
          ),
        );
        when(
          () => mocks.api.stats(view: StatsView.detail),
        ).thenAnswer((_) => detail.future);
        final container = _containerWith(
          mocks.controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        tester.view.physicalSize = const Size(800, 3000);
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.resetPhysicalSize);
        addTearDown(tester.view.resetDevicePixelRatio);
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: const TestApp(
              homeBuilder: _scaffoldBody,
              child: MemoryInfo(),
            ),
          ),
        );
        await tester.pump();
        await tester.pump();
        await tester.tap(find.byType(MemoryInfo));
        await tester.pumpAndSettle();

        await tester.tap(inSheet('Diagnostics'));
        await tester.pumpAndSettle();
        for (final name in [
          'Connections',
          'MITM body pool',
          'Main DNS cache',
        ]) {
          expect(inSheet(name), findsOneWidget, reason: name);
        }
        expect(inSheet('Diagnostics'), findsOneWidget);

        detail.complete(const CoreStats(rss: 20));
        await tester.pump();
        await tester.pump();

        for (final name in [
          'Connections',
          'MITM body pool',
          'Main DNS cache',
          'Captures',
          'Diagnostics',
        ]) {
          expect(inSheet(name), findsOneWidget, reason: name);
        }
        expect(rowValue(tester, 'Connections'), '—');
        verify(() => mocks.api.stats(view: StatsView.detail)).called(1);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets('the release action asks the Core to collect', (tester) async {
      final mocks = coreMocks();
      when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
      var reads = 0;
      await openSheet(
        tester,
        reader: () async => MemorySnapshot(app: ++reads * 1024),
        mocks: mocks,
      );
      final beforeRelease = reads;
      expect(beforeRelease, greaterThanOrEqualTo(2));

      await tester.tap(find.byTooltip('Release memory'));
      await tester.pump();

      verify(() => mocks.api.releaseMemory()).called(1);
      expect(find.byType(ActivityIndicator), findsOneWidget);

      await tester.pump(const Duration(milliseconds: 600));
      await tester.pump();

      expect(find.byType(ActivityIndicator), findsNothing);
      expect(reads, beforeRelease + 1);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    test(
      'MemorySnapshot compares by value and hashes equal snapshots alike',
      () {
        MemorySnapshot make(int app) => MemorySnapshot(
          app: app,
          coreTotal: 50,
          core: const CoreMemoryStats(rss: 50, mainTableBytes: 20),
        );
        final a = make(100);
        final b = make(100);
        final c = make(101);

        expect(identical(a, b), isFalse);
        expect(a, b);
        expect(a.hashCode, b.hashCode);
        expect(a, isNot(c));
      },
    );

    testWidgets(
      'identical memory polls rebuild neither MemoryInfo summary nor detail sheet',
      (tester) async {
        var reads = 0;
        Future<MemorySnapshot> readMemory() async {
          reads++;
          return MemorySnapshot.resolve(
            rss: 300 * 1024 * 1024,
            core: const CoreMemoryStats(rss: 100 * 1024 * 1024),
            coreInProcess: false,
          );
        }

        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: SizedBox(
              width: 380,
              child: MemoryInfo(memoryReader: readMemory),
            ),
          ),
        );
        await tester.pump();
        await tester.pump();
        expect(reads, 1);

        var summaryRebuilds = 0;
        final previous = debugOnRebuildDirtyWidget;
        debugOnRebuildDirtyWidget = (element, _) {
          if (element.widget.runtimeType.toString() == '_MemorySummary') {
            summaryRebuilds++;
          }
        };
        addTearDown(() => debugOnRebuildDirtyWidget = previous);

        await tester.pump(const Duration(seconds: 30));
        await tester.pump();
        await tester.pump(const Duration(seconds: 30));
        await tester.pump();

        expect(reads, 3);
        expect(summaryRebuilds, 0);

        debugOnRebuildDirtyWidget = previous;
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.pump();

        var sheetReads = 0;
        await openSheet(
          tester,
          reader: () async {
            sheetReads++;
            return MemorySnapshot.resolve(
              rss: 8 * 1024 * 1024,
              core: stats,
              coreInProcess: false,
            );
          },
        );
        final initialReads = sheetReads;

        var sheetRebuilds = 0;
        debugOnRebuildDirtyWidget = (element, _) {
          if (element.widget is MemoryDetailSheet) {
            sheetRebuilds++;
          }
        };

        await tester.pump(const Duration(seconds: 30));
        await tester.pump();
        await tester.pump(const Duration(seconds: 30));
        await tester.pump();

        expect(sheetReads, greaterThan(initialReads));
        expect(sheetRebuilds, 0);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );
  });

  group('memory trend redesign', () {
    Path? paintedPath(WidgetTester tester, Finder finder) {
      Path? path;
      expect(
        tester.renderObject(finder),
        paints..everything((method, args) {
          expect(method, isNot(#saveLayer));
          if (method == #drawPath) path = args.first as Path;
          return true;
        }),
      );
      return path;
    }

    List<(Offset, double)> paintedCircles(WidgetTester tester, Finder finder) {
      final circles = <(Offset, double)>[];
      expect(
        tester.renderObject(finder),
        paints..everything((method, args) {
          if (method == #drawCircle) {
            circles.add((args[0] as Offset, args[1] as double));
          }
          return true;
        }),
      );
      return circles;
    }

    List<({int id, double nx, double bytes})> framePoints(
      WidgetTester tester,
      Finder graph,
    ) {
      final painter = tester.widget<CustomPaint>(graph).painter as dynamic;
      final raw = painter.animator.frame().points as List;
      return [
        for (final p in raw)
          (id: p.id as int, nx: p.nx as double, bytes: p.bytes as double),
      ];
    }

    ({double low, double high}) frameRange(WidgetTester tester, Finder graph) {
      final painter = tester.widget<CustomPaint>(graph).painter as dynamic;
      final frame = painter.animator.frame();
      return (low: frame.low as double, high: frame.high as double);
    }

    int framePointCount(WidgetTester tester, Finder graph) =>
        framePoints(tester, graph).length;

    Offset pathEndPoint(Path path) {
      final metric = path.computeMetrics().single;
      return metric.getTangentForOffset(metric.length)!.position;
    }

    double sampleYAtX(Path path, double targetX) {
      final metric = path.computeMetrics().single;
      var lo = 0.0;
      var hi = metric.length;
      for (var i = 0; i < 24; i++) {
        final mid = (lo + hi) / 2;
        final x = metric.getTangentForOffset(mid)!.position.dx;
        if (x < targetX) {
          lo = mid;
        } else {
          hi = mid;
        }
      }
      return metric.getTangentForOffset((lo + hi) / 2)!.position.dy;
    }

    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.paused,
    ]) {
      testWidgets(
        'short ${state.name} switch preserves peak without swallowing or breaking',
        (tester) async {
          final start = tester.binding.clock.now();
          final times = <int>[];
          Future<MemorySnapshot> read() async {
            final ms = tester.binding.clock
                .now()
                .difference(start)
                .inMilliseconds;
            times.add(ms);
            final mb = switch (ms) {
              0 => 150,
              1000 => 160,
              2000 => 280,
              2600 => 165,
              _ => 162,
            };
            return MemorySnapshot(app: mb << 20);
          }

          await tester.pumpWidget(
            TestApp(
              wrapInProviderScope: true,
              homeBuilder: _scaffoldBody,
              child: SizedBox(
                width: 360,
                child: MemoryInfo(coreInProcess: true, memoryReader: read),
              ),
            ),
          );
          await tester.pump();
          await tester.pump(const Duration(seconds: 1));
          await tester.pump();
          await tester.pump(const Duration(seconds: 1));
          await tester.pump();
          expect(times, [0, 1000, 2000]);

          // Short switch 2.3s -> 2.6s (before 3.0s due beat).
          await tester.pump(const Duration(milliseconds: 300));
          tester.binding.handleAppLifecycleStateChanged(state);
          await tester.pump(const Duration(milliseconds: 300));
          expect(times, [0, 1000, 2000]);
          tester.binding.handleAppLifecycleStateChanged(
            AppLifecycleState.resumed,
          );
          await tester.pump();
          await tester.pump();
          expect(times, [0, 1000, 2000, 2600]);

          // Intermediate 200ms frame during recovery preserves 280 MB peak & continuity.
          await tester.pump(const Duration(milliseconds: 200));
          final size = tester.getSize(_memoryGraph);
          final bounds = Rect.fromLTRB(
            4,
            12,
            size.width - 12,
            size.height - 12,
          );
          final expectedTop = bounds.top + bounds.height * 0.1;
          final midPath = paintedPath(tester, _memoryGraph)!;
          expect(midPath.computeMetrics().length, 1);
          expect(midPath.getBounds().top, closeTo(expectedTop, 0.8));
          expect(
            paintedCircles(tester, _memoryGraph).last.$1.dy,
            greaterThan(bounds.center.dy + bounds.height * 0.15),
          );

          // Next scheduled beat remains locked at 3.0s.
          await tester.pump(const Duration(milliseconds: 200));
          await tester.pump();
          expect(times, [0, 1000, 2000, 2600, 3000]);
          await tester.pump(const Duration(milliseconds: 600));

          final path = paintedPath(tester, _memoryGraph)!;
          expect(path.computeMetrics().length, 1);
          expect(path.getBounds().top, closeTo(expectedTop, 0.5));
          final latestY = paintedCircles(tester, _memoryGraph).last.$1.dy;
          expect(latestY, greaterThan(bounds.center.dy + bounds.height * 0.2));
          await tester.pumpWidget(const SizedBox.shrink());
        },
      );
    }

    testWidgets(
      'long background and failure connect continuously with actual >1h span',
      (tester) async {
        var failing = false;
        var mb = 150;
        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: SizedBox(
              width: 360,
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async {
                  if (failing) throw StateError('offline');
                  return MemorySnapshot(app: mb << 20);
                },
              ),
            ),
          ),
        );
        await tester.pump();
        mb = 280;
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 500));

        // 2-hour background pause in same session; first recovery read fails.
        tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
        await tester.pump(const Duration(hours: 2));
        failing = true;
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pump();
        await tester.pump();
        expect(find.text('280 MB', findRichText: true), findsOneWidget);
        expect(paintedCircles(tester, _memoryGraph).length, 3);

        // Next scheduled beat succeeds with 190 MB: smooth continuous connection.
        failing = false;
        mb = 190;
        await tester.pump(const Duration(seconds: 4));
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 200));
        final size = tester.getSize(_memoryGraph);
        final bounds = Rect.fromLTRB(4, 12, size.width - 12, size.height - 12);
        final midPath = paintedPath(tester, _memoryGraph)!;
        final midDot = paintedCircles(tester, _memoryGraph).last.$1;
        final midEnd = pathEndPoint(midPath);
        expect(midPath.computeMetrics().length, 1);
        expect(midEnd.dx, closeTo(midDot.dx, 0.2));
        expect(midEnd.dy, closeTo(midDot.dy, 0.2));
        expect(
          midPath.getBounds().top,
          closeTo(bounds.top + bounds.height * 0.1, 0.8),
        );

        await tester.pump(const Duration(milliseconds: 400));
        final settled = paintedPath(tester, _memoryGraph)!;
        final settledDot = paintedCircles(tester, _memoryGraph).last.$1;
        final settledEnd = pathEndPoint(settled);
        expect(settled.computeMetrics().length, 1);
        expect(settledEnd.dx, closeTo(settledDot.dx, 0.2));
        expect(settledEnd.dy, closeTo(settledDot.dy, 0.2));
        expect(_graphRange('2h ago'), findsOneWidget);
        expect(settledDot.dy, greaterThan(bounds.center.dy));
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'connecting and startup failure keep app-only peak; real core session enter/exit resets',
      (tester) async {
        final container = _containerWith(
          coreMocks().controller,
          CoreStatus.disconnected,
        );
        addTearDown(container.dispose);
        var mb = 150;
        var reads = 0;
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: MediaQuery(
                data: const MediaQueryData(disableAnimations: true),
                child: SizedBox(
                  width: 360,
                  child: MemoryInfo(
                    coreInProcess: true,
                    memoryReader: () async {
                      reads++;
                      return MemorySnapshot(app: mb << 20);
                    },
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        mb = 280;
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
        mb = 160;
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
        expect(reads, 3);
        expect(find.text('160 MB', findRichText: true), findsOneWidget);
        expect(
          paintedPath(tester, _memoryGraph)!.getBounds().height,
          greaterThan(10),
        );

        // disconnected -> connecting -> disconnected (failed start) keeps app-only peak.
        container.read(coreStatusProvider.notifier).value =
            CoreStatus.connecting;
        await tester.pump();
        await tester.pump();
        expect(reads, 3);
        expect(
          paintedPath(tester, _memoryGraph)!.getBounds().height,
          greaterThan(10),
        );

        container.read(coreStatusProvider.notifier).value =
            CoreStatus.disconnected;
        await tester.pump();
        await tester.pump();
        expect(reads, 3);
        expect(
          paintedPath(tester, _memoryGraph)!.getBounds().height,
          greaterThan(10),
        );

        // Real core session enters (connected) -> resets cleanly.
        mb = 120;
        container.read(coreStatusProvider.notifier).value =
            CoreStatus.connected;
        await tester.pump();
        await tester.pump();
        expect(reads, 4);
        expect(find.text('120 MB', findRichText: true), findsOneWidget);
        expect(
          paintedPath(tester, _memoryGraph)!.getBounds().height,
          lessThan(0.5),
        );

        // Real core session exits (connected -> disconnected) -> resets cleanly.
        mb = 140;
        container.read(coreStatusProvider.notifier).value =
            CoreStatus.disconnected;
        await tester.pump();
        await tester.pump();
        expect(reads, 5);
        expect(find.text('140 MB', findRichText: true), findsOneWidget);
        expect(
          paintedPath(tester, _memoryGraph)!.getBounds().height,
          lessThan(0.5),
        );
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'session change resets chart and drops stale in-flight async reads',
      (tester) async {
        final container = _containerWith(
          coreMocks().controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        final stale = Completer<MemorySnapshot>();
        final fresh = Completer<MemorySnapshot>();
        var call = 0;
        Future<MemorySnapshot> read() {
          call++;
          if (call == 1) {
            return Future.value(const MemorySnapshot(app: 260 << 20));
          }
          if (call == 2) return stale.future;
          return fresh.future;
        }

        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: MediaQuery(
                data: const MediaQueryData(disableAnimations: true),
                child: SizedBox(
                  width: 360,
                  child: MemoryInfo(coreInProcess: true, memoryReader: read),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        expect(find.text('260 MB', findRichText: true), findsOneWidget);

        // Start an in-flight read under the connected session.
        await tester.pump(const Duration(seconds: 1));
        expect(call, 2);

        // End core session before the in-flight read resolves.
        container.read(coreStatusProvider.notifier).value =
            CoreStatus.disconnected;
        await tester.pump();
        await tester.pump();
        expect(call, 3);
        expect(find.text('—', findRichText: true), findsOneWidget);
        expect(paintedCircles(tester, _memoryGraph), isEmpty);

        // Completing the stale read must NOT pollute the new session.
        stale.complete(const MemorySnapshot(app: 999 << 20));
        await tester.pump();
        await tester.pump();
        expect(find.text('999 MB', findRichText: true), findsNothing);
        expect(find.text('—', findRichText: true), findsOneWidget);
        expect(paintedCircles(tester, _memoryGraph), isEmpty);

        // Completing the new session's read immediately lights up the dot.
        fresh.complete(const MemorySnapshot(app: 120 << 20));
        await tester.pump();
        await tester.pump();
        expect(find.text('120 MB', findRichText: true), findsOneWidget);
        expect(paintedCircles(tester, _memoryGraph).length, 3);
        final card = tester.state(find.byType(MemoryInfo)) as dynamic;
        expect((card.history.archive as Iterable).single.bytes, 120 << 20);
        expect(framePoints(tester, _memoryGraph).map((p) => p.bytes), [
          120 << 20,
          120 << 20,
        ]);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'queued delayed publish on card and detail drops stale reading across session change',
      (tester) async {
        const staleStats = CoreMemoryStats(
          rss: 4 << 20,
          mainTableBytes: 77 << 20,
        );
        const freshStats = CoreMemoryStats(
          rss: 4 << 20,
          mainTableBytes: 4 << 20,
        );

        // 1. Home card: TrafficBeatMixin.showOnBeat queues stale publish (77 MB),
        // then detail opens on a new session (4 MB) before showOnBeat flushes.
        final cardContainer = _containerWith(
          coreMocks().controller,
          CoreStatus.connected,
        );
        addTearDown(cardContainer.dispose);
        cardContainer.read(runTimeProvider.notifier).value = 1000;
        var cardCall = 0;
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: cardContainer,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: MediaQuery(
                data: const MediaQueryData(disableAnimations: true),
                child: SizedBox(
                  width: 360,
                  child: MemoryInfo(
                    coreInProcess: true,
                    memoryReader: () async {
                      cardCall++;
                      if (cardCall == 1) {
                        return const MemorySnapshot(app: 260 << 20);
                      }
                      if (cardCall == 2) {
                        return const MemorySnapshot(
                          app: 265 << 20,
                          core: staleStats,
                        );
                      }
                      return const MemorySnapshot(
                        app: 120 << 20,
                        core: freshStats,
                      );
                    },
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        expect(find.text('260 MB', findRichText: true), findsOneWidget);

        // Read #2 (77 MB stale) completes and queues in MemoryInfo.showOnBeat.
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
        expect(cardCall, 2);
        expect(find.text('260 MB', findRichText: true), findsOneWidget);

        // Open detail sheet (card stops polling while its queued showOnBeat stays armed).
        await tester.tap(find.byType(MemoryInfo));
        await tester.pumpAndSettle();

        // Switch Core session inside detail so new session publishes 120 MB / 4 MB.
        cardContainer.read(coreStatusProvider.notifier).value =
            CoreStatus.disconnected;
        cardContainer.read(coreStatusProvider.notifier).value =
            CoreStatus.connected;
        await tester.pump();
        await tester.pump();
        expect(find.text('4 MB', findRichText: true), findsOneWidget);

        // Flush MemoryInfo's stale queued showOnBeat callback -> must be dropped!
        cardContainer.read(runTimeProvider.notifier).value = null;
        await tester.pump();
        await tester.pump();
        expect(find.text('77 MB', findRichText: true), findsNothing);
        expect(find.text('4 MB', findRichText: true), findsOneWidget);
        await tester.pumpWidget(const SizedBox.shrink());

        // 2. Detail sheet: RouteMotionHoldMixin queues stale failed read while opening,
        // session changes before route settles, then route finishes and flushes callback.
        final detailContainer = _containerWith(
          coreMocks().controller,
          CoreStatus.connected,
        );
        addTearDown(detailContainer.dispose);
        final freshDetail = Completer<MemorySnapshot>();
        var detailCall = 0;
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: detailContainer,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: SizedBox(
                width: 360,
                child: MemoryInfo(
                  coreInProcess: true,
                  memoryReader: () async {
                    detailCall++;
                    if (detailCall == 1) {
                      return const MemorySnapshot(app: 260 << 20);
                    }
                    if (detailCall == 2) {
                      throw StateError('stale offline');
                    }
                    return freshDetail.future;
                  },
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 500));
        expect(find.text('260 MB', findRichText: true), findsOneWidget);

        // Open detail sheet; mid-transition read #2 fails and queues in RouteMotionHoldMixin.
        await tester.tap(find.byType(MemoryInfo));
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 50));
        expect(detailCall, 2);

        // End session BEFORE route settles (new read stays pending in freshDetail);
        // settling the route flushes the stale queued callback -> must NOT set _stale!
        detailContainer.read(coreStatusProvider.notifier).value =
            CoreStatus.disconnected;
        await tester.pumpAndSettle();
        final l10n = tester
            .element(find.byType(MemoryDetailSheet))
            .appLocalizations;
        expect(find.text(l10n.updateFailed), findsNothing);
        expect(find.text(l10n.memoryStale), findsNothing);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    for (final (label, a, b, special, redirectAt) in [
      for (final ms in [160, 288]) ...[
        ('peak', 50, 150, 160, ms),
        ('valley', 150, 50, 40, ms),
      ],
    ]) {
      testWidgets(
        'full-window roll preserves alternating interior $label and monotonic x-order across redirect at ${redirectAt}ms',
        (tester) async {
          final series = <int>[
            for (var i = 0; i < 40; i++)
              i == 20
                  ? special
                  : i.isEven
                  ? a
                  : b,
            a, // #41: 40->40 roll
            140, // #42: mid-animation redirect (< 400ms)
          ];
          var idx = 0;
          await tester.pumpWidget(
            TestApp(
              wrapInProviderScope: true,
              homeBuilder: _scaffoldBody,
              child: SizedBox(
                width: 360,
                child: MemoryInfo(
                  coreInProcess: true,
                  memoryReader: () async {
                    final mb =
                        series[idx < series.length ? idx : series.length - 1];
                    idx++;
                    return MemorySnapshot(app: mb << 20);
                  },
                ),
              ),
            ),
          );
          await tester.pump();
          for (var s = 1; s <= 120 && idx < 40; s++) {
            await tester.pump(const Duration(seconds: 1));
            await tester.pump();
          }
          await tester.pump(const Duration(milliseconds: 600));
          expect(idx, 40);

          final prior = framePoints(tester, _memoryGraph);
          void checkInvariants() {
            final pts = framePoints(tester, _memoryGraph);
            expect(pts.length, 40);
            expect(pts.first.nx, 0);
            expect(pts.last.nx, 1);
            for (final sample in prior.skip(idx - 40)) {
              final kept = pts.singleWhere((p) => p.id == sample.id);
              expect(
                kept.bytes,
                sample.bytes,
                reason: 'surviving id ${sample.id}',
              );
            }
            for (var i = 0; i < pts.length - 1; i++) {
              expect(pts[i].nx, lessThanOrEqualTo(pts[i + 1].nx));
            }
            final targetBytes = (special << 20).toDouble();
            expect(pts.any((p) => (p.bytes - targetBytes).abs() < 1), isTrue);
            final path = paintedPath(tester, _memoryGraph)!;
            final end = pathEndPoint(path);
            final dot = paintedCircles(tester, _memoryGraph).last.$1;
            expect(end.dx, closeTo(dot.dx, 0.2));
            expect(end.dy, closeTo(dot.dy, 0.2));
          }

          await tester.pump(const Duration(milliseconds: 4400));
          await tester.pump();
          expect(idx, 41);
          checkInvariants();
          expect(framePoints(tester, _memoryGraph), prior);
          await tester.pump(const Duration(milliseconds: 128));
          checkInvariants();
          double mb(int value) => (value << 20).toDouble();
          final exiting = framePoints(tester, _memoryGraph);
          expect(
            exiting.first.bytes,
            closeTo(
              mb(a) +
                  (mb(b) - mb(a)) * Curves.easeOutCubic.transform(128 / 200),
              1,
            ),
          );
          expect(exiting.last.bytes, mb(b));
          if (redirectAt > 200) {
            await tester.pump(const Duration(milliseconds: 71));
            checkInvariants();
            final size = tester.getSize(_memoryGraph);
            final halfStep = (size.width - 16) / 76;
            final before = framePoints(tester, _memoryGraph);
            final outgoing = paintedPath(tester, _memoryGraph)!;
            await tester.pump(const Duration(milliseconds: 1));
            checkInvariants();
            final at = framePoints(tester, _memoryGraph);
            final joined = paintedPath(tester, _memoryGraph)!;
            for (final x in [4 + halfStep, size.width - 12 - halfStep]) {
              expect(
                sampleYAtX(joined, x),
                closeTo(sampleYAtX(outgoing, x), 0.5),
              );
            }
            expect(at.first.id, prior[1].id);
            expect(at.last.bytes, mb(b));
            await tester.pump(const Duration(milliseconds: 1));
            checkInvariants();
            final after = framePoints(tester, _memoryGraph);
            for (var i = 0; i < 39; i++) {
              expect(before[i + 1].nx, closeTo(at[i].nx, 0.001));
              expect(after[i].nx, closeTo(at[i].nx, 0.001));
            }
            expect(
              after.last.bytes,
              closeTo(
                mb(b) +
                    (mb(a) - mb(b)) * Curves.easeOutCubic.transform(1 / 200),
                1,
              ),
            );
            await tester.pump(const Duration(milliseconds: 55));
          }
          tester.binding.handleAppLifecycleStateChanged(
            AppLifecycleState.paused,
          );
          await tester.pump(const Duration(milliseconds: 32));
          final interrupted = framePoints(tester, _memoryGraph);
          final range = frameRange(tester, _memoryGraph);
          tester.binding.handleAppLifecycleStateChanged(
            AppLifecycleState.resumed,
          );
          await tester.pump();
          await tester.pump();
          expect(idx, 42);
          expect(framePoints(tester, _memoryGraph), interrupted);
          expect(frameRange(tester, _memoryGraph), range);
          await tester.pump(const Duration(milliseconds: 64));
          checkInvariants();
          await tester.pump(const Duration(milliseconds: 128));
          checkInvariants();

          await tester.pump(const Duration(milliseconds: 8));
          checkInvariants();
          await tester.pump(const Duration(milliseconds: 100));
          checkInvariants();
          await tester.pump(const Duration(milliseconds: 100));
          checkInvariants();
          final end = framePoints(tester, _memoryGraph);
          expect(end.map((p) => p.bytes), series.skip(2).map(mb));
          for (var i = 0; i < 40; i++) {
            expect(end[i].nx, i / 39);
          }
          await tester.pump(const Duration(milliseconds: 450));
          expect(tester.binding.hasScheduledFrame, isFalse);
          await tester.pumpWidget(const SizedBox.shrink());
        },
      );
    }

    testWidgets(
      'cadence steps 1/2/3/5s, auxiliary point exits at 40, and every frame stays <= 40 nodes',
      (tester) async {
        final start = tester.binding.clock.now();
        final times = <int>[];
        Future<MemorySnapshot> read() async {
          times.add(tester.binding.clock.now().difference(start).inSeconds);
          final mb = times.length == 1 ? 300 : 150;
          return MemorySnapshot(app: mb << 20);
        }

        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: SizedBox(
              width: 360,
              child: MemoryInfo(coreInProcess: true, memoryReader: read),
            ),
          ),
        );
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 450));
        final size = tester.getSize(_memoryGraph);
        final plot = Rect.fromLTRB(4, 12, size.width - 12, size.height - 12);
        final topY = plot.top + plot.height * 0.1;
        final firstPath = paintedPath(tester, _memoryGraph)!;
        expect(firstPath.getBounds().left, closeTo(plot.left, 0.5));
        expect(firstPath.getBounds().right, closeTo(plot.right, 0.5));
        expect(firstPath.getBounds().height, lessThan(0.5));

        final halfStepX = plot.left + plot.width / 78;
        var checked39 = false;
        var checked40 = false;
        var checked41 = false;

        // Drive across 0..110s with animations enabled to verify every transition frame.
        for (var s = 1; s <= 110; s++) {
          final before = times.length;
          await tester.pump(
            s == 1
                ? const Duration(milliseconds: 550)
                : const Duration(seconds: 1),
          );
          await tester.pump();
          if (times.length == before) continue;

          // Inspect intermediate animation frames at 64ms and 192ms on 39->40 and 40->41.
          if (times.length == 40 || times.length == 41) {
            for (final ms in [64, 128]) {
              await tester.pump(Duration(milliseconds: ms));
              expect(
                framePointCount(tester, _memoryGraph),
                lessThanOrEqualTo(40),
              );
              final mid = paintedPath(tester, _memoryGraph)!;
              expect(
                mid.getBounds().left,
                greaterThanOrEqualTo(plot.left - 0.1),
              );
            }
            await tester.pump(const Duration(milliseconds: 450));
            // Align fake clock back to integer second boundary.
            await tester.pump(const Duration(milliseconds: 358));
          } else if (times.length == 39) {
            await tester.pump(const Duration(milliseconds: 600));
            // At 39 valid samples, aux point is STILL present: [0, 1/39] is flat at 300 MB.
            expect(
              sampleYAtX(paintedPath(tester, _memoryGraph)!, halfStepX),
              closeTo(topY, 0.5),
            );
            checked39 = true;
            await tester.pump(const Duration(milliseconds: 400));
          }

          if (times.length == 40) {
            // At 40 valid samples, aux exited: curve drops immediately from x=0 (300) to x=1/39 (150).
            final p40 = paintedPath(tester, _memoryGraph)!;
            expect(p40.getBounds().top, closeTo(topY, 0.5));
            expect(sampleYAtX(p40, halfStepX), greaterThan(topY + 4.0));
            checked40 = true;
          } else if (times.length == 41) {
            final p41 = paintedPath(tester, _memoryGraph)!;
            expect(p41.getBounds().height, lessThan(0.5));
            checked41 = true;
            break;
          }
        }
        expect([checked39, checked40, checked41], [true, true, true]);
        expect(times, [
          0,
          1,
          2,
          3,
          4,
          5,
          6,
          7,
          8,
          9,
          10,
          12,
          14,
          16,
          18,
          20,
          22,
          24,
          26,
          28,
          30,
          33,
          36,
          39,
          42,
          45,
          48,
          51,
          54,
          57,
          60,
          65,
          70,
          75,
          80,
          85,
          90,
          95,
          100,
          105,
          110,
        ]);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets('archive records missed beats without fabricating readings', (
      tester,
    ) async {
      var now = DateTime.utc(2026, 12, 14);
      var reads = 0;
      var fail = false;
      await withClock(Clock(() => now), () async {
        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: MemoryInfo(
              coreInProcess: true,
              memoryReader: () async {
                if (fail) throw StateError('offline');
                return MemorySnapshot(app: ++reads << 20);
              },
            ),
          ),
        );
        await tester.pump();
        final card = tester.state(find.byType(MemoryInfo)) as dynamic;
        final history = card.history;
        final archive = history.archive as Iterable;
        Future<void> resume(int milliseconds) async {
          tester.binding.handleAppLifecycleStateChanged(
            AppLifecycleState.paused,
          );
          expect(history.baseline, isNull);
          now = now.add(Duration(milliseconds: milliseconds));
          tester.binding.handleAppLifecycleStateChanged(
            AppLifecycleState.resumed,
          );
          await tester.pump();
          await tester.pump();
        }

        await resume(500);
        expect(archive.map((p) => p.gap), [false, false]);
        await resume(600);
        expect(archive.map((p) => p.gap), [false, false, true]);
        final id = archive.last.id;
        await resume(0);
        expect(archive.last.id, id);
        expect(archive.last.gap, isTrue);
        expect(archive.last.bytes, 4 << 20);
        fail = true;
        await resume(100);
        expect(history.baseline, isNull);
        expect(archive, hasLength(3));
        fail = false;
        await resume(100);
        expect(archive.map((p) => p.gap), [false, false, true, true]);
        expect(history.baseline.total, 5 << 20);
        now = now.add(const Duration(milliseconds: 1700));
        expect(history.baseline, isNull);
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
        expect(archive.last.gap, isTrue);
        await resume(3600000);
        expect(archive.map((p) => p.bytes), [6 << 20, 7 << 20]);
        await resume(1);
        expect(archive.map((p) => p.bytes), [7 << 20, 8 << 20]);
        expect(archive.map((p) => p.gap), [true, false]);
        expect(framePointCount(tester, _memoryGraph), 8);
        await tester.pumpWidget(const SizedBox.shrink());
      });
    });

    testWidgets('clock rollback drops future samples from the graph', (
      tester,
    ) async {
      var now = DateTime.utc(2026, 12, 14);
      var reads = 0;
      await withClock(Clock(() => now), () async {
        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: MediaQuery(
              data: const MediaQueryData(disableAnimations: true),
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async => MemorySnapshot(app: ++reads << 20),
              ),
            ),
          ),
        );
        await tester.pump();
        now = now.add(const Duration(seconds: 1));
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
        expect(framePointCount(tester, _memoryGraph), 3);
        tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
        now = now.subtract(const Duration(minutes: 2));
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pump();
        await tester.pump();
        expect(reads, 3);
        final card = tester.state(find.byType(MemoryInfo)) as dynamic;
        final archive = card.history.archive as Iterable;
        expect(archive.single.time, now);
        expect(archive.single.gap, isFalse);
        expect(framePoints(tester, _memoryGraph).map((p) => p.bytes), [
          3 << 20,
          3 << 20,
        ]);
        await tester.pumpWidget(const SizedBox.shrink());
      });
    });

    for (final extreme in [300, 60]) {
      testWidgets('read 41 keeps the second sample at $extreme MB', (
        tester,
      ) async {
        var reads = 0;
        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: SizedBox(
              width: 360,
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async =>
                    MemorySnapshot(app: (++reads == 2 ? extreme : 150) << 20),
              ),
            ),
          ),
        );
        await tester.pump();
        for (var s = 1; s <= 105; s++) {
          await tester.pump(const Duration(seconds: 1));
          await tester.pump();
        }
        await tester.pump(const Duration(milliseconds: 600));
        expect(reads, 40);
        final survivor = framePoints(tester, _memoryGraph)[1];
        expect(survivor.bytes, extreme << 20);
        await tester.pump(const Duration(milliseconds: 4400));
        await tester.pump();
        expect(reads, 41);
        var x = survivor.nx;
        for (final ms in [0, 64, 128, 208]) {
          await tester.pump(Duration(milliseconds: ms));
          final frame = framePoints(tester, _memoryGraph);
          expect(frame, hasLength(40));
          expect(frame.first.nx, 0);
          expect(frame.last.nx, 1);
          final kept = frame.singleWhere((p) => p.id == survivor.id);
          expect(
            kept.bytes,
            survivor.bytes,
            reason: 'surviving sample at step $ms',
          );
          if (ms == 0) expect(kept.nx, survivor.nx);
          expect(kept.nx, lessThanOrEqualTo(x));
          for (var i = 1; i < frame.length; i++) {
            expect(frame[i].nx, greaterThanOrEqualTo(frame[i - 1].nx));
          }
          x = kept.nx;
          final bounds = paintedPath(tester, _memoryGraph)!.getBounds();
          final size = tester.getSize(_memoryGraph);
          expect(bounds.left, closeTo(4, 0.01));
          expect(bounds.right, closeTo(size.width - 12, 0.01));
          expect(bounds.height, closeTo((size.height - 24) * 0.8, 0.1));
        }
        expect(x, 0);
        await tester.pumpWidget(const SizedBox.shrink());
      });
    }

    for (final extreme in [300, 60]) {
      for (final flat in [true, false]) {
        testWidgets(
          'read 41 keeps moving toward $extreme MB through reads 42–44 (flat=$flat)',
          (tester) async {
            var reads = 0;
            Future<MemorySnapshot> read() async {
              reads++;
              final mb = reads == 41
                  ? extreme
                  : !flat && reads.isOdd
                  ? 110
                  : 150;
              return MemorySnapshot(app: mb << 20);
            }

            await tester.pumpWidget(
              TestApp(
                wrapInProviderScope: true,
                homeBuilder: _scaffoldBody,
                child: SizedBox(
                  width: 360,
                  child: MemoryInfo(coreInProcess: true, memoryReader: read),
                ),
              ),
            );
            await tester.pump();
            for (var s = 0; s < 110; s++) {
              await tester.pump(const Duration(seconds: 1));
              await tester.pump();
            }
            expect(reads, 41);
            if (!flat) await tester.pump(const Duration(milliseconds: 288));
            final id = framePoints(tester, _memoryGraph).last.id;
            final target = (extreme << 20).toDouble();
            double value() {
              final frame = framePoints(tester, _memoryGraph);
              expect(frame, hasLength(40));
              expect(frame.first.nx, 0);
              expect(frame.last.nx, 1);
              if (flat) expect(frame.last.bytes, 150 << 20);
              return frame.singleWhere((p) => p.id == id).bytes;
            }

            final card = tester.state(find.byType(MemoryInfo)) as dynamic;
            for (var sample = 42; sample <= 44; sample++) {
              final start = value();
              expect(start, isNot(target));
              final lastRead = card.history.archive.last.time as DateTime;
              final time = lastRead.add(
                Duration(milliseconds: sample == 42 ? 1 : 64),
              );
              await withClock(Clock.fixed(time), () async {
                tester.binding.handleAppLifecycleStateChanged(
                  AppLifecycleState.paused,
                );
                tester.binding.handleAppLifecycleStateChanged(
                  AppLifecycleState.resumed,
                );
                await tester.pump();
                await tester.pump();
              });
              expect(reads, sample);
              expect(card.history.archive.last.id, id + sample - 41);
              expect(value(), start);
              var last = 0;
              for (final ms
                  in sample == 44 ? [64, 199, 200, 201, 399, 400] : [64]) {
                await tester.pump(Duration(milliseconds: ms - last));
                final t = Curves.easeOutCubic.transform(ms / 400);
                expect(
                  value(),
                  closeTo(start + (target - start) * t, 1),
                  reason: 'read $sample at ${ms}ms',
                );
                last = ms;
              }
            }
            expect(value(), target);
            await tester.pumpWidget(const SizedBox.shrink());
          },
        );
      }
    }

    for (final (label, extremeMb, flatMb) in [
      ('peak', 300, 150),
      ('valley', 120, 300),
    ]) {
      testWidgets(
        'exiting $label is never prematurely flattened during slow Y contraction',
        (tester) async {
          var idx = 0;
          await tester.pumpWidget(
            TestApp(
              wrapInProviderScope: true,
              homeBuilder: _scaffoldBody,
              child: SizedBox(
                width: 360,
                child: MemoryInfo(
                  coreInProcess: true,
                  memoryReader: () async {
                    final mb = idx++ == 0 ? extremeMb : flatMb;
                    return MemorySnapshot(app: mb << 20);
                  },
                ),
              ),
            ),
          );
          await tester.pump();
          for (var s = 1; s <= 120 && idx < 40; s++) {
            await tester.pump(const Duration(seconds: 1));
            await tester.pump();
          }
          await tester.pump(const Duration(milliseconds: 600));
          expect(idx, 40);

          final size = tester.getSize(_memoryGraph);
          final plot = Rect.fromLTRB(4, 12, size.width - 12, size.height - 12);
          final minAllowedY = plot.top + plot.height * 0.1 - 0.5;
          final maxAllowedY = plot.bottom - plot.height * 0.1 + 0.5;

          // 41st sample rolls off the exiting extreme.
          await tester.pump(const Duration(milliseconds: 4400));
          await tester.pump();
          expect(idx, 41);

          final oldBytes = (extremeMb << 20).toDouble();
          final newBytes = (flatMb << 20).toDouble();
          double expectedLeft(int ms) =>
              oldBytes +
              (newBytes - oldBytes) *
                  Curves.easeOutCubic.transform((ms / 400).clamp(0.0, 1.0));

          var elapsedMs = 0;
          for (final stepMs in [48, 80, 132, 160]) {
            await tester.pump(Duration(milliseconds: stepMs));
            elapsedMs += stepMs;
            final actualLeft = framePoints(tester, _memoryGraph).first.bytes;
            expect(actualLeft, closeTo(expectedLeft(elapsedMs), 1.0));
            final path = paintedPath(tester, _memoryGraph)!;
            final bounds = path.getBounds();
            expect(bounds.top, greaterThanOrEqualTo(minAllowedY));
            expect(bounds.bottom, lessThanOrEqualTo(maxAllowedY));
            final end = pathEndPoint(path);
            final dot = paintedCircles(tester, _memoryGraph).last.$1;
            expect(end.dx, closeTo(dot.dx, 0.2));
            expect(end.dy, closeTo(dot.dy, 0.2));
          }
          await tester.pump(const Duration(milliseconds: 200));
          expect(framePoints(tester, _memoryGraph).first.bytes, newBytes);
          expect(tester.binding.hasScheduledFrame, isFalse);
          await tester.pumpWidget(const SizedBox.shrink());
        },
      );
    }

    testWidgets(
      'monotone cubic enforces local monotonicity between adjacent points and 11 dp glow bounds',
      (tester) async {
        tester.view.physicalSize = const Size(402, 940);
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);
        // Interior plateaus 220->220 and 180->180 sit inside global [120, 320];
        // a non-monotone spline overshoots locally even while staying inside global bounds.
        const series = [120, 120, 220, 220, 320, 180, 180, 140];
        final recorded = <int>[];
        var idx = 0;
        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: MediaQuery(
              data: const MediaQueryData(disableAnimations: true),
              child: DashboardDensityScope(
                density: DashboardDensity.mobile,
                scale: 1,
                child: SizedBox(
                  width: 360,
                  child: MemoryInfo(
                    coreInProcess: true,
                    memoryReader: () async {
                      final mb =
                          series[idx < series.length ? idx : series.length - 1];
                      idx++;
                      recorded.add(mb);
                      return MemorySnapshot(app: mb << 20);
                    },
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        for (var i = 1; i < series.length; i++) {
          await tester.pump(const Duration(seconds: 1));
          await tester.pump();
        }

        void verifyGraph(
          Finder graph,
          double expectedHeight,
          List<int> samples,
        ) {
          final size = tester.getSize(graph);
          expect(size.height, expectedHeight);
          final circles = paintedCircles(tester, graph);
          expect(circles.map((c) => c.$2), [11.0, 7.0, 3.5]);
          for (final (center, r) in circles) {
            expect(center.dx - r, greaterThanOrEqualTo(0));
            expect(center.dx + r, lessThanOrEqualTo(size.width));
            expect(center.dy - r, greaterThanOrEqualTo(0));
            expect(center.dy + r, lessThanOrEqualTo(size.height));
          }

          final plot = Rect.fromLTRB(4, 12, size.width - 12, size.height - 12);
          final path = paintedPath(tester, graph)!;
          final plotted = [samples.first, ...samples];
          final denom = plotted.length - 1;
          const low = 120.0;
          const high = 320.0;
          const span = (high - low) * 1.25;
          const rangeHigh = (low + high) / 2 + span / 2;
          double yOf(int mb) =>
              plot.top + ((rangeHigh - mb) / span) * plot.height;

          for (var i = 0; i < denom; i++) {
            final x0 = plot.left + plot.width * (i / denom);
            final x1 = plot.left + plot.width * ((i + 1) / denom);
            final y0 = yOf(plotted[i]);
            final y1 = yOf(plotted[i + 1]);
            final segMin = y0 < y1 ? y0 : y1;
            final segMax = y0 > y1 ? y0 : y1;
            for (var k = 1; k < 8; k++) {
              final x = x0 + (x1 - x0) * (k / 8);
              final y = sampleYAtX(path, x);
              expect(y, greaterThanOrEqualTo(segMin - 0.15));
              expect(y, lessThanOrEqualTo(segMax + 0.15));
            }
          }
        }

        verifyGraph(_memoryGraph, 60, List.of(recorded));

        await tester.tap(find.byType(MemoryInfo));
        await tester.pumpAndSettle();
        final detailGraph = find.descendant(
          of: find.byType(MemoryDetailSheet),
          matching: _memoryGraph,
        );
        verifyGraph(detailGraph, 108, List.of(recorded));
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'animation distinguishes 240ms expand, 400ms morph, 560ms contract, stops idle, and snaps live on motion disable',
      (tester) async {
        final disableMotion = ValueNotifier<bool>(false);
        final tickerOn = ValueNotifier<bool>(true);
        addTearDown(disableMotion.dispose);
        addTearDown(tickerOn.dispose);

        final values = <int>[
          300,
          for (var i = 0; i < 39; i++) 150,
          150, // #41: rolls off 300 -> 560ms slow contract
          360, // #42: spike -> 240ms fast Y expand + 400ms sample morph
          150, // #43: live disableAnimations toggle test
          420, // #44: live TickerMode toggle test
        ];
        var idx = 0;
        Future<MemorySnapshot> read() async {
          final mb = values[idx < values.length ? idx : values.length - 1];
          idx++;
          return MemorySnapshot(app: mb << 20);
        }

        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: ValueListenableBuilder<bool>(
              valueListenable: disableMotion,
              builder: (_, disabled, _) => MediaQuery(
                data: MediaQueryData(disableAnimations: disabled),
                child: ValueListenableBuilder<bool>(
                  valueListenable: tickerOn,
                  builder: (_, enabled, _) => TickerMode(
                    enabled: enabled,
                    child: SizedBox(
                      width: 360,
                      child: MemoryInfo(
                        coreInProcess: true,
                        memoryReader: read,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
        for (var s = 1; s <= 120 && idx < 40; s++) {
          await tester.pump(const Duration(seconds: 1));
          await tester.pump();
        }
        await tester.pump(const Duration(milliseconds: 600));
        expect(idx, 40);
        expect(tester.binding.hasScheduledFrame, isFalse);

        final size = tester.getSize(_memoryGraph);
        final plot = Rect.fromLTRB(4, 12, size.width - 12, size.height - 12);
        final centerY = size.height / 2;

        // 1. Slow contraction (560ms): still running at 260ms and 420ms, settled by 600ms.
        await tester.pump(const Duration(milliseconds: 4400));
        await tester.pump();
        expect(idx, 41);
        await tester.pump(const Duration(milliseconds: 260));
        expect(tester.binding.hasScheduledFrame, isTrue);
        expect(
          (paintedCircles(tester, _memoryGraph).last.$1.dy - centerY).abs(),
          greaterThan(0.5),
        );
        await tester.pump(const Duration(milliseconds: 160));
        expect(tester.binding.hasScheduledFrame, isTrue);
        await tester.pump(const Duration(milliseconds: 180));
        expect(tester.binding.hasScheduledFrame, isFalse);
        expect(
          paintedCircles(tester, _memoryGraph).last.$1.dy,
          closeTo(centerY, 0.2),
        );

        // 2. Fast Y-expand (240ms) vs sample morph (400ms).
        await tester.pump(const Duration(milliseconds: 4400));
        await tester.pump();
        expect(idx, 42);
        await tester.pump(const Duration(milliseconds: 96));
        expect(tester.binding.hasScheduledFrame, isTrue);
        final rangeAt96 = frameRange(tester, _memoryGraph);
        const oldLow = 147.5 * (1 << 20);
        const oldHigh = 152.5 * (1 << 20);
        const targetLow = 123.75 * (1 << 20);
        const targetHigh = 386.25 * (1 << 20);
        final e96 = Curves.easeOutCubic.transform(96 / 240);
        expect(
          rangeAt96.low,
          closeTo(oldLow + (targetLow - oldLow) * e96, 1.0),
        );
        expect(
          rangeAt96.high,
          closeTo(oldHigh + (targetHigh - oldHigh) * e96, 1.0),
        );
        expect(rangeAt96.low, greaterThan(targetLow + (1 << 20)));
        expect(rangeAt96.high, lessThan(targetHigh - (1 << 20)));

        await tester.pump(const Duration(milliseconds: 160));
        expect(tester.binding.hasScheduledFrame, isTrue);
        expect(
          framePoints(tester, _memoryGraph).last.bytes,
          closeTo(
            (150 + 210 * Curves.easeOutCubic.transform(256 / 400)) * (1 << 20),
            1,
          ),
        );
        final rangeAt256 = frameRange(tester, _memoryGraph);
        expect(rangeAt256.low, closeTo(targetLow, 1.0));
        expect(rangeAt256.high, closeTo(targetHigh, 1.0));
        final leftAt256 = sampleYAtX(
          paintedPath(tester, _memoryGraph)!,
          plot.left,
        );
        final latestAt256 = paintedCircles(tester, _memoryGraph).last.$1.dy;
        await tester.pump(const Duration(milliseconds: 160));
        expect(tester.binding.hasScheduledFrame, isFalse);
        final leftAt416 = sampleYAtX(
          paintedPath(tester, _memoryGraph)!,
          plot.left,
        );
        final latestAt416 = paintedCircles(tester, _memoryGraph).last.$1.dy;
        expect(leftAt256, closeTo(leftAt416, 0.25));
        expect(latestAt256 - latestAt416, greaterThan(0.5));

        // 3. Live mid-animation toggle of MediaQuery.disableAnimations on SAME widget instance.
        await tester.pump(const Duration(milliseconds: 4584));
        await tester.pump();
        expect(idx, 43);
        await tester.pump(const Duration(milliseconds: 120));
        expect(tester.binding.hasScheduledFrame, isTrue);
        disableMotion.value = true;
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 16));
        expect(tester.binding.hasScheduledFrame, isFalse);
        final snappedY = paintedCircles(tester, _memoryGraph).last.$1.dy;
        expect(snappedY, closeTo(plot.bottom - plot.height * 0.1, 0.3));

        // 4. Live mid-animation toggle of TickerMode on SAME widget instance.
        disableMotion.value = false;
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 4864));
        await tester.pump();
        expect(idx, 44);
        await tester.pump(const Duration(milliseconds: 120));
        expect(tester.binding.hasScheduledFrame, isTrue);
        final topTargetY = plot.top + plot.height * 0.1;
        expect(
          paintedCircles(tester, _memoryGraph).last.$1.dy,
          greaterThan(topTargetY + 1.5),
        );
        tickerOn.value = false;
        await tester.pump();
        expect(
          paintedCircles(tester, _memoryGraph).last.$1.dy,
          closeTo(topTargetY, 0.3),
        );
        await tester.pump(const Duration(milliseconds: 16));
        expect(tester.binding.hasScheduledFrame, isFalse);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'release during resume after missed beats (< 1h) ignores stale pre-background baseline',
      (tester) async {
        final banners = <String>[];
        final prevPrint = debugPrint;
        debugPrint = (String? message, {int? wrapWidth}) {
          if (message != null && message.startsWith('[APP] banner:')) {
            banners.add(message);
          }
          prevPrint(message, wrapWidth: wrapWidth);
        };
        addTearDown(() => debugPrint = prevPrint);

        final mocks = coreMocks();
        when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
        final container = _containerWith(
          mocks.controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        final pending = Completer<MemorySnapshot>();
        var stallResume = false;
        var postRelease = false;

        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async {
                  if (stallResume) {
                    stallResume = false;
                    return pending.future;
                  }
                  return MemorySnapshot(app: (postRelease ? 190 : 200) << 20);
                },
              ),
            ),
          ),
        );
        await tester.pump();
        await tester.tap(find.byType(MemoryInfo));
        await tester.pumpAndSettle();

        // Background 10 minutes (< 1h archive window, but missed beats).
        tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
        await tester.pump(const Duration(minutes: 10));
        stallResume = true;
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pump();

        // Tap Release while resume read is still in flight -> must NOT attribute 10 MB drop.
        postRelease = true;
        await tester.tap(find.byTooltip('Release memory'));
        await tester.pump(const Duration(milliseconds: 600));
        await tester.pump();
        pending.complete(const MemorySnapshot(app: 210 << 20));
        await tester.pump();
        expect(banners, ['[APP] banner: Memory release requested']);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'release while staying resumed across two missed beat deadlines ignores stale baseline',
      (tester) async {
        final banners = <String>[];
        final prevPrint = debugPrint;
        debugPrint = (String? message, {int? wrapWidth}) {
          if (message != null && message.startsWith('[APP] banner:')) {
            banners.add(message);
          }
          prevPrint(message, wrapWidth: wrapWidth);
        };
        addTearDown(() => debugPrint = prevPrint);

        final mocks = coreMocks();
        var releaseDelay = const Duration(seconds: 3);
        when(
          () => mocks.api.releaseMemory(),
        ).thenAnswer((_) => Future<void>.delayed(releaseDelay));
        final container = _containerWith(
          mocks.controller,
          CoreStatus.connected,
        );
        addTearDown(container.dispose);
        var currentMb = 200;

        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: TestApp(
              homeBuilder: _scaffoldBody,
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async => MemorySnapshot(app: currentMb << 20),
              ),
            ),
          ),
        );
        await tester.pump();
        await tester.tap(find.byType(MemoryInfo));
        await tester.pumpAndSettle();

        // Stay resumed in detail; slow release spans 3s across two 1s deadlines.
        currentMb = 190;
        await tester.tap(find.byTooltip('Release memory'));
        await tester.pump(const Duration(seconds: 3));
        await tester.pump();
        expect(banners, ['[APP] banner: Memory release requested']);

        // Next in-cadence foreground release attributes real drop from fresh 190 MB baseline.
        releaseDelay = Duration.zero;
        currentMb = 175;
        await tester.tap(find.byTooltip('Release memory'));
        await tester.pump(const Duration(milliseconds: 600));
        await tester.pump();
        expect(banners, [
          '[APP] banner: Memory release requested',
          '[APP] banner: Observed memory decrease of 15MB',
        ]);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.paused,
    ]) {
      testWidgets(
        'release during short ${state.name} switch (2s in 5s steady) ignores pre-background baseline and recovers',
        (tester) async {
          final banners = <String>[];
          final prevPrint = debugPrint;
          debugPrint = (String? message, {int? wrapWidth}) {
            if (message != null && message.startsWith('[APP] banner:')) {
              banners.add(message);
            }
            prevPrint(message, wrapWidth: wrapWidth);
          };
          addTearDown(() => debugPrint = prevPrint);

          final mocks = coreMocks();
          when(() => mocks.api.releaseMemory()).thenAnswer((_) async {});
          final container = _containerWith(
            mocks.controller,
            CoreStatus.connected,
          );
          addTearDown(container.dispose);
          final pending = Completer<MemorySnapshot>();
          var stallResume = false;
          var mb = 200;

          await tester.pumpWidget(
            UncontrolledProviderScope(
              container: container,
              child: TestApp(
                homeBuilder: _scaffoldBody,
                child: MemoryInfo(
                  coreInProcess: true,
                  memoryReader: () async {
                    if (stallResume) {
                      stallResume = false;
                      return pending.future;
                    }
                    return MemorySnapshot(app: mb << 20);
                  },
                ),
              ),
            ),
          );
          await tester.pump();
          // Advance into 5s steady phase (t = 65s).
          for (var s = 1; s <= 65; s++) {
            await tester.pump(const Duration(seconds: 1));
            await tester.pump();
          }
          await tester.tap(find.byType(MemoryInfo));
          await tester.pumpAndSettle();

          // Leave resumed for 2s (< 5s steady beat) and suspend first recovery read.
          tester.binding.handleAppLifecycleStateChanged(state);
          await tester.pump(const Duration(seconds: 2));
          stallResume = true;
          tester.binding.handleAppLifecycleStateChanged(
            AppLifecycleState.resumed,
          );
          await tester.pump();
          // Old curve and glowing dot remain visible while recovery read is in flight.
          expect(
            paintedCircles(
              tester,
              find.descendant(
                of: find.byType(MemoryDetailSheet),
                matching: _memoryGraph,
              ),
            ).length,
            3,
          );

          // Tap Release while resume read is still in flight -> 200->190 must NOT report decrease.
          mb = 190;
          await tester.tap(find.byTooltip('Release memory'));
          await tester.pump(const Duration(milliseconds: 600));
          await tester.pump();
          pending.complete(const MemorySnapshot(app: 210 << 20));
          await tester.pump();
          expect(banners, ['[APP] banner: Memory release requested']);

          // After fresh 190 MB reading completed, next Release (190->175) compares normally.
          mb = 175;
          await tester.tap(find.byTooltip('Release memory'));
          await tester.pump(const Duration(milliseconds: 600));
          await tester.pump();
          expect(banners, [
            '[APP] banner: Memory release requested',
            '[APP] banner: Observed memory decrease of 15MB',
          ]);
          await tester.pumpWidget(const SizedBox.shrink());
        },
      );
    }

    testWidgets(
      'chart animation isolates repaints to RepaintBoundary with zero text repaints or widget rebuilds',
      (tester) async {
        var idx = 0;
        await tester.pumpWidget(
          TestApp(
            wrapInProviderScope: true,
            homeBuilder: _scaffoldBody,
            child: SizedBox(
              width: 360,
              child: MemoryInfo(
                coreInProcess: true,
                memoryReader: () async {
                  final mb = 150 + (idx++ % 4) * 20;
                  return MemorySnapshot(app: mb << 20);
                },
              ),
            ),
          ),
        );
        await tester.pump();
        for (var s = 1; s <= 120 && idx < 40; s++) {
          await tester.pump(const Duration(seconds: 1));
          await tester.pump();
        }
        await tester.pump(const Duration(milliseconds: 600));
        expect(tester.binding.hasScheduledFrame, isFalse);

        // Trigger 41st beat and pump publish frame first.
        await tester.pump(const Duration(milliseconds: 4400));
        await tester.pump();

        var rebuilds = 0;
        var textPaints = 0;
        var graphPaints = 0;
        final prevRebuild = debugOnRebuildDirtyWidget;
        final prevPaintEnabled = debugProfilePaintsEnabled;
        final prevPaint = debugOnProfilePaint;
        debugOnRebuildDirtyWidget = (_, _) => rebuilds++;
        debugProfilePaintsEnabled = true;
        debugOnProfilePaint = (RenderObject ro) {
          if (ro.isRepaintBoundary && !ro.debugNeedsPaint) return;
          if (ro is RenderParagraph) textPaints++;
          if (ro is RenderCustomPaint) graphPaints++;
        };
        addTearDown(() {
          debugOnRebuildDirtyWidget = prevRebuild;
          debugProfilePaintsEnabled = prevPaintEnabled;
          debugOnProfilePaint = prevPaint;
        });

        for (var f = 0; f < 30; f++) {
          final before = graphPaints;
          await tester.pump(const Duration(milliseconds: 16));
          expect(graphPaints - before, lessThanOrEqualTo(1));
        }
        expect(rebuilds, 0);
        expect(textPaints, 0);
        expect(graphPaints, greaterThan(10));
        expect(tester.binding.hasScheduledFrame, isFalse);

        // Idle frames after settle paint nothing.
        graphPaints = 0;
        for (var f = 0; f < 10; f++) {
          await tester.pump(const Duration(milliseconds: 16));
        }
        expect(graphPaints, 0);
        await tester.pumpWidget(const SizedBox.shrink());
      },
    );
  });
}

const _estimateDesc =
    'Estimated from process resident memory; it may differ from what the '
    'system reports.';

Finder _graphRange(String start) => find.byWidgetPredicate(
  (w) => w is Semantics && w.properties.label == '$start – Now',
);

Finder get _memoryGraph => find.byWidgetPredicate(
  (w) => w is CustomPaint && w.painter.runtimeType.toString() == '_MemoryTrend',
);

Widget _scaffoldBody(Widget child) => HostScaffold(body: child);

ProviderContainer _containerWith(CoreController core, CoreStatus status) {
  final container = ProviderContainer(
    overrides: [coreHandlerProvider.overrideWithValue(core)],
  );
  container.read(coreStatusProvider.notifier).value = status;
  return container;
}
