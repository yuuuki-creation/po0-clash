import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

void main() {
  testWidgets('the dock cancels a press on a removed destination', (
    tester,
  ) async {
    final selected = <int>[];
    Future<void> pump(List<int> tabs) => tester.pumpWidget(
      TestApp(
        child: Center(
          child: SizedBox(
            width: 320,
            height: 62,
            child: FloatingNavigationBar(
              destinations: [
                for (final i in tabs)
                  NavigationDockDestination(
                    glyph: Glyphs.close,
                    label: 'Tab $i',
                  ),
              ],
              selectedIndex: 0,
              onSelected: selected.add,
            ),
          ),
        ),
      ),
    );

    await pump([0, 1, 2, 3]);
    await tester.pumpAndSettle();
    final press = await tester.startGesture(
      tester.getCenter(find.text('Tab 3').first),
    );
    await pump([0, 1]);
    await press.up();
    await tester.pumpAndSettle();
    expect(selected, isEmpty);
    await pump([0, 1, 2, 3]);
    await tester.pumpAndSettle();
    final middle = await tester.startGesture(
      tester.getCenter(find.text('Tab 1').first),
    );
    await pump([0, 2, 3]);
    await middle.up();
    await tester.pumpAndSettle();
    expect(selected, isEmpty);

    final retained = await tester.startGesture(
      tester.getCenter(find.text('Tab 2').first),
    );
    await pump([0, 2, 3]);
    await retained.up();
    await tester.pumpAndSettle();
    expect(selected, [1]);
  });
}
