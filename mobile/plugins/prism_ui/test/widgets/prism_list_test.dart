import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/list.dart';
import 'package:prism_ui/prism_list.dart';
import '../helpers/host_scaffold.dart';
import '../helpers/test_app.dart';

void main() {
  Widget buildList({
    required int itemCount,
    required void Function(int from, int to) onReorderItem,
    ScrollController? controller,
    void Function(int index)? onBuild,
  }) {
    return HostApp(
      home: HostScaffold(
        body: CustomScrollView(
          controller: controller,
          slivers: [
            SliverPrismReorderableList(
              itemCount: itemCount,
              onReorderItem: onReorderItem,
              itemBuilder: (_, index) {
                onBuild?.call(index);
                return ReorderableDragStartListener(
                  key: ValueKey(index),
                  index: index,
                  child: SizedBox(height: 50, child: Text('item $index')),
                );
              },
            ),
          ],
        ),
      ),
    );
  }

  testWidgets('dragging a row reports the move', (tester) async {
    final moves = <(int, int)>[];
    await tester.pumpWidget(
      buildList(
        itemCount: 5,
        onReorderItem: (from, to) => moves.add((from, to)),
      ),
    );

    final drag = await tester.startGesture(
      tester.getCenter(find.text('item 0')),
    );
    await tester.pump();
    await drag.moveBy(const Offset(0, 170));
    await tester.pump();
    await drag.up();
    await tester.pumpAndSettle();

    expect(moves, [(0, 2)]);
  });

  testWidgets('a far jump builds only the rows it lands on', (tester) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    final built = <int>{};
    await tester.pumpWidget(
      buildList(
        itemCount: 3000,
        controller: controller,
        onReorderItem: (_, _) {},
        onBuild: built.add,
      ),
    );

    built.clear();
    controller.jumpTo(controller.position.maxScrollExtent / 2);
    await tester.pump();

    expect(built, isNotEmpty);
    expect(built.length, lessThan(100));
  });

  testWidgets('a far jump lays out only the rows it lands on', (tester) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    final built = <int>{};
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: PrismListView(
          controller: controller,
          itemCount: 10000,
          gap: 8,
          estimatedItemExtent: 100,
          itemBuilder: (_, index) {
            built.add(index);
            return SizedBox(
              height: index.isEven ? 80 : 120,
              child: Text('$index'),
            );
          },
        ),
      ),
    );

    built.clear();
    controller.jumpTo(controller.position.maxScrollExtent / 2);
    await tester.pump();

    expect(built, isNotEmpty);
    expect(built.length, lessThan(100));
  });

  testWidgets('the gaps between rows do not misjudge the list', (tester) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: PrismListView(
          controller: controller,
          itemCount: 200,
          gap: 8,
          estimatedItemExtent: 100,
          itemBuilder: (_, index) =>
              SizedBox(height: 100, child: Text('$index')),
        ),
      ),
    );
    final viewport = controller.position.viewportDimension;
    const extent = 200 * 100 + 199 * 8;

    expect(controller.position.maxScrollExtent, extent - viewport);

    controller.jumpTo(controller.position.maxScrollExtent);
    await tester.pump();

    expect(controller.position.maxScrollExtent, extent - viewport);
    expect(controller.offset, controller.position.maxScrollExtent);
  });

  testWidgets('a fractional inset above the list does not anchor it at the '
      'end', (tester) async {
    tester.view.physicalSize = const Size(1184, 2560);
    tester.view.devicePixelRatio = 3;
    addTearDown(tester.view.reset);
    final controller = ScrollController();
    addTearDown(controller.dispose);
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: CustomScrollView(
          controller: controller,
          slivers: [
            const SliverPadding(padding: EdgeInsets.only(top: 85.2 / 3)),
            SliverPrismList(
              itemCount: 3,
              anchorAtEnd: true,
              itemBuilder: (_, index) =>
                  SizedBox(height: 400, child: Text('$index')),
            ),
          ],
        ),
      ),
    );

    expect(controller.offset, 0);
    expect(controller.position.maxScrollExtent, greaterThan(0));
  });

  testWidgets('a list anchored at its end keeps the end in view as rows '
      'settle', (tester) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: PrismListView(
          controller: controller,
          itemCount: 200,
          estimatedItemExtent: 50,
          anchorAtEnd: true,
          itemBuilder: (_, index) =>
              SizedBox(height: 100, child: Text('$index')),
        ),
      ),
    );

    controller.jumpTo(controller.position.maxScrollExtent);
    await tester.pump();

    expect(controller.offset, controller.position.maxScrollExtent);
    expect(find.text('199'), findsOneWidget);
  });

  testWidgets('a keyed move across an end-anchored list skips the gap '
      'and preserves the reordered rows', (tester) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    final ids = List.generate(1000, (i) => i);
    final built = <int>{};
    Widget list() => Directionality(
      textDirection: TextDirection.ltr,
      child: PrismListView(
        controller: controller,
        anchorAtEnd: true,
        estimatedItemExtent: 50,
        itemCount: ids.length,
        findChildIndexCallback: (key) =>
            ids.indexOf((key as ValueKey<int>).value),
        itemBuilder: (_, index) {
          built.add(index);
          final id = ids[index];
          return StatefulBuilder(
            key: ValueKey(id),
            builder: (_, _) =>
                SizedBox(height: id.isEven ? 40 : 60, child: Text('row $id')),
          );
        },
      ),
    );

    await tester.pumpWidget(list());
    controller.jumpTo(controller.position.maxScrollExtent);
    await tester.pumpAndSettle();
    final row = find.byKey(const ValueKey(999));
    final state = tester.state(row);
    final mounted = tester
        .widgetList(find.byType(StatefulBuilder, skipOffstage: false))
        .length;

    built.clear();
    ids[497] = 997;
    ids[997] = 497;
    ids[998] = 999;
    ids[999] = 998;
    await tester.pumpWidget(list());
    await tester.pumpAndSettle();

    expect(tester.state(row), same(state));
    expect(find.text('row 497'), findsOneWidget);
    expect(
      tester.getTopLeft(row).dy,
      lessThan(tester.getTopLeft(find.text('row 998')).dy),
    );
    expect(controller.offset, controller.position.maxScrollExtent);
    expect(built.length, lessThanOrEqualTo(mounted * 2));

    final position = tester.getRect(row);
    ids[0] = 996;
    ids[996] = 0;
    await tester.pumpWidget(list());
    await tester.pumpAndSettle();

    expect(tester.state(row), same(state));
    expect(controller.offset, controller.position.maxScrollExtent);
    expect(tester.getRect(row), position);

    controller.jumpTo(controller.position.maxScrollExtent / 2);
    await tester.pumpAndSettle();
    final middle = find.byKey(const ValueKey(502));
    final middleState = tester.state(middle);
    final middleOffset = controller.offset;
    built.clear();
    ids[100] = 500;
    ids[500] = 100;
    await tester.pumpWidget(list());
    await tester.pumpAndSettle();

    expect(tester.state(middle), same(middleState));
    expect(controller.offset, middleOffset);
    expect(built.length, lessThanOrEqualTo(mounted * 2));

    controller.jumpTo(0);
    await tester.pumpAndSettle();
    final moving = find.byKey(const ValueKey(1));
    final movingState = tester.state(moving);
    ids[1] = ids.last;
    ids.last = 1;
    controller.jumpTo(controller.position.maxScrollExtent);
    await tester.pumpWidget(list());
    await tester.pumpAndSettle();

    expect(tester.state(moving), same(movingState));
    expect(controller.offset, controller.position.maxScrollExtent);
  });

  for (final shrink in [true, false]) {
    final scenario = shrink ? 'shrinking at the end' : 'crossing a kept row';
    testWidgets('a keyed row keeps its state when $scenario', (tester) async {
      final controller = ScrollController();
      addTearDown(controller.dispose);
      final ids = List.generate(100, (i) => i);
      Widget list() => Directionality(
        textDirection: TextDirection.ltr,
        child: PrismListView(
          controller: controller,
          scrollCacheExtent: const ScrollCacheExtent.pixels(0),
          anchorAtEnd: true,
          estimatedItemExtent: 50,
          itemCount: ids.length,
          findChildIndexCallback: (key) {
            final index = ids.indexOf((key as ValueKey<int>).value);
            return index < 0 ? null : index;
          },
          itemBuilder: (_, index) => _KeyedRow(key: ValueKey(ids[index])),
        ),
      );
      void swap(int i, int j) {
        final value = ids[i];
        ids[i] = ids[j];
        ids[j] = value;
      }

      await tester.pumpWidget(list());
      final kept = find.byKey(const ValueKey(25), skipOffstage: false);
      if (!shrink) {
        controller.jumpTo(1250);
        await tester.pumpAndSettle();
      }
      final cached = shrink ? null : tester.state(kept);
      controller.jumpTo(shrink ? 4400 : 3000);
      await tester.pumpAndSettle();
      if (cached != null) expect(tester.state(kept), same(cached));

      final row = find.byKey(ValueKey(shrink ? 89 : 61));
      final state = tester.state(row);
      expect(tester.getTopLeft(row).dy, 50);
      if (shrink) {
        swap(89, 85);
        swap(90, 0);
        ids.length = 96;
        controller.jumpTo(4200);
      } else {
        swap(60, 24);
        swap(61, 26);
        controller.jumpTo(1301);
      }
      await tester.pumpWidget(list());

      expect(tester.getTopLeft(row).dy, shrink ? 50 : -1);
      expect(tester.state(row), same(state));
      if (cached != null) expect(tester.state(kept), same(cached));
    });
  }

  Widget variableList(
    ScrollController controller,
    List<int> ids,
    double Function(int) heightAt,
  ) => Directionality(
    textDirection: TextDirection.ltr,
    child: PrismListView(
      controller: controller,
      scrollCacheExtent: const ScrollCacheExtent.pixels(0),
      anchorAtEnd: true,
      estimatedItemExtent: 50,
      itemCount: ids.length,
      findChildIndexCallback: (key) =>
          ids.indexOf((key as ValueKey<int>).value),
      itemBuilder: (_, index) => StatefulBuilder(
        key: ValueKey(ids[index]),
        builder: (_, _) => SizedBox(height: heightAt(index)),
      ),
    ),
  );

  testWidgets('a row moved before the tail stays mounted when a preceding '
      'row grows', (tester) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    final ids = List.generate(100, (i) => i);
    await tester.pumpWidget(variableList(controller, ids, (_) => 50));
    controller.jumpTo(4400);
    await tester.pumpAndSettle();
    final row = find.byKey(const ValueKey(89));
    final state = tester.state(row);
    expect(tester.getTopLeft(row).dy, 50);

    ids[86] = 89;
    ids[89] = 86;
    ids[0] = 90;
    ids[90] = 0;
    await tester.pumpWidget(
      variableList(controller, ids, (index) => index == 0 ? 150 : 50),
    );

    expect(state.mounted, isTrue);
    expect(tester.state(row), same(state));
    expect(tester.getTopLeft(row).dy, 0);
    controller.jumpTo(4300);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(row).dy, 100);
    expect(tester.state(row), same(state));
  });

  testWidgets('moving a tall row out of the tail preserves its neighbors', (
    tester,
  ) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    final ids = List.generate(100, (i) => i);
    Widget list() =>
        variableList(controller, ids, (index) => ids[index] == 90 ? 350 : 50);
    await tester.pumpWidget(list());
    controller.jumpTo(controller.position.maxScrollExtent);
    await tester.pumpAndSettle();
    final row = find.byKey(const ValueKey(91));
    final state = tester.state(row);
    ids[0] = 90;
    ids[90] = 0;
    await tester.pumpWidget(list());
    await tester.pumpAndSettle();

    expect(tester.getTopLeft(row).dy, 150);
    expect(tester.state(row), same(state));
  });

  testWidgets('a fixed row extent places a jump exactly', (tester) async {
    final controller = ScrollController();
    addTearDown(controller.dispose);
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: PrismListView(
          controller: controller,
          itemCount: 10000,
          itemExtent: 50,
          itemBuilder: (_, index) => Text('row $index'),
        ),
      ),
    );

    controller.jumpTo(5000 * 50);
    await tester.pump();

    expect(tester.getTopLeft(find.text('row 5000')).dy, 0);
  });

  testWidgets('the reorderable view lays its header and footer around the '
      'rows and reports a move', (tester) async {
    final moves = <(int, int)>[];
    await tester.pumpWidget(
      HostApp(
        home: HostScaffold(
          body: PrismReorderableListView(
            header: const SizedBox(height: 40, child: Text('header')),
            footer: 'footer',
            itemCount: 3,
            onReorderItem: (from, to) => moves.add((from, to)),
            proxyDecorator: (child, _, _) => child,
            itemBuilder: (_, index) => ReorderableDragStartListener(
              key: ValueKey(index),
              index: index,
              child: SizedBox(height: 50, child: Text('item $index')),
            ),
          ),
        ),
      ),
    );

    expect(tester.getTopLeft(find.text('item 0')).dy, 40);
    final footer = tester.getRect(find.byType(ListFooter));
    expect(footer.top, 40 + 3 * 50);
    expect(footer.bottom, tester.getRect(find.text('footer')).bottom);

    final drag = await tester.startGesture(
      tester.getCenter(find.text('item 0')),
    );
    await tester.pump();
    await drag.moveBy(const Offset(0, 170));
    await tester.pump();
    await drag.up();
    await tester.pumpAndSettle();

    expect(moves, [(0, 2)]);
  });
}

class _KeyedRow extends StatefulWidget {
  const _KeyedRow({required super.key});

  @override
  State<_KeyedRow> createState() => _KeyedRowState();
}

class _KeyedRowState extends State<_KeyedRow>
    with AutomaticKeepAliveClientMixin {
  @override
  bool get wantKeepAlive => widget.key == const ValueKey(25);

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return const SizedBox(height: 50);
  }
}
