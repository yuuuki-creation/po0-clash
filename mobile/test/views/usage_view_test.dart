import 'dart:async';

import 'package:drift/native.dart';
import 'package:fl_clash/database/usage.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/providers/usage.dart';
import 'package:fl_clash/views/usage/usage.dart';
import 'package:fl_clash/views/usage/usage_detail.dart';
import 'package:fl_clash/views/usage/usage_summary.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:intl/intl.dart' show DateFormat;

import '../helpers/test_app.dart';

UsageSample _sample(DateTime slot, String app, {bool direct = false}) =>
    UsageSample(
      slot: slot.toUtc(),
      app: app,
      domain: '$app.example',
      host: 'a.$app.example',
      node: 'HK',
      direct: direct,
      up: 1024,
      down: 1024,
    );

Future<void> _settle(WidgetTester tester) async {
  for (var turn = 0; turn < 6; turn++) {
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 20)),
    );
    await tester.pump(const Duration(milliseconds: 300));
  }
}

// Drift answers on real async time while the view advances on the test
// clock, so each turn yields to both.
Future<void> _until(WidgetTester tester, bool Function() holds) async {
  for (var turn = 0; !holds(); turn++) {
    if (turn == 100) {
      fail('the expected state never came');
    }
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 10)),
    );
    await tester.pump(const Duration(milliseconds: 50));
  }
}

bool _shows(Finder finder) => finder.evaluate().isNotEmpty;

class _CountingUsageAction extends UsageAction {
  var collects = 0;

  @override
  Future<void> collect() async => collects++;
}

void main() {
  setUp(() {
    usageDatabase = UsageDatabase(NativeDatabase.memory());
  });

  testWidgets('takes once as it is shown and each time it is shown again, and '
      'leaves the minutes to the app', (tester) async {
    final usage = _CountingUsageAction();
    final onTop = ValueNotifier(true);
    addTearDown(onTop.dispose);
    await tester.pumpWidget(
      TestApp(
        overrides: [
          packageIconSourceProvider.overrideWithValue(null),
          usageActionProvider.overrideWith(() => usage),
        ],
        child: ValueListenableBuilder(
          valueListenable: onTop,
          builder: (_, enabled, child) =>
              TickerMode(enabled: enabled, child: child!),
          child: const UsageView(),
        ),
      ),
    );
    await tester.pump();
    expect(usage.collects, 1);
    await tester.pump(const Duration(minutes: 5));
    expect(usage.collects, 1);

    onTop.value = false;
    await tester.pump();
    onTop.value = true;
    await tester.pump();
    await tester.pump();
    expect(usage.collects, 2);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pump();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    expect(usage.collects, 3);
    await tester.pump(const Duration(minutes: 5));
    expect(usage.collects, 3);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('a half percent proxied rounds up', (tester) async {
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(
      () => usageDatabase.ingest(1, [
        for (final (direct, up) in [(false, 29), (true, 171)])
          UsageSample(
            slot: noon.toUtc(),
            app: 'browser',
            domain: 'browser.example',
            host: '',
            node: direct ? 'DIRECT' : 'HK',
            direct: direct,
            up: up,
            down: 0,
          ),
      ]),
    );

    await tester.pumpWidget(
      TestApp(
        overrides: [packageIconSourceProvider.overrideWithValue(null)],
        child: const UsageView(),
      ),
    );
    await _until(tester, () => _shows(find.text('15%')));

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  for (final (size, delayed, visible, settled) in [
    (const Size(390, 844), false, 5, 10),
    (const Size(390, 844), true, 5, 10),
    (const Size(390, 420), false, 0, 5),
    (const Size(1100, 850), false, 15, 15),
  ]) {
    testWidgets(
      'usage starts with visible ranking sections at $size (delayed: $delayed)',
      (tester) async {
        addTearDown(usageDatabase.close);
        tester.view.physicalSize = size;
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);
        final ready = Completer<void>();
        if (!delayed) ready.complete();
        await tester.pumpWidget(
          TestApp(
            overrides: [
              packageIconSourceProvider.overrideWithValue(null),
              usageActionProvider.overrideWith(_CountingUsageAction.new),
              usageBarsProvider.overrideWith(
                (_, range) => Stream.value(
                  List.filled(range.barCount, const UsageSum(proxyDown: 1024)),
                ),
              ),
              usageTopProvider.overrideWith((_, args) async* {
                await ready.future;
                yield (
                  rows: [
                    for (var i = 0; i < 5; i++)
                      (name: '${args.$1.name}$i', up: 100, down: 100),
                  ],
                  count: 5,
                );
              }),
              for (var i = 0; i < 5; i++)
                appLabelProvider(
                  'app$i',
                ).overrideWithValue(const AsyncData(null)),
            ],
            child: const UsageView(),
          ),
        );
        final summary = find.byType(UsageSummary);
        if (delayed) {
          await tester.pump(const Duration(milliseconds: 100));
          expect(summary, findsNothing);
          ready.complete();
        }
        for (var i = 0; i < 5 && !_shows(summary); i++) {
          await tester.pump();
        }
        expect(summary, findsOneWidget);
        final rows = find.byType(UsageRankRow, skipOffstage: false);
        final initial = rows.evaluate().toSet();
        expect(initial.length, visible);
        if (visible == 5) {
          expect(
            tester.widgetList<UsageRankRow>(rows).map((row) => row.dimension),
            everyElement(UsageDimension.app),
          );
        }
        final chart = tester.getRect(summary);
        var rebuilds = 0;
        final previous = debugOnRebuildDirtyWidget;
        debugOnRebuildDirtyWidget = (element, _) {
          if (initial.contains(element)) rebuilds++;
        };
        addTearDown(() => debugOnRebuildDirtyWidget = previous);
        await tester.pumpAndSettle();
        expect(rows.evaluate().toSet(), containsAll(initial));
        expect(rebuilds, 0);
        expect(tester.getRect(summary), chart);
        expect(rows, findsNWidgets(settled));

        await tester.pumpWidget(const SizedBox.shrink());
        await tester.pump(const Duration(seconds: 1));
      },
    );
  }

  testWidgets('shows the totals and rankings of the period', (tester) async {
    tester.view.physicalSize = const Size(400, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(
      () => usageDatabase.ingest(1, [
        _sample(noon, 'browser'),
        _sample(noon, 'mail', direct: true),
      ]),
    );

    await tester.pumpWidget(
      TestApp(
        overrides: [packageIconSourceProvider.overrideWithValue(null)],
        child: const UsageView(),
      ),
    );
    await _settle(tester);

    expect(find.text('4 KB'), findsWidgets);
    expect(find.text('50%'), findsOneWidget);
    expect(find.text('browser'), findsOneWidget);
    expect(find.text('mail.example'), findsOneWidget);
    expect(find.text('Direct'), findsWidgets);

    await tester.tap(find.text('Week'));
    await _settle(tester);

    expect(find.text('This week'), findsOneWidget);
    expect(find.text('browser'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('names an app by its label where it has one', (tester) async {
    tester.view.physicalSize = const Size(400, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(
      () => usageDatabase.ingest(1, [
        _sample(noon, 'com.example.mail'),
        _sample(noon, 'com.example.gone'),
        _sample(noon, ''),
      ]),
    );

    await tester.pumpWidget(
      TestApp(
        overrides: [
          packageIconSourceProvider.overrideWithValue(null),
          appLabelProvider(
            'com.example.mail',
          ).overrideWithValue(const AsyncData('Mail')),
          appLabelProvider(
            'com.example.gone',
          ).overrideWithValue(const AsyncData(null)),
        ],
        child: const UsageView(),
      ),
    );
    await _settle(tester);

    expect(find.text('Mail'), findsOneWidget);
    expect(find.text('com.example.mail'), findsNothing);
    expect(find.text('com.example.gone'), findsOneWidget);
    expect(find.text('Unknown'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  for (final (row, shown, hidden) in [
    (
      'browser',
      ['browser.example', 'HK', 'App details', '33% of total'],
      ['mail', 'mail.example', '.example', 'a.browser.example'],
    ),
    (
      'browser.example',
      ['browser', 'HK', 'a.browser.example', 'Domain details'],
      ['mail', 'Unknown'],
    ),
    ('HK', ['browser', 'browser.example', 'Unknown', '.example'], ['mail']),
    ('Unknown', ['.example', 'HK'], ['browser', 'browser.example']),
  ]) {
    testWidgets('a tap on $row opens what passed through it', (tester) async {
      tester.view.physicalSize = const Size(400, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final now = DateTime.now();
      final noon = DateTime(now.year, now.month, now.day, 12);
      await tester.runAsync(
        () => usageDatabase.ingest(1, [
          _sample(noon, 'browser'),
          _sample(noon, 'mail', direct: true),
          _sample(noon, ''),
        ]),
      );

      await tester.pumpWidget(
        TestApp(
          overrides: [packageIconSourceProvider.overrideWithValue(null)],
          child: const UsageView(),
        ),
      );
      await _until(tester, () => _shows(find.text(row)));
      expect(
        tester.widget<UsageFigures>(find.byType(UsageFigures)).ringSize,
        76,
      );
      await tester.tap(find.text(row));
      final sheet = find.byType(UsageDetailSheet);
      Finder inSheet(String text) =>
          find.descendant(of: sheet, matching: find.text(text));
      await _until(tester, () => _shows(inSheet(shown.first)));

      expect(sheet, findsOneWidget);
      expect(inSheet(row), findsWidgets);
      expect(inSheet('Today'), findsOneWidget);
      final figures = find.descendant(
        of: sheet,
        matching: find.byType(UsageFigures),
      );
      expect(tester.widget<UsageFigures>(figures).ringSize, 70);
      expect(inSheet('100%'), findsOneWidget);
      expect(inSheet('2 KB'), findsWidgets);
      for (final text in shown) {
        expect(inSheet(text), findsOneWidget, reason: text);
      }
      for (final text in hidden) {
        expect(inSheet(text), findsNothing, reason: text);
      }

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.runAsync(usageDatabase.close);
      await tester.pump(const Duration(seconds: 1));
    });
  }

  testWidgets('a day picked on the chart narrows the detail to it', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(400, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final semantics = tester.ensureSemantics();
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    final other = noon.add(Duration(days: noon.day == 1 ? 1 : -1));
    await tester.runAsync(
      () => usageDatabase.ingest(1, [
        _sample(noon, 'browser'),
        UsageSample(
          slot: other.toUtc(),
          app: 'browser',
          domain: 'old.example',
          host: '',
          node: 'HK',
          direct: false,
          up: 1024,
          down: 1024,
        ),
      ]),
    );

    await tester.pumpWidget(
      TestApp(
        overrides: [packageIconSourceProvider.overrideWithValue(null)],
        child: const UsageView(),
      ),
    );
    await _until(tester, () => _shows(find.text('Month')));
    await tester.tap(find.text('Month'));
    await _until(tester, () => _shows(find.text('old.example')));
    expect(find.text('browser.example'), findsOneWidget);

    await tester.tap(
      find.bySemanticsLabel(RegExp('^${DateFormat.MMMd('en').format(noon)} ')),
    );
    await _until(
      tester,
      () =>
          _shows(find.text('browser')) &&
          _shows(find.text('browser.example')) &&
          !_shows(find.text('old.example')),
    );
    await tester.tap(find.text('browser'));
    final sheet = find.byType(UsageDetailSheet);
    Finder inSheet(String text) =>
        find.descendant(of: sheet, matching: find.text(text));
    await _until(tester, () => _shows(inSheet('browser.example')));

    expect(inSheet('browser.example'), findsOneWidget);
    expect(inSheet('old.example'), findsNothing);
    expect(inSheet('2 KB'), findsWidgets);

    semantics.dispose();
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('an hour picked on the chart leaves the detail on its day', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(400, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final semantics = tester.ensureSemantics();
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(
      () => usageDatabase.ingest(1, [
        _sample(noon, 'browser'),
        UsageSample(
          slot: noon.subtract(const Duration(hours: 4)).toUtc(),
          app: 'browser',
          domain: 'early.example',
          host: '',
          node: 'HK',
          direct: false,
          up: 1024,
          down: 1024,
        ),
      ]),
    );

    await tester.pumpWidget(
      TestApp(
        overrides: [packageIconSourceProvider.overrideWithValue(null)],
        child: const UsageView(),
      ),
    );
    await _until(tester, () => _shows(find.text('early.example')));
    await tester.tap(
      find.bySemanticsLabel(
        RegExp('^${DateFormat.MMMd('en').format(noon)} 12:00'),
      ),
    );
    await _until(
      tester,
      () =>
          _shows(find.text('browser')) &&
          _shows(find.textContaining('Today, all day')),
    );
    await tester.tap(find.text('browser'));
    final sheet = find.byType(UsageDetailSheet);
    Finder inSheet(String text) =>
        find.descendant(of: sheet, matching: find.text(text));
    await _until(tester, () => _shows(inSheet('early.example')));

    expect(inSheet('Today, all day'), findsOneWidget);
    expect(inSheet('browser.example'), findsOneWidget);
    expect(inSheet('early.example'), findsOneWidget);

    semantics.dispose();
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets(
    'a write under an open detail keeps the widgets of the rows it left alone',
    (tester) async {
      tester.view.physicalSize = const Size(400, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final now = DateTime.now();
      final noon = DateTime(now.year, now.month, now.day, 12);
      await tester.runAsync(
        () => usageDatabase.ingest(1, [
          for (var i = 0; i < 3; i++) _sample(noon, 'browser'),
          for (var i = 0; i < 2; i++) _sample(noon, 'mail'),
          _sample(noon, 'chat'),
        ]),
      );

      await tester.pumpWidget(
        TestApp(
          overrides: [packageIconSourceProvider.overrideWithValue(null)],
          child: const UsageView(),
        ),
      );
      await _until(tester, () => _shows(find.text('chat')));
      await tester.tap(find.text('browser'));
      final sheet = find.byType(UsageDetailSheet);
      Map<String, UsageRankRow> underneath() => {
        for (final element
            in find.byType(UsageRankRow, skipOffstage: false).evaluate())
          if (find
              .descendant(of: sheet, matching: find.byWidget(element.widget))
              .evaluate()
              .isEmpty)
            '${(element.widget as UsageRankRow).dimension.name} '
                    '${(element.widget as UsageRankRow).rank.name}':
                element.widget as UsageRankRow,
      };
      const expected = {
        'app browser',
        'app mail',
        'app chat',
        'domain browser.example',
        'domain mail.example',
        'domain chat.example',
        'node HK',
      };
      await _until(
        tester,
        () =>
            _shows(
              find.descendant(
                of: sheet,
                matching: find.text('browser.example'),
              ),
            ) &&
            underneath().keys.toSet().containsAll(expected),
      );

      expect(sheet, findsOneWidget);
      final before = underneath();
      expect(before.keys.toSet(), expected);

      await tester.runAsync(
        () => usageDatabase.ingest(2, [
          UsageSample(
            slot: noon.toUtc(),
            app: 'mail',
            domain: 'mail.example',
            host: '',
            node: 'JP',
            direct: false,
            up: 1,
            down: 0,
          ),
        ]),
      );
      bool grew(Map<String, UsageRankRow> rows, String key) =>
          rows[key]?.rank.up == before[key]!.rank.up + 1;
      await _until(tester, () {
        final rows = underneath();
        return rows.containsKey('node JP') &&
            grew(rows, 'app mail') &&
            grew(rows, 'domain mail.example');
      });

      final after = underneath();
      expect(after.keys, containsAll(before.keys));
      expect(after.keys.toSet().difference(before.keys.toSet()), {'node JP'});
      expect(
        {
          for (final key in before.keys)
            if (!identical(before[key], after[key])) key,
        },
        {'app mail', 'domain mail.example'},
      );

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.runAsync(usageDatabase.close);
      await tester.pump(const Duration(seconds: 1));
    },
  );

  testWidgets('a switch of period keeps the page drawn while it reads', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(400, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(
      () => usageDatabase.ingest(1, [_sample(noon, 'browser')]),
    );

    await tester.pumpWidget(
      TestApp(
        overrides: [packageIconSourceProvider.overrideWithValue(null)],
        child: const UsageView(),
      ),
    );
    await _until(tester, () => _shows(find.text('browser')));
    await tester.tap(find.text('Week'));
    await tester.pump();

    expect(find.text('browser'), findsOneWidget);
    expect(find.text('browser.example'), findsOneWidget);
    await _until(tester, () => _shows(find.text('This week')));

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('a page reopened shows the period last picked at its newest', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(400, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final container = ProviderContainer(
      overrides: [packageIconSourceProvider.overrideWithValue(null)],
    );
    addTearDown(container.dispose);
    container.listen(appSettingProvider, (_, _) {}, fireImmediately: true);

    Future<void> open() async {
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(child: UsageView()),
        ),
      );
      await _settle(tester);
    }

    await open();
    await tester.tap(find.text('Month'));
    await _until(tester, () => _shows(find.text('This month')));
    await tester.tap(find.byTooltip('Previous'));
    await _settle(tester);
    expect(find.text('This month'), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await open();

    expect(container.read(appSettingProvider).usagePeriod, UsagePeriod.month);
    expect(find.text('This month'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('the names folded together open nothing', (tester) async {
    tester.view.physicalSize = const Size(400, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(
      () => usageDatabase.ingest(1, [
        UsageSample(
          slot: noon.toUtc(),
          app: 'browser',
          domain: '',
          host: '',
          node: 'HK',
          direct: false,
          up: 1024,
          down: 1024,
        ),
      ]),
    );

    await tester.pumpWidget(
      TestApp(
        overrides: [packageIconSourceProvider.overrideWithValue(null)],
        child: const UsageView(),
      ),
    );
    await _until(tester, () => _shows(find.text('Other')));
    await tester.tap(find.text('Other'));
    await _settle(tester);

    expect(find.byType(UsageDetailSheet), findsNothing);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });

  for (final history in [false, true]) {
    final state = history ? 'keeps its history' : 'is empty';
    testWidgets('a page not recording $state and turns it on', (tester) async {
      tester.view.physicalSize = const Size(400, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final now = DateTime.now();
      final noon = DateTime(now.year, now.month, now.day, 12);
      if (history) {
        await tester.runAsync(
          () => usageDatabase.ingest(1, [_sample(noon, 'browser')]),
        );
      }

      await tester.pumpWidget(
        TestApp(
          overrides: [
            appSettingProvider.overrideWithBuild(
              (_, _) => const AppSettingProps(trafficStatistics: false),
            ),
            packageIconSourceProvider.overrideWithValue(null),
          ],
          child: const UsageView(),
        ),
      );
      await _until(
        tester,
        () => _shows(find.text('Traffic statistics are off')),
      );

      expect(find.text('Week'), history ? findsOneWidget : findsNothing);
      if (history) {
        await _until(tester, () => _shows(find.text('browser')));
      }

      await tester.tap(find.text('Turn on'));
      await _until(tester, () => _shows(find.text('Week')));
      await _settle(tester);

      expect(find.text('Traffic statistics are off'), findsNothing);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.runAsync(usageDatabase.close);
      await tester.pump(const Duration(seconds: 1));
    });
  }

  for (final failing in [false, true]) {
    testWidgets('a tap on the chart left from the last period does nothing '
        'while the next one reads (rankings ${failing ? 'failing' : 'read'})', (
      tester,
    ) async {
      addTearDown(usageDatabase.close);
      tester.view.physicalSize = const Size(400, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final semantics = tester.ensureSemantics();
      final week = Completer<void>();
      await tester.pumpWidget(
        TestApp(
          overrides: [
            packageIconSourceProvider.overrideWithValue(null),
            usageActionProvider.overrideWith(_CountingUsageAction.new),
            usageBarsProvider.overrideWith(
              (_, range) => Stream.value(
                List.filled(range.barCount, const UsageSum(proxyDown: 1024)),
              ),
            ),
            usageTopProvider.overrideWith((_, args) async* {
              if (args.$2 != args.$3) {
                await week.future;
                if (failing) {
                  throw StateError('unreadable');
                }
              }
              yield (rows: const <UsageRank>[], count: 0);
            }),
          ],
          child: const UsageView(),
        ),
      );
      await _until(tester, () => _shows(find.byType(UsageSummary)));
      UsageSummary summary() =>
          tester.widget<UsageSummary>(find.byType(UsageSummary));
      expect(summary().range.period, UsagePeriod.day);

      await tester.tap(find.text('Week'));
      await tester.pump();
      final hour = find.bySemanticsLabel(RegExp(r' 12:00 – 13:00, '));
      expect(hour, findsOneWidget);
      await tester.tap(hour);
      await tester.pump();
      expect(summary().range.period, UsagePeriod.day);
      expect(summary().selected, isNull);

      week.complete();
      await _until(tester, () => summary().range.period == UsagePeriod.week);
      expect(summary().selected, isNull);
      final day = find.bySemanticsLabel(
        RegExp(
          '^${DateFormat.MMMd('en').format(summary().range.dateOfBar(2))} ',
        ),
      );
      await tester.tap(day);
      await _until(tester, () => summary().selected == 2);

      semantics.dispose();
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump(const Duration(seconds: 1));
    });
  }

  testWidgets('a detail that cannot be read says so', (tester) async {
    tester.view.physicalSize = const Size(400, 1600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(usageDatabase.close);
    usageDatabase = _UnreadableSums(NativeDatabase.memory());
    await tester.runAsync(
      () => usageDatabase.ingest(1, [_sample(noon, 'browser')]),
    );

    await tester.pumpWidget(
      TestApp(
        overrides: [packageIconSourceProvider.overrideWithValue(null)],
        child: const UsageView(),
      ),
    );
    await _until(tester, () => _shows(find.text('browser')));
    await tester.tap(find.text('browser'));
    final sheet = find.byType(UsageDetailSheet);
    await _until(
      tester,
      () => _shows(find.descendant(of: sheet, matching: find.text('Error'))),
    );

    expect(
      find.descendant(of: sheet, matching: find.text('Error')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: sheet, matching: find.text('browser.example')),
      findsNothing,
    );

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.runAsync(usageDatabase.close);
    await tester.pump(const Duration(seconds: 1));
  });
}

class _UnreadableSums extends UsageDatabase {
  _UnreadableSums(super.executor);

  @override
  Future<Map<int, UsageSum>> daysOf(UsageItem item, int from, int to) async =>
      throw StateError('unreadable');
}
