import 'package:fl_clash/common/po0_whitelist.dart';
import 'package:fl_clash/views/po0_whitelist.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/test_app.dart';

void main() {
  testWidgets('a narrow phone opens the Chinese GGY editor from the list', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(340, 620);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      const TestApp(
        wrapInProviderScope: true,
        locale: Locale('zh'),
        child: Po0WhitelistView(),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('自动加白'), findsOneWidget);
    await tester.tap(find.text('添加').last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('GGY').first);
    await tester.pumpAndSettle();
    expect(find.text('流量查询链接'), findsOneWidget);
    expect(find.text('保存'), findsOneWidget);
    await tester.tap(find.text('取消').first);
    await tester.pumpAndSettle();
    expect(find.byType(WhitelistEditor), findsNothing);
  });

  testWidgets('creation switches between po0 and GGY inputs', (tester) async {
    await tester.pumpWidget(
      const TestApp(
        locale: Locale('en'),
        child: Center(child: WhitelistEditor()),
      ),
    );
    expect(find.text('po0 Token'), findsOneWidget);
    expect(find.textContaining('Check interval'), findsOneWidget);
    await tester.tap(find.text('GGY').first);
    await tester.pumpAndSettle();
    expect(find.text('Traffic query link'), findsOneWidget);
    expect(find.text('Whitelist query link'), findsOneWidget);
    expect(find.textContaining('Check interval'), findsNothing);
    expect(find.text('po0 Token'), findsNothing);
  });

  testWidgets('remaining rather than used bytes fill the bar', (tester) async {
    final entry =
        Po0WhitelistEntry(
            id: '1',
            name: '',
            value: 'test',
            kind: Po0WhitelistKind.ggyTraffic,
          )
          ..traffic = const Po0TrafficUsage(
            unlimited: false,
            totalGb: 100,
            usedGb: 30,
          );
    await tester.pumpWidget(
      TestApp(
        locale: const Locale('en'),
        child: WhitelistTraffic(entry: entry),
      ),
    );
    expect(find.textContaining('70.00 GB'), findsOneWidget);
    expect(
      tester
          .widget<LinearProgressIndicator>(find.byType(LinearProgressIndicator))
          .value,
      .7,
    );
  });

  testWidgets('editing masks the current token and keeps the provider fixed', (
    tester,
  ) async {
    final entry = Po0WhitelistEntry(
      id: '1',
      name: 'home',
      value: 'pgnfw_test',
      kind: Po0WhitelistKind.po0,
      slot: 3,
      intervalSecs: 25,
    );
    await tester.pumpWidget(
      TestApp(
        locale: const Locale('en'),
        child: Center(child: WhitelistEditor(entry: entry)),
      ),
    );
    final fields = tester
        .widgetList<TextField>(find.byType(TextField))
        .toList();
    expect(fields.map((field) => field.controller!.text), [
      'home',
      'pgnfw_test',
      '3',
      '25',
    ]);
    expect(fields[1].obscureText, isTrue);
    expect(find.text('GGY'), findsNothing);
  });
}
