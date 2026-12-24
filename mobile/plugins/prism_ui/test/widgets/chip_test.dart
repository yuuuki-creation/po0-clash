import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

void main() {
  testWidgets('a chip stands as tall as a section button', (tester) async {
    await tester.pumpWidget(
      TestApp(
        child: Center(
          child: Chip(label: 'App', onPressed: () {}),
        ),
      ),
    );
    expect(
      tester.getSize(find.byType(Chip)).height,
      TonalButtonSize.section.button,
    );
  });
}
