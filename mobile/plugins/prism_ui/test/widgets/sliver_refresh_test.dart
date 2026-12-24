import 'dart:async';
import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/loading.dart';
import 'package:prism_ui/sliver_refresh.dart';

import '../helpers/test_app.dart';

void main() {
  late ScrollController controller;
  late Completer<void> task;
  late int calls;
  setUp(() {
    controller = ScrollController();
    calls = 0;
  });
  tearDown(() => controller.dispose());

  Future<void> mount(
    WidgetTester tester, {
    int count = 1,
    double top = 0,
  }) async {
    task = Completer<void>();
    await tester.pumpWidget(
      HostApp(
        home: RefreshScrollView(
          controller: controller,
          label: 'Refresh',
          refreshingLabel: 'Refreshing',
          onRefresh: () {
            calls++;
            return task.future;
          },
          padding: EdgeInsets.only(top: top),
          semanticChildCount: count,
          sliver: SliverFixedExtentList.builder(
            itemExtent: 60,
            itemCount: count,
            itemBuilder: (_, i) => Text('row $i'),
          ),
        ),
      ),
    );
    await tester.pump();
  }

  Future<TestGesture> pull(
    WidgetTester tester, {
    PointerDeviceKind kind = PointerDeviceKind.touch,
    TestGesture? gesture,
  }) async {
    final finger =
        gesture ??
        await tester.startGesture(const Offset(100, 100), kind: kind);
    for (var i = 0; i < 36; i++) {
      await finger.moveBy(const Offset(0, 8));
      await tester.pump(const Duration(milliseconds: 16));
    }
    expect(controller.offset, lessThan(-88));
    expect(calls, 0);
    return finger;
  }

  Future<void> advance(WidgetTester tester) async {
    for (var i = 0; i < 70; i++) {
      await tester.pump(const Duration(milliseconds: 16));
    }
  }

  final indicator = find.byType(ActivityIndicator);
  RenderSliver geometryOf(WidgetTester tester) =>
      tester.renderObject(find.byType(SliverRefresh, skipOffstage: false));
  double rowTop(WidgetTester tester) =>
      tester.getTopLeft(find.text('row 0')).dy;
  for (final kind in [PointerDeviceKind.mouse, PointerDeviceKind.trackpad]) {
    testWidgets('${kind.name} submits once on rebound', (tester) async {
      await mount(tester);
      await (await pull(tester, kind: kind)).up();
      await advance(tester);
      expect(calls, 1);
      task.complete();
      await tester.pumpAndSettle();
    });
  }

  testWidgets('only the last finger releases the drag', (tester) async {
    await mount(tester);
    final first = await tester.startGesture(const Offset(100, 100));
    final second = await tester.startGesture(const Offset(200, 100));
    await pull(tester, gesture: second);
    await first.up();
    await tester.pump();
    expect(calls, 0);
    await second.up();
    await advance(tester);
    expect(calls, 1);
    task.complete();
    await tester.pumpAndSettle();
  });

  testWidgets('only the held indicator announces refresh', (tester) async {
    await mount(tester);
    final finger = await pull(tester);
    final node = tester.getSemantics(indicator);
    expect(node, isSemantics(label: 'Refresh', isLiveRegion: false));
    await finger.up();
    await advance(tester);
    expect(tester.getSemantics(indicator).id, node.id);
    expect(node, isSemantics(label: 'Refreshing', isLiveRegion: true));
    task.complete();
    await tester.pumpAndSettle();
    expect(find.bySemanticsLabel('Refreshing'), findsNothing);
  });

  testWidgets('returning below the threshold before release cancels', (
    tester,
  ) async {
    await mount(tester);
    final finger = await pull(tester);
    await finger.moveBy(const Offset(0, -90));
    await tester.pump();
    expect(controller.offset, greaterThan(-88));
    await finger.up();
    await advance(tester);
    expect(calls, 0);
    expect(controller.offset, 0);
  });

  testWidgets('a cancelled pointer never submits a deep pull', (tester) async {
    await mount(tester);
    final finger = await pull(tester);
    await finger.cancel();
    await advance(tester);
    expect(calls, 0);
    expect(indicator, findsNothing);
    await (await pull(tester)).up();
    await advance(tester);
    expect(calls, 1);
    task.complete();
    await tester.pumpAndSettle();
  });

  testWidgets('hold occupies real extent and scrolls off with the list', (
    tester,
  ) async {
    await mount(tester, count: 40, top: 64);
    final rest = rowTop(tester);
    final finger = await pull(tester);
    expect(
      tester.getBottomLeft(indicator).dy,
      lessThanOrEqualTo(rowTop(tester)),
    );
    expect(tester.getTopLeft(indicator).dy, greaterThanOrEqualTo(rest));
    await finger.up();
    await advance(tester);
    expect(calls, 1);
    expect(indicator, findsOneWidget);
    final held = geometryOf(tester).geometry!;
    expect(held.scrollExtent, 72);
    expect(held.layoutExtent, 72);
    expect(rowTop(tester), closeTo(rest + 72, 0.1));
    await tester.drag(find.text('row 5'), const Offset(0, -240));
    await advance(tester);
    expect(geometryOf(tester).geometry!.layoutExtent, 0);
    expect(indicator, findsNothing);
    expect(task.isCompleted, isFalse);
    final before = tester.getTopLeft(find.text('row 6'));
    task.complete();
    await advance(tester);
    expect(tester.getTopLeft(find.text('row 6')), before);
    expect(geometryOf(tester).geometry!.scrollExtent, 0);
  });

  testWidgets(
    'a short held list clips the partly scrolled refresh row and bounces back',
    (tester) async {
      await mount(tester);
      await (await pull(tester)).up();
      await advance(tester);
      final viewport = tester.renderObject<RenderViewport>(
        find.byType(Viewport),
      );
      final refresh = geometryOf(tester);
      expect(controller.position.maxScrollExtent, 0);
      final finger = await tester.startGesture(const Offset(100, 300));
      await finger.moveBy(const Offset(0, -36));
      await tester.pump();
      await finger.moveBy(const Offset(0, -36));
      await tester.pump();
      expect(
        refresh.geometry!.paintExtent,
        inExclusiveRange(0, refresh.geometry!.scrollExtent),
      );
      expect(viewport.lastChild!.geometry!.hasVisualOverflow, isFalse);
      expect(viewport.hasVisualOverflow, isTrue);
      await finger.up();
      await advance(tester);
      expect(controller.offset, 0);
      expect(rowTop(tester), 72);
      expect(viewport.hasVisualOverflow, isFalse);
      expect(indicator, findsOneWidget);
      task.complete();
      await tester.pumpAndSettle();
      expect(rowTop(tester), 0);
      expect(indicator, findsNothing);
    },
  );

  testWidgets('the grid retains its first card when refresh is toggled', (
    tester,
  ) async {
    Future<void> show(bool enabled) => tester.pumpWidget(
      HostApp(
        home: RefreshScrollView(
          controller: controller,
          padding: EdgeInsets.zero,
          semanticChildCount: 1,
          bounces: true,
          onRefresh: enabled ? () async {} : null,
          sliver: SliverGrid.count(
            crossAxisCount: 2,
            children: const [Text('card')],
          ),
        ),
      ),
    );
    await show(true);
    final card = tester.element(find.text('card'));
    await show(false);
    expect(tester.element(find.text('card')), same(card));
    await show(true);
    expect(tester.element(find.text('card')), same(card));
  });

  testWidgets('hold completes at the top and restores the first row', (
    tester,
  ) async {
    await mount(tester);
    final rest = rowTop(tester);
    await (await pull(tester)).up();
    await advance(tester);
    expect(rowTop(tester), closeTo(rest + 72, 0.1));
    task.complete();
    await advance(tester);
    expect(rowTop(tester), rest);
    expect(indicator, findsNothing);
  });

  testWidgets('screen reader refresh holds one task and survives disposal', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    await mount(tester);
    final node = tester.getSemantics(find.byType(CustomScrollView));
    final id = node.getSemanticsData().customSemanticsActionIds!.single;
    expect(CustomSemanticsAction.getAction(id)?.label, 'Refresh');
    for (var i = 0; i < 2; i++) {
      tester.semantics.performAction(
        find.semantics.byPredicate((other) => other.id == node.id),
        SemanticsAction.customAction,
        args: id,
      );
      await tester.pump();
    }
    expect(calls, 1);
    await tester.pumpWidget(const SizedBox.shrink());
    task.complete();
    await tester.pump();
    handle.dispose();
    expect(tester.takeException(), isNull);
  });

  testWidgets('a page removed before release cannot submit a refresh', (
    tester,
  ) async {
    await mount(tester);
    final finger = await pull(tester);
    await tester.pumpWidget(const SizedBox.shrink());
    await finger.up();
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(calls, 0);
  });
}
