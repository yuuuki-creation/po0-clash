import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/connection/capture_hosts.dart';
import 'package:fl_clash/views/connection/capture_overview.dart';
import 'package:fl_clash/views/connection/capture_stats.dart';
import 'package:fl_clash/views/connection/requests.dart';
import 'package:fl_clash/views/dashboard/style.dart';
import 'package:fl_clash/views/dashboard/widgets/card.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_mocks.dart';
import '../helpers/glyph_finders.dart';
import '../helpers/page_activity.dart';
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';

final _start = DateTime.utc(2026);

TrackerInfo _entry(
  int id,
  String host, {
  int bytes = 0,
  String exit = 'DIRECT',
  int? dial,
}) => TrackerInfo(
  id: id,
  start: _start,
  closedAt: _start,
  metadata: Metadata(host: host, network: 'tcp', destinationPort: '443'),
  chains: [exit],
  upload: bytes,
  download: 1,
  rule: 'DOMAIN',
  rulePayload: host,
  timing: dial == null
      ? null
      : ConnectionTiming(accepted: _start, dialStart: 10, dialEnd: 10 + dial),
);

MitmExchangeSummary _request(
  int id,
  String host, {
  bool pending = false,
  int status = 200,
}) => MitmExchangeSummary(
  id: id,
  start: _start,
  host: host,
  path: '/$id',
  method: 'GET',
  duration: id,
  status: status,
  pending: pending,
);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test(
    'the host window counts connections, sums both directions and only averages measured dials',
    () {
      final log = ConnectionLog(2000).open([
        for (var i = 0; i < 20000; i++) _entry(i, 'old.test'),
        for (var i = 0; i < 97; i++)
          _entry(i + 20000, 'x.test', exit: 'REJECT'),
        _entry(20097, 'B.test', dial: 0),
        _entry(20098, 'b.test', dial: 3000, exit: 'Exit'),
        _entry(20099, 'a.test', bytes: 99),
      ]);
      final recent = RecentConnections(log);
      expect((recent.direct, recent.blocked, recent.other), (2, 97, 1));
      final hosts = recent.ranked(byTraffic: false);
      expect(hosts.map((v) => v.host), ['x.test', 'b.test', 'a.test']);
      expect(hosts[1].exit, isNull);
      expect(hosts[1].handshakeMs, 2);
      expect(hosts.first.handshakeMs, isNull);
      final sorted = recent.ranked(byTraffic: true);
      expect(sorted.first.bytes, 100);
      expect(sorted.first.host, 'a.test');
    },
  );

  test(
    'quality distinguishes zero delay, pending requests, failures and absent data',
    () {
      final dns = FixedList<DnsQuery>(2);
      expect(dnsQuality(dns).meanMs, isNull);
      dns.add(
        DnsQuery(domain: 'a.test', time: _start, type: 'A', cached: true),
      );
      expect(dnsQuality(dns), (count: 1, meanMs: 0, fraction: 1.0));
      expect(
        httpQuality([_request(9, 'a.test', pending: true)]).fraction,
        isNull,
      );
      expect(
        httpQuality([
          _request(200, 'old.test'),
          for (var i = 0; i < 98; i++) _request(i, 'a.test', pending: true),
          _request(0, 'b.test'),
          _request(10, 'b.test', status: 503),
        ]),
        (count: 101, meanMs: 5, fraction: .5),
      );
    },
  );

  late ProviderContainer container;
  late ValueNotifier<bool> visible;
  late List<MitmExchangeSummary> http;
  late int reads;
  setUp(() {
    container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        coreHandlerProvider.overrideWithValue(coreMocks().controller),
      ],
    );
    globalState.container = container;
    visible = ValueNotifier(true);
    container.listen(patchClashConfigProvider, (_, _) {});
    http = [];
    reads = 0;
  });
  tearDown(() {
    visible.dispose();
    container.dispose();
  });

  void capture(bool value, {int limit = 500}) => container
      .read(patchClashConfigProvider.notifier)
      .update(
        (s) => s.copyWith(
          mitm: s.mitm.copyWith(
            enable: true,
            capture: value,
            captureEntries: limit,
          ),
        ),
      );
  void seed(List<TrackerInfo> entries) =>
      container.read(requestsProvider.notifier).addRequests(entries);

  Future<void> open(
    WidgetTester t, {
    Size size = const Size(1060, 800),
    MitmQuery? query,
  }) async {
    t.view.physicalSize = size;
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.resetPhysicalSize);
    addTearDown(t.view.resetDevicePixelRatio);
    container.read(viewSizeProvider.notifier).update((_) => size);
    await t.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(
          child: keptPage(
            visible,
            RequestsView(
              httpQuery:
                  query ??
                  ({before, since, required limit}) async {
                    reads++;
                    return MitmQueryPage(
                      capturing: true,
                      version: 1,
                      exchanges: http,
                    );
                  },
            ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
  }

  Future<void> close(WidgetTester t) async {
    await t.pumpWidget(const SizedBox.shrink());
    await t.pump(const Duration(seconds: 2));
  }

  Future<void> tap(WidgetTester t, Finder f) async {
    await t.tap(f);
    await t.pumpAndSettle();
  }

  Finder overview(Finder f) =>
      find.descendant(of: find.byType(CaptureOverview), matching: f);
  Finder inPane(String label) => overview(find.text(label));
  Finder httpCount(String value) => find.descendant(
    of: find.ancestor(
      of: inPane('HTTP requests'),
      matching: find.byType(DashboardBlock),
    ),
    matching: find.text(value),
  );

  testWidgets(
    'the same overview ranks and toggles an exact filter in each segment',
    (t) async {
      capture(true);
      seed([
        _entry(1, 'a.test'),
        _entry(2, 'a.test'),
        _entry(3, 'b.test', bytes: 300),
      ]);
      http = [_request(1, 'a.test'), _request(2, 'b.test')];
      container.read(dnsQueriesProvider.notifier).addQueries([
        for (final host in ['a.test', 'b.test'])
          DnsQuery(time: _start, domain: host, type: 'A'),
      ]);
      await open(t);
      final a = inPane('a.test'), b = inPane('b.test');
      expect(t.getTopLeft(a).dy, lessThan(t.getTopLeft(b).dy));
      expect(reads, 0);
      await tap(t, inPane('By traffic'));
      expect(t.getTopLeft(b).dy, lessThan(t.getTopLeft(a).dy));
      for (final (segment, rows, count) in [
        ('Connections', TrackerInfoItem, 3),
        ('HTTP', HttpRequestRow, 2),
        ('DNS', DnsQueryRow, 2),
      ]) {
        if (segment != 'Connections') await tap(t, find.text(segment).first);
        expect(find.byType(rows), findsNWidgets(count));
        await tap(t, b);
        expect(find.byType(rows), findsOneWidget);
        expect(
          find.descendant(
            of: find.byType(rows),
            matching: find.textContaining('b.test'),
          ),
          findsWidgets,
        );
        expect(a, findsOneWidget);
        await tap(t, b);
        expect(find.byType(rows), findsNWidgets(count));
      }
      expect(inPane('HTTP snapshot'), findsOneWidget);
      await close(t);
    },
  );

  testWidgets(
    'an unread feed is not an empty response and capture off drops the snapshot',
    (t) async {
      capture(true);
      await open(t);
      expect(inPane('HTTP not read yet'), findsOneWidget);
      expect(overview(find.byType(LineChart)), findsNothing);
      expect(reads, 0);
      await tap(t, find.text('HTTP'));
      expect(httpCount('0'), findsOneWidget);
      expect(inPane('Capturing'), findsOneWidget);
      container.read(trafficsProvider.notifier).addTraffic(const Traffic());
      await t.pump();
      expect(inPane('Peak 0 B/s'), findsOneWidget);
      capture(false);
      await t.pumpAndSettle();
      expect(inPane('HTTP capture off'), findsOneWidget);
      expect(httpCount('0'), findsNothing);
      capture(true);
      await t.pumpAndSettle();
      expect(inPane('HTTP not read yet'), findsOneWidget);
      await close(t);
    },
  );

  testWidgets(
    'throughput keeps both static scales until the old peak leaves or the page remounts',
    (t) async {
      await open(t);
      final traffic = container.read(trafficsProvider.notifier);
      final charts = overview(find.byType(LineChart));
      expect(charts, findsNothing);

      double lastY(int index) {
        final plot = find.descendant(
          of: charts.at(index),
          matching: find.byType(CustomPaint),
        );
        late double y;
        expect(
          t.renderObject(plot),
          paints..something((method, args) {
            if (method != #drawPath ||
                (args[1] as Paint).style != PaintingStyle.stroke) {
              return false;
            }
            final metric = (args.first as Path).computeMetrics().single;
            y = metric.getTangentForOffset(metric.length)!.position.dy;
            return true;
          }),
        );
        return y;
      }

      Future<void> rollPeak() async {
        traffic.addTraffic(const Traffic(down: 1 << 20, up: 4096));
        await t.pump();
        final context = t.element(charts.first);
        final down = t.widget<LineChart>(charts.first);
        final up = t.widget<LineChart>(charts.last);
        expect(charts, findsNWidgets(2));
        expect(down.color, context.colorScheme.primary);
        expect(up.color, DashboardColors.of(context).series2);
        expect(down.values.last, 1 << 20);
        expect(up.values.last, 4096);
        expect(down.minScale, 1 << 20);
        expect(up.minScale, down.minScale);
        expect(lastY(0), lessThan(lastY(1)));
        for (var i = 0; i < trafficSampleLength; i++) {
          traffic.addTraffic(const Traffic(up: 8192, down: 8192));
        }
        await t.pump();
        for (final chart in t.widgetList<LineChart>(charts)) {
          expect(chart.minScale, 8192);
          expect(chart.values, everyElement(8192));
        }
        expect(lastY(0), greaterThan(lastY(1) + 20));
        expect(t.binding.hasScheduledFrame, isFalse);
      }

      await rollPeak();
      for (var i = 0; i < 5; i++) {
        traffic.addTraffic(const Traffic(up: 8192, down: 8192));
      }
      await t.pump();
      expect(lastY(0), closeTo(lastY(1), 0.01));
      await rollPeak();
      visible.value = false;
      await t.pump();
      expect(find.byType(LineChart, skipOffstage: false), findsNothing);
      visible.value = true;
      await t.pumpAndSettle();
      expect(lastY(0), closeTo(lastY(1), 0.01));
      traffic.clear();
      await t.pump();
      expect(charts, findsNothing);
      await close(t);
    },
  );

  testWidgets(
    'a delivered HTTP snapshot stays independent of a lower menu limit',
    (t) async {
      capture(true, limit: 2000);
      await open(
        t,
        query: ({before, since, required limit}) async {
          reads++;
          final end = before ?? 701;
          final start = (end - limit).clamp(1, end);
          return MitmQueryPage(
            capturing: true,
            version: 700,
            held: 700,
            exchanges: [
              if (since == null)
                for (var id = end - 1; id >= start; id--)
                  _request(id, 'a.test'),
            ],
            next: since == null && start > 1 ? start : null,
          );
        },
      );
      await tap(t, find.text('HTTP'));
      expect(httpCount('700'), findsOneWidget);
      await tap(t, find.text('Connections').first);
      final delivered = reads;
      await tap(
        t,
        find.descendant(
          of: find.byType(AppBar),
          matching: find.byGlyph(AppGlyphs.more),
        ),
      );
      await tap(t, find.text(currentAppLocalizations.httpCaptureLimit));
      await tap(t, find.text('500'));
      expect(container.read(patchClashConfigProvider).mitm.captureLimit, 500);
      expect(reads, delivered);
      expect(inPane('HTTP snapshot'), findsOneWidget);
      expect(httpCount('700'), findsOneWidget);
      expect(inPane('700 / 500'), findsNothing);
      await close(t);
    },
  );

  testWidgets(
    'a late capture pass cannot publish across a disable and re-enable',
    (t) async {
      capture(true);
      final pending = Completer<MitmQueryPage>();
      await open(t, query: ({before, since, required limit}) => pending.future);
      await tap(t, find.text('HTTP'));
      capture(false);
      await t.pumpAndSettle();
      capture(true);
      pending.complete(
        MitmQueryPage(
          capturing: true,
          version: 1,
          exchanges: [_request(1, 'a.test')],
        ),
      );
      await t.pumpAndSettle();
      expect(inPane('HTTP not read yet'), findsOneWidget);
      expect(httpCount('1'), findsNothing);
      await close(t);
    },
  );

  testWidgets(
    'hidden pages drop the aggregate and catch up once without scanning on a traffic beat',
    (t) async {
      seed([_entry(1, 'old.test')]);
      await open(t);
      RecentConnections snapshot() =>
          t.widget<CaptureHosts>(find.byType(CaptureHosts)).recent;
      final initial = snapshot();
      container
          .read(trafficsProvider.notifier)
          .addTraffic(const Traffic(down: 1));
      await t.pump();
      expect(snapshot(), same(initial));
      visible.value = false;
      await t.pump();
      expect(find.byType(CaptureHosts, skipOffstage: false), findsNothing);
      seed([_entry(2, 'new.test')]);
      await t.pump(const Duration(seconds: 2));
      expect(find.byType(CaptureHosts, skipOffstage: false), findsNothing);
      visible.value = true;
      await t.pumpAndSettle();
      expect(snapshot().count, 2);
      expect(inPane('new.test'), findsOneWidget);
      container.read(appVisibleProvider.notifier).shown = false;
      await t.pump();
      expect(find.byType(CaptureHosts, skipOffstage: false), findsNothing);
      await close(t);
    },
  );

  for (final scale in [1.0, 1.5]) {
    testWidgets('empty hosts use the full pane at text scale $scale', (
      t,
    ) async {
      t.platformDispatcher.textScaleFactorTestValue = scale;
      addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
      await open(t, size: const Size(1260, 1000));
      final pane = find.byType(CaptureHosts);
      final empty = find.descendant(
        of: overview(find.byType(SliverPadding)),
        matching: find.text('No data'),
      );
      final card = find.ancestor(
        of: inPane('Top hosts'),
        matching: find.byType(DashboardCard),
      );
      final emptyHeight = 3 * 38 * scale;
      final spare =
          t.getBottomLeft(pane).dy -
          t.getCenter(empty).dy -
          emptyHeight / 2 -
          12;
      for (final delta in [0.0, -1.0]) {
        t.view.physicalSize = Size(1260, 1000 - spare + delta);
        await t.pumpAndSettle();
        final position = t
            .state<ScrollableState>(overview(find.byType(Scrollable)))
            .position;
        position.jumpTo(position.maxScrollExtent);
        await t.pumpAndSettle();
        expect(inPane('Top hosts'), findsOneWidget);
        expect(inPane('Host'), findsOneWidget);
        expect(
          inPane('Select a record for details or a host to filter the list'),
          findsNothing,
        );
        expect(card, delta == 0 ? findsOneWidget : findsNothing);
        expect(position.maxScrollExtent, -delta);
        expect(
          t.getBottomLeft(pane).dy - t.getCenter(empty).dy,
          emptyHeight / 2 + 12,
        );
      }
      await close(t);
    });
  }

  for (final height in [480.0, 800.0]) {
    testWidgets(
      'height $height has one scroll position, lazy rows and a pinned table header',
      (t) async {
        seed([for (var i = 0; i < 100; i++) _entry(i, 'host$i.test')]);
        await open(t, size: Size(940, height));
        final scrollable = overview(find.byType(Scrollable));
        expect(scrollable, findsOneWidget);
        final position = t.state<ScrollableState>(scrollable).position;
        expect(position.maxScrollExtent, greaterThan(0));
        if (height < 600) {
          position.jumpTo(460);
          await t.pump();
        }
        final header = t.getTopLeft(inPane('Host'));
        final cells = overview(find.byType(TableCells));
        expect(cells.evaluate().length, inInclusiveRange(2, 30));
        position.jumpTo(position.pixels + 200);
        await t.pump();
        expect(t.getTopLeft(inPane('Host')), header);
        expect(position.pixels, greaterThanOrEqualTo(200));
        await close(t);
      },
    );
  }

  testWidgets('a sparse table fills spare height without growing rows', (
    t,
  ) async {
    seed([_entry(1, 'a.test'), _entry(2, 'b.test')]);
    await open(t);
    final card = find.ancestor(
      of: inPane('Top hosts'),
      matching: find.byType(DashboardCard),
    );
    final height = t.getSize(card).height;
    final gap =
        t.getTopLeft(inPane('b.test')).dy - t.getTopLeft(inPane('a.test')).dy;
    t.view.physicalSize = const Size(1060, 1000);
    await t.pumpAndSettle();
    expect(t.getSize(card).height, height + 200);
    expect(
      t.getTopLeft(inPane('b.test')).dy - t.getTopLeft(inPane('a.test')).dy,
      gap,
    );
    expect(overview(find.byType(TableCells)), findsNWidgets(3));
    await close(t);
  });

  testWidgets('mobile and a narrow desktop keep their list alone', (t) async {
    for (final width in [390.0, 850.0]) {
      await open(t, size: Size(width, 800));
      expect(find.byType(CaptureOverview, skipOffstage: false), findsNothing);
      await close(t);
    }
  });
}
