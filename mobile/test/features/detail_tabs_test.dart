import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/test_app.dart';

void main() {
  late ProviderContainer container;

  setUp(() {
    container = ProviderContainer();
    globalState.container = container;
  });

  tearDown(() => container.dispose());

  Future<void> pumpTabs(
    WidgetTester tester,
    Size size,
    int count, {
    Widget? header,
  }) async {
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    container.read(viewSizeProvider.notifier).update((_) => size);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(
          child: DetailTabs(
            header: header,
            tabs: [
              for (var i = 0; i < count; i++)
                (
                  'Tab $i',
                  (context) => Padding(
                    padding: EdgeInsets.only(top: context.contentTopPadding),
                    child: Text('Body $i'),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
    await tester.pump();
  }

  final control = find.byType(SegmentedControl<int>);

  testWidgets('a phone spreads the tabs over its width', (tester) async {
    await pumpTabs(tester, const Size(390, 800), 3);

    final rect = tester.getRect(control);
    expect(rect.height, 44);
    expect(rect.width, greaterThan(300));
    expect(find.byType(SingleChildScrollView), findsNothing);
  });

  testWidgets('a desktop gives each tab at most 140 and does not scroll', (
    tester,
  ) async {
    await pumpTabs(tester, const Size(1400, 900), 3);

    expect(tester.getSize(control).width, 3 * 140);
    expect(tester.getTopLeft(control).dx, lessThan(60));
    expect(find.byType(SingleChildScrollView), findsNothing);
  });

  testWidgets('a pane too narrow for the tabs narrows the control to it', (
    tester,
  ) async {
    await pumpTabs(tester, const Size(800, 900), 6);

    final rect = tester.getRect(control);
    expect(rect.right, lessThanOrEqualTo(800));
    expect(rect.width, lessThan(6 * 140));
  });

  testWidgets('a drag switches the detail on release', (tester) async {
    await pumpTabs(tester, const Size(390, 800), 3);
    final gesture = await tester.startGesture(
      tester.getCenter(find.text('Tab 0')),
    );
    await gesture.moveTo(tester.getCenter(find.text('Tab 2')));
    await tester.pump(const Duration(milliseconds: 16));
    expect(find.text('Body 0'), findsOneWidget);
    await gesture.up();
    await tester.pumpAndSettle();
    expect(find.text('Body 2'), findsOneWidget);
  });

  testWidgets('a tap turns to the tab and its body shows', (tester) async {
    await pumpTabs(tester, const Size(1400, 900), 3);

    expect(find.text('Body 0'), findsOneWidget);
    await tester.tap(find.text('Tab 2'));
    await tester.pumpAndSettle();
    expect(find.text('Body 2'), findsOneWidget);
    expect(find.text('Body 0'), findsNothing);
  });

  testWidgets('the lens has room above and below the control', (tester) async {
    await pumpTabs(
      tester,
      const Size(390, 800),
      2,
      header: const SizedBox(key: ValueKey('header'), height: 20),
    );

    final top =
        tester.getTopLeft(control).dy -
        tester.getBottomLeft(find.byKey(const ValueKey('header'))).dy;
    final bottom = tester.getBottomLeft(control).dy;
    final body = tester.getTopLeft(find.text('Body 0')).dy;
    expect(top, greaterThanOrEqualTo(segmentedControlOverhangY));
    expect(body - bottom, greaterThanOrEqualTo(segmentedControlOverhangY));
  });
}
