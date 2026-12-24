import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/ui/ui.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/test_app.dart';

const _phone = Size(412, 915);
const _tablet = Size(800, 1280);
var _rows = <int>[3, 6, 3];

class _Page extends StatelessWidget {
  const _Page({required this.depth, this.autofocus = false});

  final int depth;
  final bool autofocus;

  @override
  Widget build(BuildContext context) {
    final rows = _rows[depth % _rows.length];
    return FormPage(
      title: 'page $depth',
      onSave: () {},
      children: [
        for (var index = 0; index < rows; index++)
          FormRow(
            title: 'field $depth.$index',
            trailing: FormRowTextField(
              hintText: 'hint $depth.$index',
              autofocus: autofocus && index == 0,
            ),
          ),
        for (final autofocus in [false, true])
          FormRow(
            title: 'next $depth${autofocus ? ' typing' : ''}',
            onPressed: () => Navigator.of(context).push(
              PagedSheetRoute<void>(
                builder: (_) => _Page(depth: depth + 1, autofocus: autofocus),
              ),
            ),
          ),
        FormRow(
          title: 'stack $depth',
          onPressed: () => showFormSheet<void>(
            context: context,
            props: nestedPagedSheetProps,
            builder: (_) =>
                NestedPagedSheet(builder: (_) => _Page(depth: depth + 10)),
          ),
        ),
      ],
    );
  }
}

void main() {
  Future<void> open(
    WidgetTester tester, {
    Size size = _phone,
    List<int> rows = const [3, 6, 3],
  }) async {
    _rows = rows;
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      TestApp(
        overrides: [viewSizeProvider.overrideWithBuild((_, _) => size)],
        child: TextButton(
          onPressed: () => showFormSheet<void>(
            context: tester.element(find.text('open')),
            props: nestedPagedSheetProps,
            builder: (_) =>
                NestedPagedSheet(builder: (_) => const _Page(depth: 0)),
          ),
          child: const Text('open'),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
  }

  Finder field(int depth) => find.descendant(
    of: find.ancestor(
      of: find.text('field $depth.0'),
      matching: find.byType(FormRow),
    ),
    matching: find.byType(EditableText),
  );

  Future<void> keyboard(WidgetTester tester, double height) async {
    await tester.pump();
    tester.view.viewInsets = FakeViewPadding(bottom: height);
    await tester.pumpAndSettle();
  }

  Future<void> type(
    WidgetTester tester,
    int depth, {
    double height = 330,
  }) async {
    await tester.showKeyboard(field(depth));
    await keyboard(tester, height);
  }

  void expectReady(WidgetTester tester, int depth) {
    expect(find.text('page $depth'), findsOneWidget);
    expect(field(depth).hitTestable(), findsOneWidget);
    expect(tester.takeException(), isNull);
    expect(tester.binding.hasScheduledFrame, isFalse);
  }

  Future<void> raise(WidgetTester tester) async {
    await tester.fling(
      find.byType(SheetDragHandle),
      const Offset(0, -300),
      1000,
      warnIfMissed: false,
    );
    await tester.pumpAndSettle();
  }

  for (final (device, size) in [('phone', _phone), ('tablet', _tablet)]) {
    group(device, () {
      testWidgets('a tall form settles as it does without a keyboard', (
        tester,
      ) async {
        final phone = size == _phone;
        Future<Rect> pushTall({required bool typing}) async {
          await tester.pumpWidget(const SizedBox.shrink());
          await open(tester, size: size, rows: [phone ? 7 : 1, 12]);
          if (typing) await type(tester, 0, height: phone ? 200 : 330);
          if (phone) await raise(tester);
          await tester.tap(find.text('next 0'));
          await keyboard(tester, 0);
          expectReady(tester, 1);
          return tester.getRect(field(1));
        }

        final direct = await pushTall(typing: false);
        expect(await pushTall(typing: true), direct);
        await tester.enterText(field(1), 'ready');
        expect(find.text('ready'), findsOneWidget);
      });

      testWidgets('a shorter page and a pop leave the active form usable', (
        tester,
      ) async {
        await open(tester, size: size, rows: [6, 3]);
        await type(tester, 0);
        await tester.tap(find.text('next 0'));
        await keyboard(tester, 0);
        expectReady(tester, 1);
        await type(tester, 1);
        Navigator.of(tester.element(find.text('page 1'))).pop();
        await keyboard(tester, 0);
        expectReady(tester, 0);
      });

      testWidgets('dragging back while editing returns to the first form', (
        tester,
      ) async {
        await open(tester, size: size, rows: [6, 3]);
        await tester.tap(find.text('next 0'));
        await tester.pumpAndSettle();
        await type(tester, 1);
        await tester.timedDrag(
          find.text('next 1'),
          const Offset(300, 0),
          const Duration(milliseconds: 180),
        );
        await keyboard(tester, 0);
        expect(find.text('page 1'), findsNothing);
        expectReady(tester, 0);
      });

      testWidgets('closing an editing sheet restores the form underneath', (
        tester,
      ) async {
        await open(tester, size: size);
        await tester.tap(find.text('stack 0'));
        await tester.pumpAndSettle();
        await type(tester, 10);
        Navigator.of(tester.element(find.text('page 10'))).pop();
        FocusManager.instance.primaryFocus?.unfocus();
        await keyboard(tester, 0);
        expectReady(tester, 0);
        expect(tester.testTextInput.isVisible, isFalse);
      });

      testWidgets(
        'a pending keyboard dismissal schedules no more frames at rest',
        (tester) async {
          await open(tester, size: size);
          await type(tester, 0);
          FocusManager.instance.primaryFocus?.unfocus();
          await tester.pumpAndSettle();
          expect(tester.view.viewInsets.bottom, 330);
          expectReady(tester, 0);
        },
      );
    });
  }

  testWidgets('a stacked sheet returns focus to the original field', (
    tester,
  ) async {
    await open(tester);
    await type(tester, 0);
    await tester.tap(find.text('stack 0'));
    await keyboard(tester, 0);
    await type(tester, 10);
    Navigator.of(tester.element(find.text('page 10'))).pop();
    await tester.pumpAndSettle();
    expect(tester.widget<EditableText>(field(0)).focusNode.hasFocus, isTrue);
    expectReady(tester, 0);
  });

  testWidgets('rapid focus changes settle on the new field', (tester) async {
    await open(tester);
    await type(tester, 0);
    await tester.tap(find.text('next 0 typing'));
    await tester.pumpAndSettle();
    for (var i = 0; i < 12; i++) {
      FocusManager.instance.primaryFocus?.unfocus();
      await tester.pump();
      await tester.showKeyboard(field(1));
    }
    await tester.pumpAndSettle();
    expect(tester.widget<EditableText>(field(1)).focusNode.hasFocus, isTrue);
    expectReady(tester, 1);
  });

  testWidgets('a page that requests focus opens the keyboard', (tester) async {
    await open(tester);
    await tester.tap(find.text('next 0 typing'));
    await keyboard(tester, 330);
    expect(tester.widget<EditableText>(field(1)).focusNode.hasFocus, isTrue);
    expectReady(tester, 1);
  });

  for (final (source, handle) in [('handle', true), ('content', false)]) {
    testWidgets('a drag on the $source can reverse during dismissal', (
      tester,
    ) async {
      await open(tester, rows: handle ? [3] : [12]);
      await type(tester, 0);
      final grip = handle
          ? find.byType(SheetDragHandle)
          : find.text('field 0.1');
      final drag = await tester.startGesture(tester.getCenter(grip));
      await drag.moveBy(const Offset(0, 420));
      await tester.pump();
      FocusManager.instance.primaryFocus?.unfocus();
      tester.view.viewInsets = FakeViewPadding.zero;
      await drag.moveBy(const Offset(0, -420));
      await drag.up();
      await tester.pumpAndSettle();
      expect(find.text('page 0'), findsOneWidget);
      final visible = find.byType(EditableText).hitTestable().first;
      await tester.tap(visible);
      await tester.pumpAndSettle();
      expect(tester.widget<EditableText>(visible).focusNode.hasFocus, isTrue);
    });
  }

  testWidgets('cancelling a partial drag leaves an operable form', (
    tester,
  ) async {
    await open(tester);
    await type(tester, 0);
    final drag = await tester.startGesture(
      tester.getCenter(find.byType(SheetDragHandle)),
    );
    await drag.moveBy(const Offset(0, 60));
    await tester.pump();
    FocusManager.instance.primaryFocus?.unfocus();
    await drag.cancel();
    await keyboard(tester, 0);
    expectReady(tester, 0);
  });
}
