import 'dart:async';

import 'package:prism_ui/prism_ui.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:flutter/foundation.dart'
    show SynchronousFuture, defaultTargetPlatform;
import 'package:flutter/gestures.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/glyph_finders.dart';
import '../helpers/test_app.dart';
import '../helpers/host_scaffold.dart';

const _desktop = TargetPlatformVariant({
  TargetPlatform.macOS,
  TargetPlatform.windows,
  TargetPlatform.linux,
});

const _mobile = TargetPlatformVariant({
  TargetPlatform.android,
  TargetPlatform.iOS,
});

class _French extends TestUiLocalizations {
  const _French();

  @override
  String get selectAll => 'Tout sélectionner';
}

class _MenuDelegate extends LocalizationsDelegate<UiLocalizations> {
  const _MenuDelegate();

  @override
  bool isSupported(Locale locale) => locale.languageCode == 'fr';

  @override
  Future<UiLocalizations> load(Locale locale) =>
      SynchronousFuture(const _French());

  @override
  bool shouldReload(_MenuDelegate old) => false;
}

Future<TextEditingController> _pumpField(WidgetTester tester) async {
  final controller = TextEditingController(text: 'alpha beta');
  addTearDown(controller.dispose);
  await tester.pumpWidget(
    TestApp(
      child: HostScaffold(
        body: Center(
          child: SizedBox(width: 300, child: TextField(controller: controller)),
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  return controller;
}

Future<void> _rightClick(WidgetTester tester, Finder finder) async {
  await tester.tap(
    finder,
    buttons: kSecondaryButton,
    kind: PointerDeviceKind.mouse,
  );
  await tester.pumpAndSettle();
}

Future<void> _doubleTap(WidgetTester tester, Finder finder) async {
  await tester.tap(finder);
  await tester.pump(kDoubleTapMinTime);
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

bool _toolbarShown(WidgetTester tester) => tester
    .state<EditableTextState>(find.byType(EditableText))
    .selectionOverlay!
    .toolbarIsVisible;

Rect _paintedMenu(WidgetTester tester, String label) =>
    ElasticPress.paintBoundsOf(
      tester.renderObject<RenderBox>(
        find
            .ancestor(of: find.text(label), matching: find.byType(Surface))
            .first,
      ),
    );

double _menuScale(WidgetTester tester) {
  final menu = find
      .ancestor(of: find.text('Copy'), matching: find.byType(Surface))
      .first;
  return tester.getRect(menu).width / tester.getSize(menu).width;
}

/// Taps [label] and checks that the menu leaves, then that another opens for
/// the new selection only once it has.
Future<void> _expectAnotherMenu(WidgetTester tester, String label) async {
  final first = ModalRoute.of(tester.element(find.text(label)))!;

  await tester.tap(find.text(label));
  await tester.pump();
  await tester.pump();
  expect(first.isActive, isFalse);

  await tester.pump(const Duration(milliseconds: 230));
  expect(find.text(label), findsNothing);
  expect(_menuScale(tester), closeTo(0.2, 0.001));

  await tester.pump(const Duration(milliseconds: 80));
  expect(_menuScale(tester), inExclusiveRange(0.25, 0.95));

  await tester.pumpAndSettle();
  expect(_menuScale(tester), closeTo(1, 0.001));
  expect(ModalRoute.of(tester.element(find.text('Copy'))), isNot(same(first)));
}

List<bool> _dividers(WidgetTester tester) => [
  for (final box in tester.widgetList<ColoredBox>(
    find.descendant(
      of: find
          .ancestor(of: find.text('Copy'), matching: find.byType(Surface))
          .first,
      matching: find.byType(ColoredBox),
    ),
  ))
    box.color.a > 0,
];

void main() {
  Future<ValueNotifier<VoidCallback?>> openMenu(
    WidgetTester tester,
    VoidCallback copy,
  ) async {
    final action = ValueNotifier<VoidCallback?>(copy);
    addTearDown(action.dispose);
    await tester.pumpWidget(
      TestApp(
        child: ValueListenableBuilder(
          valueListenable: action,
          builder: (context, onCopy, _) => TextSelectionMenu(
            owner: context,
            anchors: const TextSelectionToolbarAnchors(
              primaryAnchor: Offset(300, 200),
            ),
            buttonItems: [
              ContextMenuButtonItem(
                type: ContextMenuButtonType.copy,
                onPressed: onCopy,
              ),
              ContextMenuButtonItem(
                type: ContextMenuButtonType.cut,
                onPressed: () {},
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    return action;
  }

  testWidgets('an open selection menu follows the current actions', (
    tester,
  ) async {
    final calls = <String>[];
    final copy = await openMenu(tester, () => calls.add('old'));
    final route = ModalRoute.of(tester.element(find.text('Copy')));
    copy.value = () => calls.add('new');
    await tester.pumpAndSettle();
    expect(ModalRoute.of(tester.element(find.text('Copy'))), same(route));
    await tester.tap(find.text('Copy'));
    await tester.pumpAndSettle();
    expect(calls, ['new']);
  }, variant: TargetPlatformVariant.all());

  testWidgets('an open selection menu removes a disabled action', (
    tester,
  ) async {
    final copy = await openMenu(tester, () {});
    expect(find.text('Copy'), findsOneWidget);
    copy.value = null;
    await tester.pumpAndSettle();
    expect(find.text('Copy'), findsNothing);
    expect(find.text('Cut'), findsOneWidget);
  }, variant: TargetPlatformVariant.all());

  for (final editable in [true, false]) {
    final entry = editable ? 'editableText' : 'selectableRegion';
    for (final change in ['disable', 'replace', 'reorder', 'callback']) {
      testWidgets('a held $entry action follows a $change update', (
        tester,
      ) async {
        final calls = <String>[];
        final copy = ContextMenuButtonItem(
          type: ContextMenuButtonType.copy,
          onPressed: () => calls.add('copy'),
        );
        final cut = ContextMenuButtonItem(
          type: ContextMenuButtonType.cut,
          onPressed: () => calls.add('cut'),
        );
        final items = ValueNotifier([copy, cut]);
        addTearDown(items.dispose);
        Widget menu(Widget built) {
          final source = built as TextSelectionMenu;
          return ValueListenableBuilder(
            valueListenable: items,
            builder: (_, buttons, _) => TextSelectionMenu(
              owner: source.owner,
              anchors: source.anchors,
              buttonItems: buttons,
            ),
          );
        }

        const text = 'alpha beta';
        final controller = TextEditingController(text: text);
        addTearDown(controller.dispose);
        final field = editable
            ? TextField(
                controller: controller,
                contextMenuBuilder: (context, state) =>
                    menu(TextSelectionMenu.editableText(context, state)),
              )
            : SelectionArea(
                contextMenuBuilder: (context, state) =>
                    menu(TextSelectionMenu.selectableRegion(context, state)),
                child: const Text(text),
              );
        await tester.pumpWidget(
          TestApp(
            child: HostScaffold(
              body: Center(child: SizedBox(width: 300, child: field)),
            ),
          ),
        );
        await tester.pumpAndSettle();
        if (editable) {
          await _doubleTap(tester, find.byType(TextField));
        } else {
          await tester.longPress(find.text(text));
          await tester.pumpAndSettle();
        }
        final press = await tester.startGesture(
          tester.getCenter(find.text('Copy')),
        );
        await tester.pump(kPressTimeout);
        items.value = switch (change) {
          'disable' => [
            const ContextMenuButtonItem(
              type: ContextMenuButtonType.copy,
              onPressed: null,
            ),
            cut,
          ],
          'replace' => [
            ContextMenuButtonItem(
              type: ContextMenuButtonType.paste,
              onPressed: () => calls.add('paste'),
            ),
            cut,
          ],
          'callback' => [copy.copyWith(onPressed: () => calls.add('new')), cut],
          _ => [cut, copy],
        };
        await tester.pumpAndSettle();
        await press.up();
        await tester.pumpAndSettle();
        if (change == 'callback') {
          expect(calls, ['new']);
          return;
        }
        expect(calls, isEmpty);
        await tester.tap(find.text('Cut'));
        await tester.pumpAndSettle();
        expect(calls, ['cut']);
      }, variant: _mobile);
    }

    testWidgets(
      'an open $entry menu follows a language change',
      (tester) async {
        const text = 'alpha beta';
        final controller = TextEditingController(text: text);
        addTearDown(controller.dispose);
        String? selected;
        final field = editable
            ? SizedBox(width: 300, child: TextField(controller: controller))
            : SelectionArea(
                onSelectionChanged: (content) => selected = content?.plainText,
                child: const Text(text),
              );
        Future<void> pump(String language) async {
          await tester.pumpWidget(
            PrismApp(
              locale: Locale(language),
              supportedLocales: const [Locale('en'), Locale('fr')],
              localizationsDelegates: const [_MenuDelegate(), ...testDelegates],
              home: HostScaffold(body: Center(child: field)),
            ),
          );
          await tester.pumpAndSettle();
        }

        await pump('en');
        final target = editable ? find.byType(TextField) : find.text(text);
        if (defaultTargetPlatform == TargetPlatform.macOS) {
          await _rightClick(tester, target);
        } else if (editable) {
          await _doubleTap(tester, target);
        } else {
          await tester.longPress(target);
          await tester.pumpAndSettle();
        }
        final route = ModalRoute.of(tester.element(find.text('Select all')));
        await pump('fr');
        final translated = find.text('Tout sélectionner');
        expect(translated, findsOneWidget);
        expect(find.text('Select all'), findsNothing);
        expect(ModalRoute.of(tester.element(translated)), same(route));
        await tester.tap(translated);
        await tester.pumpAndSettle();
        expect(
          editable ? controller.selection.textInside(text) : selected,
          text,
        );
      },
      variant: const TargetPlatformVariant({
        TargetPlatform.android,
        TargetPlatform.macOS,
      }),
    );
  }

  testWidgets('a right click opens the popup menu', (tester) async {
    final controller = await _pumpField(tester);

    await _rightClick(tester, find.byType(TextField));

    expect(find.byType(PopupMenu), findsOneWidget);

    await tester.tap(find.text('Select all'));
    await tester.pumpAndSettle();

    expect(controller.selection.textInside(controller.text), 'alpha beta');
    expect(find.byType(PopupMenu), findsNothing);
  }, variant: _desktop);

  testWidgets('a touch selection opens the edit menu beside it', (
    tester,
  ) async {
    await _pumpField(tester);

    await _doubleTap(tester, find.byType(TextField));

    expect(find.byType(PopupMenu), findsNothing);
    expect(find.text('Copy'), findsOneWidget);

    final field = tester.getRect(find.byType(EditableText));
    final copy = tester.getRect(find.text('Copy'));
    expect(copy.height, lessThan(44));
    expect(copy.bottom, lessThan(field.top));
  }, variant: _mobile);

  testWidgets('labels that do not fit unfold from a chevron', (tester) async {
    tester.view.physicalSize = const Size(180, 600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));

    expect(find.text('Select all'), findsNothing);

    await tester.tap(find.byGlyph(Glyphs.chevronForward));
    await tester.pumpAndSettle();

    expect(find.text('Select all'), findsOneWidget);
    expect(find.byGlyph(Glyphs.copy), findsOneWidget);
  }, variant: _mobile);

  testWidgets('select all on a phone keeps the menu for the new selection', (
    tester,
  ) async {
    final controller = await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));

    await tester.tap(find.text('Select all'));
    await tester.pumpAndSettle();

    expect(controller.selection.textInside(controller.text), 'alpha beta');
    expect(find.text('Copy'), findsOneWidget);
    expect(find.text('Select all'), findsNothing);
    expect(_toolbarShown(tester), isTrue);
  }, variant: _mobile);

  testWidgets('select all closes the menu and then opens another', (
    tester,
  ) async {
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));

    await _expectAnotherMenu(tester, 'Select all');

    expect(_toolbarShown(tester), isTrue);
  }, variant: _mobile);

  testWidgets('select all from the card folds back to the bar', (tester) async {
    tester.view.physicalSize = const Size(180, 600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));
    await tester.tap(find.byGlyph(Glyphs.chevronForward));
    await tester.pumpAndSettle();

    await tester.tap(find.text('Select all'));
    await tester.pumpAndSettle();

    expect(find.byGlyph(Glyphs.copy), findsNothing);
    expect(find.text('Cut'), findsOneWidget);
  }, variant: _mobile);

  testWidgets('copy closes the menu because the field hides its toolbar', (
    tester,
  ) async {
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));

    await tester.tap(find.text('Copy'));
    await tester.pumpAndSettle();

    expect(find.text('Copy'), findsNothing);
    expect(_toolbarShown(tester), isFalse);
  }, variant: _mobile);

  testWidgets('cut closes the menu because the field hides its toolbar', (
    tester,
  ) async {
    final controller = await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));
    final selected = controller.selection.textInside(controller.text);

    await tester.tap(find.text('Cut'));
    await tester.pumpAndSettle();

    expect(controller.text, isNot(contains(selected)));
    expect(find.text('Cut'), findsNothing);
    expect(_toolbarShown(tester), isFalse);
  }, variant: _mobile);

  testWidgets('select all in selectable text keeps the menu on a phone', (
    tester,
  ) async {
    await tester.pumpWidget(
      const TestApp(
        child: HostScaffold(body: Center(child: SelectableText('alpha beta'))),
      ),
    );
    await tester.pumpAndSettle();
    await _doubleTap(tester, find.text('alpha beta'));

    await tester.tap(find.text('Select all'));
    await tester.pumpAndSettle();

    expect(find.text('Copy'), findsOneWidget);
  }, variant: _mobile);

  testWidgets('select all in a selection area opens another menu', (
    tester,
  ) async {
    await tester.pumpWidget(
      const TestApp(
        child: HostScaffold(
          body: Center(child: SelectionArea(child: Text('alpha beta'))),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.longPress(find.text('alpha beta'));
    await tester.pumpAndSettle();
    final first = ModalRoute.of(tester.element(find.text('Select all')))!;

    await tester.tap(find.text('Select all'));
    await tester.pump();
    await tester.pump();
    expect(first.isActive, isFalse);

    await tester.pump(const Duration(milliseconds: 230));
    expect(_menuScale(tester), closeTo(0.2, 0.001));

    await tester.pumpAndSettle();
    expect(find.text('Copy'), findsOneWidget);
    expect(_menuScale(tester), closeTo(1, 0.001));
  }, variant: _mobile);

  testWidgets('the press covers the cell but its highlight stays inset', (
    tester,
  ) async {
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));

    final bar = tester.getRect(
      find.ancestor(of: find.text('Copy'), matching: find.byType(Padding)).last,
    );
    for (final region in find.byType(PressRegion).evaluate()) {
      final cell = find.byWidget(region.widget);
      final target = tester.getRect(cell);
      expect(target.left - bar.left, greaterThanOrEqualTo(4));
      expect(bar.right - target.right, greaterThanOrEqualTo(4));
      expect(target.height, 44);
      final highlight = tester.getRect(
        find.descendant(of: cell, matching: find.byType(AnimatedContainer)),
      );
      expect(
        highlight,
        const EdgeInsets.symmetric(
          horizontal: 2,
          vertical: 6,
        ).deflateRect(target),
      );
    }
  }, variant: _mobile);

  testWidgets('a press between the highlight and the cell edge still picks', (
    tester,
  ) async {
    final controller = await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));

    final cell = tester.getRect(
      find.ancestor(
        of: find.text('Select all'),
        matching: find.byType(PressRegion),
      ),
    );
    await tester.tapAt(cell.topCenter + const Offset(0, 3));
    await tester.pumpAndSettle();

    expect(controller.selection.textInside(controller.text), 'alpha beta');
  }, variant: _mobile);

  testWidgets('a narrow edit menu scrolls to the last action', (tester) async {
    tester.view.physicalSize = const Size(132, 120);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final navigator = GlobalKey<NavigatorState>();
    final selection = ValueNotifier(const Rect.fromLTWH(50, 60, 32, 10));
    final calls = <String>[];
    final items = ValueNotifier([
      for (final label in ['First action', 'Cut', 'Paste', 'Last'])
        PopupMenuItem(
          glyph: Glyphs.copy,
          label: label,
          onPressed: () => calls.add(label),
        ),
    ]);
    addTearDown(items.dispose);
    addTearDown(selection.dispose);
    await tester.pumpWidget(
      HostApp(navigatorKey: navigator, home: const SizedBox.expand()),
    );
    unawaited(
      navigator.currentState!.push(
        EditMenuRoute(
          barrierLabel: 'close',
          items: items,
          selection: selection,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    await tester.tap(find.byGlyph(Glyphs.chevronForward));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(find.text('Last').hitTestable(), findsNothing);
    await tester.drag(find.text('Cut'), const Offset(0, -90));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Last'));
    expect(calls, ['Last']);
  });

  testWidgets('card rows stay inside the unfolded menu', (tester) async {
    tester.view.physicalSize = const Size(180, 600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));
    await tester.tap(find.byGlyph(Glyphs.chevronForward));
    await tester.pumpAndSettle();

    final card = tester.getRect(
      find
          .ancestor(of: find.text('Select all'), matching: find.byType(Padding))
          .last,
    );
    final row = tester.getRect(
      find
          .ancestor(
            of: find.text('Select all'),
            matching: find.byType(PressRegion),
          )
          .first,
    );
    expect(row.left - card.left, 8);
    expect(card.right - row.right, 8);
    expect(card.bottom - row.bottom, 8);
  }, variant: _mobile);

  testWidgets('a held press swells the whole edit menu', (tester) async {
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));
    final rest = _paintedMenu(tester, 'Copy');

    final press = await tester.startGesture(
      tester.getCenter(find.text('Copy')),
    );
    await tester.pumpAndSettle();
    final held = _paintedMenu(tester, 'Copy');

    expect(held.width, closeTo(rest.width + 16, 0.1));
    expect(held.height / rest.height, closeTo(held.width / rest.width, 1e-3));
    expect((held.center - rest.center).distance, lessThan(0.1));

    await press.moveBy(const Offset(0, 200));
    await tester.pumpAndSettle();

    expect(
      _paintedMenu(tester, 'Copy').center.dy - rest.center.dy,
      inInclusiveRange(0.5, 1),
    );

    await press.cancel();
    await tester.pumpAndSettle();

    expect(
      _paintedMenu(tester, 'Copy'),
      rectMoreOrLessEquals(rest, epsilon: 0.1),
    );
  }, variant: _mobile);

  testWidgets('the unfolded card does not swell under a press', (tester) async {
    tester.view.physicalSize = const Size(180, 600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));
    await tester.tap(find.byGlyph(Glyphs.chevronForward));
    await tester.pumpAndSettle();
    final rest = _paintedMenu(tester, 'Select all');

    final press = await tester.startGesture(
      tester.getCenter(find.text('Select all')),
    );
    await tester.pumpAndSettle();

    expect(_paintedMenu(tester, 'Select all'), rest);

    await press.cancel();
    await tester.pumpAndSettle();
  }, variant: _mobile);

  testWidgets('a caret offers to select its word', (tester) async {
    final controller = await _pumpField(tester);
    await tester.tap(find.byType(TextField));
    await tester.pumpAndSettle();
    controller.selection = const TextSelection.collapsed(offset: 2);
    await tester.pump();
    tester.state<EditableTextState>(find.byType(EditableText)).showToolbar();
    await tester.pumpAndSettle();

    await tester.tap(find.text('Select'));
    await tester.pumpAndSettle();

    expect(controller.selection.textInside(controller.text), 'alpha');
    expect(find.text('Copy'), findsOneWidget);
  }, variant: _mobile);

  testWidgets('selecting the word closes the menu and then opens another', (
    tester,
  ) async {
    final controller = await _pumpField(tester);
    await tester.tap(find.byType(TextField));
    await tester.pumpAndSettle();
    controller.selection = const TextSelection.collapsed(offset: 2);
    await tester.pump();
    tester.state<EditableTextState>(find.byType(EditableText)).showToolbar();
    await tester.pumpAndSettle();
    final first = ModalRoute.of(tester.element(find.text('Select')))!;

    await tester.tap(find.text('Select'));
    await tester.pump();
    await tester.pump();
    expect(first.isActive, isFalse);

    await tester.pump(const Duration(milliseconds: 230));
    expect(find.text('Select'), findsNothing);
    expect(_menuScale(tester), closeTo(0.2, 0.001));

    await tester.pumpAndSettle();
    expect(_menuScale(tester), closeTo(1, 0.001));
  }, variant: _mobile);

  testWidgets('a menu still waiting to open takes no tap', (tester) async {
    final navigator = GlobalKey<NavigatorState>();
    var picked = 0;
    final items = ValueNotifier([
      PopupMenuItem(label: 'Paste', onPressed: () => picked++),
    ]);
    final selection = ValueNotifier(const Rect.fromLTWH(180, 200, 40, 20));
    addTearDown(items.dispose);
    addTearDown(selection.dispose);
    await tester.pumpWidget(
      HostApp(navigatorKey: navigator, home: const SizedBox.expand()),
    );
    unawaited(
      navigator.currentState!.push(
        EditMenuRoute(
          barrierLabel: 'close',
          items: items,
          selection: selection,
          follows: true,
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));

    await tester.tapAt(tester.getCenter(find.text('Paste')));
    await tester.pumpAndSettle();

    expect(picked, 0);
  });

  testWidgets('the light sits on a held item right to left', (tester) async {
    tester.view.physicalSize = const Size(280, 600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final navigator = GlobalKey<NavigatorState>();
    final items = ValueNotifier([
      for (final label in ['Copy', 'Paste', 'Select all'])
        PopupMenuItem(label: label, onPressed: () {}),
    ]);
    final selection = ValueNotifier(const Rect.fromLTWH(120, 200, 40, 20));
    addTearDown(items.dispose);
    addTearDown(selection.dispose);
    await tester.pumpWidget(
      HostApp(
        navigatorKey: navigator,
        builder: (context, child) => Directionality(
          textDirection: TextDirection.rtl,
          child: LiquidGlassScope(
            enabled: true,
            quality: LiquidGlassQuality.standard,
            child: child!,
          ),
        ),
        home: const SizedBox.expand(),
      ),
    );
    unawaited(
      navigator.currentState!.push(
        EditMenuRoute(
          barrierLabel: 'close',
          items: items,
          selection: selection,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byGlyph(Glyphs.chevronForward), findsOneWidget);
    final pane = tester.getRect(find.byType(LiquidGlass));
    final held = tester.getCenter(find.text('Paste'));

    final press = await tester.startGesture(held);
    await tester.pump(kPressTimeout);
    await tester.pumpAndSettle();

    final glow = tester.widget<LiquidGlass>(find.byType(LiquidGlass)).glow!;
    expect(glow.center.dx, closeTo(held.dx - pane.left, 0.5));
    await press.cancel();
    await tester.pumpAndSettle();
  });

  testWidgets('a select all that leaves no menu delays no later one', (
    tester,
  ) async {
    final controller = TextEditingController(text: 'secret');
    addTearDown(controller.dispose);
    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: Center(
            child: SizedBox(
              width: 300,
              child: TextField(controller: controller, obscureText: true),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byType(TextField));
    await tester.pumpAndSettle();
    final field = tester.state<EditableTextState>(find.byType(EditableText));
    Future<void> showAtCaret() async {
      field.hideToolbar();
      controller.selection = const TextSelection.collapsed(offset: 2);
      await tester.pump();
      field.showToolbar();
      await tester.pumpAndSettle();
    }

    await showAtCaret();
    await tester.tap(find.text('Select all'));
    await tester.pumpAndSettle();
    expect(find.text('Select all'), findsNothing);

    await showAtCaret();

    final route = ModalRoute.of(tester.element(find.text('Select all')))!;
    expect((route as EditMenuRoute).follows, isFalse);
  }, variant: _mobile);

  testWidgets('a held item hides the dividers beside it', (tester) async {
    await _pumpField(tester);
    await _doubleTap(tester, find.byType(TextField));
    final rest = _dividers(tester);
    expect(rest, everyElement(isTrue));

    final press = await tester.startGesture(
      tester.getCenter(find.text('Copy')),
    );
    await tester.pump(kPressTimeout);
    await tester.pumpAndSettle();

    expect(_dividers(tester), [false, false, ...rest.skip(2)]);

    await press.cancel();
    await tester.pumpAndSettle();

    expect(_dividers(tester), rest);
  }, variant: _mobile);

  testWidgets('new items drop a held item without a trace', (tester) async {
    final navigator = GlobalKey<NavigatorState>();
    PopupMenuItem item(String label) =>
        PopupMenuItem(label: label, onPressed: () {});
    final items = ValueNotifier([item('Copy'), item('Cut'), item('Paste')]);
    final selection = ValueNotifier(const Rect.fromLTWH(180, 200, 40, 20));
    addTearDown(items.dispose);
    addTearDown(selection.dispose);
    await tester.pumpWidget(
      HostApp(navigatorKey: navigator, home: const SizedBox.expand()),
    );
    unawaited(
      navigator.currentState!.push(
        EditMenuRoute(
          barrierLabel: 'close',
          items: items,
          selection: selection,
        ),
      ),
    );
    await tester.pumpAndSettle();
    final press = await tester.startGesture(
      tester.getCenter(find.text('Paste')),
    );
    await tester.pump(kPressTimeout);
    await tester.pumpAndSettle();

    items.value = [item('Copy'), item('Cut')];
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    expect(_dividers(tester), [true]);

    navigator.currentState!.pop();
    await tester.pumpAndSettle();
    await press.up();

    expect(tester.takeException(), isNull);
  });

  testWidgets('closing the popup hides the field menu with it', (tester) async {
    await _pumpField(tester);
    await _rightClick(tester, find.byType(TextField));
    expect(_toolbarShown(tester), isTrue);

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();

    expect(find.byType(PopupMenu), findsNothing);
    expect(_toolbarShown(tester), isFalse);
  }, variant: _desktop);

  testWidgets('selectable text opens the popup menu', (tester) async {
    await tester.pumpWidget(
      const TestApp(
        child: HostScaffold(body: Center(child: SelectableText('alpha beta'))),
      ),
    );
    await tester.pumpAndSettle();

    await _rightClick(tester, find.text('alpha beta'));

    expect(find.byType(PopupMenu), findsOneWidget);
    expect(find.text('Paste'), findsNothing);
  }, variant: _desktop);
}
