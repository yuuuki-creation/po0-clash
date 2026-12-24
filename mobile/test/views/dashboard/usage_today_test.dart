import 'package:drift/native.dart';
import 'package:fl_clash/database/usage.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/dashboard/layout.dart';
import 'package:fl_clash/views/dashboard/widgets/card.dart';
import 'package:fl_clash/views/dashboard/widgets/usage_today.dart';
import 'package:fl_clash/views/usage/usage.dart';
import 'package:fl_clash/views/usage/usage_summary.dart';
import 'package:flutter/gestures.dart' show PointerDeviceKind;
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../../helpers/host_scaffold.dart';
import '../../helpers/test_app.dart';

UsageSample _sample(DateTime slot, {bool direct = false, int up = 1024}) =>
    UsageSample(
      slot: slot.toUtc(),
      app: 'browser',
      domain: 'browser.example',
      host: '',
      node: direct ? 'DIRECT' : 'HK',
      direct: direct,
      up: up,
      down: 1024,
    );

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

Future<void> _pumpCard(
  WidgetTester tester, {
  bool recording = true,
  double width = 380,
  double? height,
  DashboardDensity density = DashboardDensity.mobile,
}) async {
  await tester.pumpWidget(
    TestApp(
      locale: const Locale('en'),
      overrides: [
        appSettingProvider.overrideWithBuild(
          (_, _) => AppSettingProps(trafficStatistics: recording),
        ),
        packageIconSourceProvider.overrideWithValue(null),
      ],
      child: HostScaffold(
        body: Align(
          alignment: Alignment.topLeft,
          child: SizedBox(
            width: width,
            height: height,
            child: DashboardDensityScope(
              density: density,
              scale: 1,
              child: const UsageTodayCard(),
            ),
          ),
        ),
      ),
    ),
  );
}

Future<void> _close(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox.shrink());
  await tester.runAsync(usageDatabase.close);
  await tester.pump(const Duration(seconds: 1));
}

void main() {
  setUp(() {
    usageDatabase = UsageDatabase(NativeDatabase.memory());
  });

  testWidgets('the card shows today alone and follows new writes', (
    tester,
  ) async {
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(
      () => usageDatabase.ingest(1, [
        _sample(noon),
        _sample(noon, direct: true),
        _sample(noon.subtract(const Duration(days: 1)), up: 1 << 20),
      ]),
    );

    await _pumpCard(tester);
    await _until(tester, () => _shows(find.text('4 KB')));

    expect(find.textContaining('Proxy'), findsNothing);
    expect(find.byType(UsageBar), findsNWidgets(7));
    final totalRect = tester.getRect(find.text('4 KB'));
    final todayRect = tester.getRect(find.text('Today'));
    final firstBarRect = tester.getRect(find.byType(UsageBar).first);
    expect(todayRect.top, greaterThanOrEqualTo(totalRect.bottom));
    expect(firstBarRect.left, greaterThanOrEqualTo(totalRect.right));

    await tester.runAsync(
      () => usageDatabase.ingest(2, [_sample(noon, up: 2048)]),
    );
    await _until(tester, () => _shows(find.text('7 KB')));

    expect(find.textContaining('Proxy'), findsNothing);

    await _close(tester);
  });

  testWidgets('a day without traffic shows zero', (tester) async {
    await _pumpCard(tester, width: 328);
    await _until(tester, () => _shows(find.text('0 B')));

    expect(find.text('Today'), findsOneWidget);
    expect(find.byType(UsageBar), findsNWidgets(7));
    expect(tester.takeException(), isNull);

    await _close(tester);
  });

  testWidgets('a stopped card hides the numbers and turns recording on', (
    tester,
  ) async {
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(() => usageDatabase.ingest(1, [_sample(noon)]));

    await _pumpCard(tester, recording: false);
    final stopped = tester.getSize(find.byType(UsageTodayCard));

    expect(find.text('Disabled'), findsOneWidget);
    expect(find.byType(UsageBar), findsNothing);

    await tester.tap(find.text('Turn on'));
    await _until(tester, () => _shows(find.text('2 KB')));

    expect(find.byType(UsageView), findsNothing);
    expect(tester.getSize(find.byType(UsageTodayCard)), stopped);

    await _close(tester);
  });

  testWidgets('a cell of the desktop grid fits today and the week', (
    tester,
  ) async {
    final now = DateTime.now();
    final noon = DateTime(now.year, now.month, now.day, 12);
    await tester.runAsync(
      () =>
          usageDatabase.ingest(1, [_sample(noon), _sample(noon, direct: true)]),
    );

    await _pumpCard(
      tester,
      width: 193,
      height: 152,
      density: DashboardDensity.compact,
    );
    await _until(tester, () => _shows(find.text('4 KB')));

    expect(find.textContaining('Proxy'), findsNothing);
    expect(find.byType(UsageBar), findsNWidgets(7));
    expect(
      find.descendant(
        of: find.byType(DashboardCardHeader),
        matching: find.text('Today'),
      ),
      findsNothing,
    );
    final totalRect = tester.getRect(find.text('4 KB'));
    final todayRect = tester.getRect(find.text('Today'));
    expect(todayRect.left, greaterThanOrEqualTo(totalRect.right));
    expect(todayRect.top, lessThan(totalRect.bottom));
    final card = tester.getRect(find.byType(UsageTodayCard));
    for (final bar in tester.widgetList(find.byType(UsageBar))) {
      expect(
        card.contains(tester.getRect(find.byWidget(bar)).bottomRight),
        isTrue,
      );
    }
    expect(tester.takeException(), isNull);

    await _close(tester);
  });

  testWidgets('a stopped cell of the desktop grid keeps its notice and its '
      'button inside', (tester) async {
    await _pumpCard(
      tester,
      recording: false,
      width: 193,
      height: 152,
      density: DashboardDensity.compact,
    );
    await tester.pump();

    final card = tester.getRect(find.byType(UsageTodayCard));
    expect(card.size, const Size(193, 152));
    expect(find.text('Disabled'), findsOneWidget);
    expect(
      card.contains(tester.getRect(find.text('Turn on')).bottomRight),
      isTrue,
    );
    expect(tester.takeException(), isNull);

    await _close(tester);
  });

  for (final recording in [false, true]) {
    testWidgets('compact details support hover and keyboard with recording '
        '$recording', (tester) async {
      await _pumpCard(
        tester,
        recording: recording,
        width: 193,
        height: 152,
        density: DashboardDensity.compact,
      );
      if (recording) {
        await _until(tester, () => _shows(find.byType(UsageBar)));
      }
      final title = tester.renderObject<RenderParagraph>(
        find.text('Traffic usage'),
      );
      expect(title.didExceedMaxLines, isFalse);

      final details = find.byType(DashboardIconButton);
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      await mouse.moveTo(
        tester.getRect(details).centerRight - const Offset(1, 0),
      );
      await tester.pumpAndSettle();
      expect(find.text('Traffic usage details'), findsOneWidget);
      await mouse.removePointer();
      await tester.pumpAndSettle();

      final glyph = find.descendant(
        of: details,
        matching: find.byType(GlyphIcon),
      );
      final focus = Focus.of(tester.element(glyph));
      focus.requestFocus();
      await tester.pump();
      expect(focus.hasPrimaryFocus, isTrue);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await _until(tester, () => _shows(find.byType(UsageView)));
      expect(find.byType(UsageView), findsOneWidget);
      await _close(tester);
    });
  }

  testWidgets('a tap on the card opens the statistics', (tester) async {
    await _pumpCard(tester);
    await _until(tester, () => _shows(find.text('0 B')));

    await tester.tap(find.byType(DashboardCardHeader));
    await _until(tester, () => _shows(find.byType(UsageView)));

    await _close(tester);
  });

  testWidgets('a day that cannot be read says so', (tester) async {
    await tester.runAsync(usageDatabase.close);
    usageDatabase = _UnreadableDays(NativeDatabase.memory());

    await _pumpCard(tester);
    await _until(tester, () => _shows(find.text('Error')));

    await _close(tester);
  });
}

class _UnreadableDays extends UsageDatabase {
  _UnreadableDays(super.executor);

  @override
  Future<Map<int, UsageSum>> days(int from, int to) async =>
      throw Exception('unreadable');
}
