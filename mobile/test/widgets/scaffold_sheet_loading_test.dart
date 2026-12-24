import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/ui/ui.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/test_app.dart';

final _loading = ValueNotifier(false);

bool _lineActive(WidgetTester tester, String title) => tester
    .widget<LoadingBar>(
      find.descendant(
        of: find.ancestor(
          of: find.text(title),
          matching: find.byType(Scaffold),
        ),
        matching: find.byType(LoadingBar),
      ),
    )
    .active;

Finder _spinnerIn(Finder button) =>
    find.descendant(of: button, matching: find.byType(ActivityIndicator));

Widget _sheet({List<IconButtonData> iconActions = const []}) =>
    ValueListenableBuilder(
      valueListenable: _loading,
      builder: (_, loading, _) => Scaffold(
        title: 'Sheet',
        isLoading: loading,
        iconActions: iconActions,
        body: const SizedBox.expand(),
      ),
    );

Future<void> _open(
  WidgetTester tester,
  Size size,
  Future<void> Function(BuildContext) open,
) async {
  _loading.value = false;
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  await tester.pumpWidget(
    TestApp(
      overrides: [viewSizeProvider.overrideWithBuild((_, _) => size)],
      child: ValueListenableBuilder(
        valueListenable: _loading,
        builder: (context, loading, _) => Scaffold(
          title: 'Page',
          isLoading: loading,
          body: Builder(
            builder: (context) => Center(
              child: TextButton(
                onPressed: () => open(context),
                child: const Text('open'),
              ),
            ),
          ),
        ),
      ),
    ),
  );
  await tester.tap(find.text('open'));
  await tester.pumpAndSettle();
}

Future<void> _load(WidgetTester tester, bool value) async {
  _loading.value = value;
  await tester.pump();
}

void main() {
  testWidgets('a page shows its loading as the line under its bar', (
    tester,
  ) async {
    await _open(tester, const Size(400, 800), (_) async {});
    await _load(tester, true);

    expect(_lineActive(tester, 'Page'), isTrue);
  });

  testWidgets('a sheet shows its loading at its bar\'s corner, and the page '
      'under it shows none', (tester) async {
    var pressed = 0;
    await _open(
      tester,
      const Size(400, 800),
      (context) => showSheet<void>(
        context: context,
        builder: (_) => _sheet(
          iconActions: [
            IconButtonData(
              glyph: AppGlyphs.check,
              tooltip: 'Apply',
              onPressed: () => pressed++,
            ),
          ],
        ),
      ),
    );
    await _load(tester, true);

    expect(_lineActive(tester, 'Page'), isFalse);
    expect(_lineActive(tester, 'Sheet'), isFalse);
    final apply = find.byTooltip('Apply');
    expect(_spinnerIn(apply), findsOneWidget);
    await tester.tap(apply, warnIfMissed: false);
    expect(pressed, 0);

    await _load(tester, false);
    expect(_spinnerIn(apply), findsNothing);
    await tester.tap(apply);
    expect(pressed, 1);

    await _load(tester, true);
    Navigator.of(tester.element(find.text('Sheet'))).pop();
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(_lineActive(tester, 'Page'), isTrue);
  });

  testWidgets('a sheet with no action of its own shows a spinner where one '
      'would stand', (tester) async {
    await _open(
      tester,
      const Size(400, 800),
      (context) => showSheet<void>(context: context, builder: (_) => _sheet()),
    );
    final sheetBar = find.ancestor(
      of: find.text('Sheet'),
      matching: find.byType(AppBar),
    );
    expect(
      find.descendant(of: sheetBar, matching: find.byType(ActivityIndicator)),
      findsNothing,
    );

    await _load(tester, true);

    expect(
      find.descendant(of: sheetBar, matching: find.byType(ActivityIndicator)),
      findsOneWidget,
    );
  });

  testWidgets('a form card saving at its foot turns its save button into the '
      'spinner', (tester) async {
    await _open(
      tester,
      const Size(1200, 800),
      (context) => showFormSheet<void>(
        context: context,
        builder: (_) => ValueListenableBuilder(
          valueListenable: _loading,
          builder: (_, loading, _) => Scaffold(
            title: 'Form',
            isLoading: loading,
            confirmationAction: IconButtonData(
              glyph: AppGlyphs.check,
              tooltip: 'Save',
              onPressed: () {},
            ),
            body: const SizedBox(height: 200),
          ),
        ),
      ),
    );
    await _load(tester, true);

    final save = find.ancestor(
      of: find.byType(ActivityIndicator),
      matching: find.byType(TextButton),
    );
    expect(save, findsOneWidget);
    expect(tester.widget<TextButton>(save).onPressed, isNull);
    expect(
      find.descendant(
        of: find.ancestor(of: find.text('Form'), matching: find.byType(AppBar)),
        matching: find.byType(ActivityIndicator),
      ),
      findsNothing,
    );
    expect(_lineActive(tester, 'Form'), isFalse);
  });
}
