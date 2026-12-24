import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/connection/requests.dart';
import 'package:fl_clash/views/dashboard/widgets/connections_table.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_mocks.dart';
import '../helpers/status_menu.dart';
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';

const _size = Size(600, 1000);

final _connectionsShown = find.byType(
  ConditionFilterRow<TrackerInfo, ConnectionStatus>,
);
final _httpShown = find.byType(
  ConditionFilterRow<MitmExchangeSummary, HttpRequestStatus>,
);
final _dnsShown = find.byType(ConditionFilterRow<DnsQuery, DnsStatus>);

TrackerInfo _tracker(
  int id,
  String host, {
  int download = 0,
  String process = '',
}) => TrackerInfo(
  id: id,
  download: download,
  start: DateTime.utc(2026, 1, 1, 0, id),
  metadata: Metadata(
    network: 'tcp',
    host: host,
    destinationPort: '443',
    process: process,
  ),
  chains: const ['Proxy'],
  rule: 'DOMAIN',
  rulePayload: host,
);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late ProviderContainer container;
  late int writes;

  setUp(() {
    container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        coreHandlerProvider.overrideWithValue(coreMocks().controller),
      ],
    );
    globalState.container = container;
    container.listen(patchClashConfigProvider, (_, _) {});
    writes = 0;
    container.listen(appSettingProvider, (_, _) => writes++);
    container.read(viewSizeProvider.notifier).update((_) => _size);
  });

  tearDown(() => container.dispose());

  RequestsViewProps saved() => container.read(appSettingProvider).requestsView;

  RecordFilterProps savedConnections() =>
      saved().filtersOf(RequestsSegment.connections);

  void save(RequestsViewProps view) => container
      .read(appSettingProvider.notifier)
      .update((state) => state.copyWith(requestsView: view));

  void capture({bool on = true}) => container
      .read(patchClashConfigProvider.notifier)
      .update(
        (state) => state.copyWith(
          mitm: state.mitm.copyWith(enable: true, capture: on),
        ),
      );

  void seed(List<TrackerInfo> requests) =>
      container.read(requestsProvider.notifier).addRequests(requests);

  Future<void> open(
    WidgetTester tester, [
    Widget page = const RequestsView(),
  ]) async {
    tester.view.physicalSize = _size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(child: page),
      ),
    );
    await tester.pumpAndSettle();
  }

  Future<void> close(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 2));
  }

  Future<void> reopen(WidgetTester tester) async {
    await close(tester);
    await open(tester);
  }

  Future<void> pickSegment(WidgetTester tester, String segment) async {
    await tester.tap(find.text(segment));
    await tester.pumpAndSettle();
  }

  ConditionFilterController<T, S> filtersIn<T extends Object, S extends Enum>(
    WidgetTester tester,
  ) => tester
      .widget<ConditionFilterRow<T, S>>(find.byType(ConditionFilterRow<T, S>))
      .controller;

  Future<void> pickOrder(WidgetTester tester, String from, String to) async {
    await tester.tap(find.text(from));
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(of: find.byType(PopupMenu), matching: find.text(to)),
    );
    await tester.pumpAndSettle();
  }

  testWidgets('a page never changed shows all connections by time and writes '
      'nothing', (tester) async {
    await open(tester);

    expect(_connectionsShown, findsOneWidget);
    expect(shownStatusText(tester), 'All 0');
    expect(find.text('Time'), findsOneWidget);
    expect(writes, 0);

    await close(tester);
  });

  testWidgets('a page reopened shows the segment last picked', (tester) async {
    await open(tester);
    await pickSegment(tester, 'DNS');
    expect(writes, 1);

    await reopen(tester);
    expect(_dnsShown, findsOneWidget);

    await pickSegment(tester, 'Connections');
    await reopen(tester);
    expect(_connectionsShown, findsOneWidget);

    await close(tester);
  });

  testWidgets('a page reopened lists by the connection status last picked', (
    tester,
  ) async {
    seed([
      _tracker(1, 'open.test'),
      _tracker(2, 'refused.test').copyWith(
        closedAt: DateTime.utc(2026, 1, 1, 0, 2),
        failure: const ConnectionFailure(kind: ConnectionFailureKind.timeout),
      ),
    ]);
    await open(tester);
    await pickStatus(tester, 'Failed 1');
    expect(writes, 1);

    await reopen(tester);

    expect(shownStatusText(tester), 'Failed 1');
    expect(find.text('refused.test'), findsOneWidget);
    expect(find.text('open.test'), findsNothing);

    await close(tester);
  });

  testWidgets('a page reopened ranks by the order last picked', (tester) async {
    seed([
      _tracker(1, 'big.test', download: 900),
      _tracker(2, 'small.test', download: 10),
    ]);
    await open(tester);
    await pickOrder(tester, 'Time', 'Total traffic');
    expect(writes, 1);

    await reopen(tester);

    expect(find.text('Total traffic'), findsOneWidget);
    expect(find.byType(RecordMinuteHeader), findsNothing);
    expect(
      tester.getTopLeft(find.text('big.test')).dy,
      lessThan(tester.getTopLeft(find.text('small.test')).dy),
    );

    await close(tester);
  });

  testWidgets('speed stays picked through a status that shows it as total', (
    tester,
  ) async {
    await open(tester);
    await pickStatus(tester, 'Active 0');
    await pickOrder(tester, 'Time', 'Speed');
    await pickStatus(tester, 'All 0');

    await reopen(tester);
    expect(find.text('Total traffic'), findsOneWidget);

    await pickStatus(tester, 'Active 0');
    expect(find.text('Speed'), findsOneWidget);

    await close(tester);
  });

  testWidgets('a page reopened keeps the DNS status last picked', (
    tester,
  ) async {
    await open(tester);
    await pickSegment(tester, 'DNS');
    await pickStatus(tester, 'Cache 0');

    await reopen(tester);

    expect(shownStatusText(tester), 'Cache 0');

    await close(tester);
  });

  testWidgets('a page reopened keeps the HTTP status last picked', (
    tester,
  ) async {
    capture();
    await open(tester);
    await pickSegment(tester, 'HTTP');
    await pickStatus(tester, 'Rewritten 0');

    await reopen(tester);

    expect(_httpShown, findsOneWidget);
    expect(shownStatusText(tester), 'Rewritten 0');

    await close(tester);
  });

  testWidgets('a page reopened keeps the connection conditions and picked '
      'values, and their removal', (tester) async {
    seed([
      _tracker(1, 'kept.test', process: 'curl'),
      _tracker(2, 'hidden.test', process: 'curl'),
      _tracker(3, 'other.test', process: 'chrome'),
    ]);
    await open(tester);
    final hidden = ConnectionCondition(
      ConnectionField.host,
      'hidden',
      excludes: true,
    );
    const curl = RecordFilter(RecordFacetKind.app, 'curl');
    filtersIn<TrackerInfo, ConnectionStatus>(tester)
      ..addCondition(hidden)
      ..add(curl);
    await tester.pumpAndSettle();

    await reopen(tester);

    expect(find.text('kept.test'), findsOneWidget);
    expect(find.text('hidden.test'), findsNothing);
    expect(find.text('other.test'), findsNothing);
    final restored = filtersIn<TrackerInfo, ConnectionStatus>(tester);
    expect(restored.conditions, [hidden]);
    expect(restored.filters, [curl]);

    restored.clearConditions();
    await tester.pumpAndSettle();
    await reopen(tester);

    expect(find.text('hidden.test'), findsOneWidget);
    expect(find.text('other.test'), findsOneWidget);

    await close(tester);
  });

  testWidgets('a page reopened keeps the DNS conditions', (tester) async {
    await open(tester);
    await pickSegment(tester, 'DNS');
    final condition = RecordCondition(
      DnsField.domain,
      'ads.test',
      match: ConditionMatch.equals,
    );
    filtersIn<DnsQuery, DnsStatus>(tester).addCondition(condition);

    await reopen(tester);

    expect(filtersIn<DnsQuery, DnsStatus>(tester).conditions, [condition]);

    await close(tester);
  });

  testWidgets('a page reopened keeps the HTTP conditions', (tester) async {
    capture();
    await open(tester);
    await pickSegment(tester, 'HTTP');
    final condition = RecordCondition(HttpField.method, 'POST');
    filtersIn<MitmExchangeSummary, HttpRequestStatus>(
      tester,
    ).addCondition(condition);

    await reopen(tester);

    expect(
      filtersIn<MitmExchangeSummary, HttpRequestStatus>(tester).conditions,
      [condition],
    );

    await close(tester);
  });

  testWidgets('with capture off a remembered HTTP segment shows connections '
      'and comes back with capture', (tester) async {
    capture();
    await open(tester);
    await pickSegment(tester, 'HTTP');

    capture(on: false);
    await tester.pumpAndSettle();
    expect(_connectionsShown, findsOneWidget);
    await reopen(tester);
    expect(_connectionsShown, findsOneWidget);
    expect(saved().segment, RequestsSegment.http);

    capture();
    await reopen(tester);
    expect(_httpShown, findsOneWidget);

    await close(tester);
  });

  testWidgets('a card\'s list shows without replacing what was picked, and a '
      'change made on it replaces that part alone', (tester) async {
    const picked = RecordFilterProps(
      status: 'failed',
      order: ConnectionOrder.speed,
      conditions: [ConditionProps(field: 'host', value: 'saved')],
      facets: [FacetProps(kind: RecordFacetKind.app, value: 'saved')],
    );
    save(
      const RequestsViewProps(
        segment: RequestsSegment.dns,
        filters: {RequestsSegment.connections: picked},
      ),
    );

    await open(
      tester,
      const RequestsView(entry: RequestsEntry.activeConnections),
    );
    expect(shownStatusText(tester), 'Active 0');
    await pickOrder(tester, 'Time', 'Total traffic');

    expect(saved().segment, RequestsSegment.dns);
    expect(savedConnections(), picked.copyWith(order: ConnectionOrder.total));

    filtersIn<TrackerInfo, ConnectionStatus>(
      tester,
    ).addCondition(ConnectionCondition(ConnectionField.host, 'added'));
    await tester.pumpAndSettle();

    final refiltered = picked.copyWith(
      order: ConnectionOrder.total,
      conditions: const [ConditionProps(field: 'host', value: 'added')],
      facets: const [],
    );
    expect(savedConnections(), refiltered);

    await pickStatus(tester, 'All 0');
    expect(savedConnections(), refiltered.copyWith(status: 'all'));

    await close(tester);
  });

  for (final (feed, status) in [
    (DashboardFeed.connections, 'active'),
    (DashboardFeed.requests, 'all'),
    (DashboardFeed.dns, 'all'),
  ]) {
    testWidgets('the dashboard\'s ${feed.name} open on what they list, by time '
        'and unfiltered', (tester) async {
      final dns = feed == DashboardFeed.dns;
      final picked = RequestsViewProps(
        segment: dns ? RequestsSegment.connections : RequestsSegment.dns,
        filters: const {
          RequestsSegment.connections: RecordFilterProps(
            status: 'failed',
            order: ConnectionOrder.total,
            conditions: [ConditionProps(field: 'host', value: 'saved')],
            facets: [FacetProps(kind: RecordFacetKind.app, value: 'saved')],
          ),
          RequestsSegment.dns: RecordFilterProps(
            status: 'cached',
            conditions: [ConditionProps(field: 'domain', value: 'saved')],
          ),
        },
      );
      save(picked);
      late BuildContext context;
      await open(
        tester,
        Builder(
          builder: (inner) {
            context = inner;
            return const SizedBox.expand();
          },
        ),
      );

      openDashboardFeed(context, feed);
      await tester.pumpAndSettle();

      expect(dns ? _dnsShown : _connectionsShown, findsOneWidget);
      expect(
        dns
            ? filtersIn<DnsQuery, DnsStatus>(tester).props
            : filtersIn<TrackerInfo, ConnectionStatus>(tester).props,
        RecordFilterProps(status: status),
      );
      expect(saved(), picked);

      await close(tester);
    });
  }
}
