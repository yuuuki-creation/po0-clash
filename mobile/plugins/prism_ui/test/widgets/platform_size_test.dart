import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

void main() {
  testWidgets('a card, a text button and a text field are the same size on '
      'every platform', (tester) async {
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    final sizes = <TargetPlatform, List<Size>>{};
    for (final platform in TargetPlatform.values) {
      debugDefaultTargetPlatformOverride = platform;
      await tester.pumpWidget(
        TestApp(
          child: Builder(
            builder: (context) => Theme(
              data: Theme.of(
                context,
              ).copyWith(tapTargetSize: TapTargetSize.shrinkWrap),
              child: Center(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Card(onPressed: () {}, child: const Text('x')),
                    TextButton(onPressed: () {}, child: const Text('Go')),
                    const SizedBox(width: 200, child: TextField()),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
      sizes[platform] = [
        tester.getSize(find.byType(Card)),
        tester.getSize(find.byType(TextButton)),
        tester.getSize(find.byType(TextField)),
      ];
    }

    final android = sizes[TargetPlatform.android]!;
    expect(android[0].height, 40);
    expect(android[1].height, 40);
    for (final entry in sizes.entries) {
      expect(entry.value, android, reason: entry.key.name);
    }
  });
}
