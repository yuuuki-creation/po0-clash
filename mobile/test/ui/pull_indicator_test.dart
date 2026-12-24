import 'dart:async';

import 'package:fl_clash/ui/icons/icons.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

void main() {
  Future<void> checkStillHold(
    WidgetTester tester,
    Glyph? glyph,
    String label,
  ) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    final task = Completer<void>();
    await tester.pumpWidget(
      HostApp(
        home: MediaQuery(
          data: const MediaQueryData(disableAnimations: true),
          child: RefreshScrollView(
            controller: controller,
            glyph: glyph,
            label: label,
            onRefresh: () => task.future,
            padding: EdgeInsets.zero,
            semanticChildCount: 1,
            sliver: const SliverToBoxAdapter(child: Text('Row')),
          ),
        ),
      ),
    );
    final indicator = find.descendant(
      of: find.byType(SliverRefresh, skipOffstage: false),
      matching: find.byType(CustomPaint, skipOffstage: false),
      skipOffstage: false,
    );
    final rest = tester.getTopLeft(find.text('Row'));
    await tester.drag(find.text('Row'), const Offset(0, 200));
    await tester.pumpAndSettle(
      const Duration(milliseconds: 50),
      EnginePhase.sendSemanticsUpdate,
      const Duration(seconds: 3),
    );
    expect(indicator, findsOneWidget);
    expect(find.bySemanticsLabel(label), findsOneWidget);
    task.complete();
    await tester.pumpAndSettle();
    expect(indicator, findsNothing);
    expect(tester.getTopLeft(find.text('Row')), rest);
  }

  testWidgets(
    'reduced motion holds a static, labelled bolt until done',
    (tester) => checkStillHold(tester, AppGlyphs.bolt, 'Delay test'),
  );
  testWidgets(
    'reduced motion holds a static, labelled page indicator until done',
    (tester) => checkStillHold(tester, null, 'Update'),
  );

  testWidgets('rapid re-arming settles and leaves no active animation', (
    tester,
  ) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    await tester.pumpWidget(
      HostApp(
        home: RefreshScrollView(
          controller: controller,
          glyph: AppGlyphs.bolt,
          label: 'Delay test',
          onRefresh: () async {},
          padding: EdgeInsets.zero,
          semanticChildCount: 1,
          sliver: const SliverToBoxAdapter(child: Text('Proxy')),
        ),
      ),
    );
    final rest = tester.getRect(find.text('Proxy'));
    for (var i = 0; i < 15; i++) {
      controller.jumpTo(-100);
      await tester.pump();
      controller.jumpTo(0);
      await tester.pump();
    }
    await tester.pumpAndSettle();
    expect(tester.getRect(find.text('Proxy')), rest);
    expect(tester.takeException(), isNull);
  });
}
