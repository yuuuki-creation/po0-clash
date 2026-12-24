import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

Widget _onGlass(Color? fill, Widget Function(ButtonStyle style) build) =>
    TonalButtonTheme(
      glass: true,
      child: Builder(
        builder: (context) => build(
          ButtonStyle.from(
            backgroundLayer: LiquidGlass.buttonBackground(
              context.colorScheme,
              (_) => fill,
            ),
          ),
        ),
      ),
    );

void main() {
  const content = SizedBox.square(key: ValueKey('content'), dimension: 20);

  Future<ColorScheme> focus(WidgetTester tester, Widget control) async {
    await tester.pumpWidget(
      TestApp(remoteFocus: true, child: Center(child: control)),
    );
    await tester.pumpAndSettle();
    final element = tester.element(find.byKey(const ValueKey('content')));
    Focus.of(element).requestFocus();
    await tester.pumpAndSettle();
    expect(Focus.of(element).hasFocus, isTrue);
    return element.colorScheme;
  }

  Color surfaceRing(WidgetTester tester) {
    final side = tester.widget<CardSurface>(find.byType(CardSurface)).side;
    expect(side.width, 2);
    return side.color;
  }

  Color primary(ColorScheme colors) => colors.primary;
  Color onSurface(ColorScheme colors) => colors.onSurface;

  final cases = <String, (Widget Function(), Color Function(ColorScheme))>{
    'a filled button': (
      () => FilledButton(onPressed: () {}, child: content),
      onSurface,
    ),
    'a filled button tinted by its focus overlay': (
      () => FilledButton(
        onPressed: () {},
        style: const ButtonStyle(
          overlayColor: WidgetStatePropertyAll(Color(0x1AFFFFFF)),
        ),
        child: content,
      ),
      onSurface,
    ),
    'a text button': (
      () => TextButton(onPressed: () {}, child: content),
      primary,
    ),
    'an outlined button': (
      () => OutlinedButton(onPressed: () {}, child: content),
      primary,
    ),
    'a plain icon button': (
      () => IconButton(onPressed: () {}, icon: content),
      primary,
    ),
    'a button filled with another color': (
      () => FilledButton(
        onPressed: () {},
        style: ButtonStyle.from(backgroundColor: const Color(0xFF8B0000)),
        child: content,
      ),
      primary,
    ),
    'a disabled filled button': (
      () => Builder(
        builder: (context) => MediaQuery(
          data: MediaQuery.of(
            context,
          ).copyWith(navigationMode: NavigationMode.directional),
          child: const FilledButton(onPressed: null, child: content),
        ),
      ),
      primary,
    ),
    'a filled button on glass': (
      () => TonalButtonTheme(
        glass: true,
        child: FilledButton(onPressed: () {}, child: content),
      ),
      onSurface,
    ),
    'a filled button whose own glass is another color': (
      () => _onGlass(
        const Color(0xFF8B0000),
        (style) => FilledButton(onPressed: () {}, style: style, child: content),
      ),
      primary,
    ),
    'a filled button whose own glass is clear': (
      () => _onGlass(
        null,
        (style) => FilledButton(onPressed: () {}, style: style, child: content),
      ),
      primary,
    ),
    'a selected icon button whose own glass is clear': (
      () => _onGlass(
        null,
        (style) => IconButton(
          isSelected: true,
          onPressed: () {},
          style: style,
          icon: content,
        ),
      ),
      primary,
    ),
    'a filled button in a group': (
      () => TonalButtonTheme(
        grouped: true,
        child: FilledButton(onPressed: () {}, child: content),
      ),
      primary,
    ),
    'a selected icon button on tinted glass': (
      () => TonalButtonTheme(
        glass: true,
        child: IconButton(isSelected: true, onPressed: () {}, icon: content),
      ),
      onSurface,
    ),
    'an icon button on clear glass': (
      () => TonalButtonTheme(
        glass: true,
        child: IconButton(onPressed: () {}, icon: content),
      ),
      primary,
    ),
  };

  for (final MapEntry(key: name, value: (build, expected)) in cases.entries) {
    testWidgets('$name is ringed in the color that shows on it', (
      tester,
    ) async {
      final colors = await focus(tester, build());
      expect(surfaceRing(tester), expected(colors));
      expect(colors.onSurface, isNot(colors.primary));
    });
  }

  testWidgets('a primary-filled surface is ringed in onSurface', (
    tester,
  ) async {
    late Color fill;
    final colors = await focus(
      tester,
      Builder(
        builder: (context) => PressSurface(
          fill: fill = context.colorScheme.primary,
          shape: AppShape.full,
          onPressed: () {},
          child: content,
        ),
      ),
    );
    expect(fill, colors.primary);
    expect(surfaceRing(tester), colors.onSurface);
  });

  testWidgets('a ring color given to a primary-filled surface wins', (
    tester,
  ) async {
    const given = Color(0xFF8B0000);
    await focus(
      tester,
      Builder(
        builder: (context) => PressSurface(
          fill: context.colorScheme.primary,
          ringColor: given,
          shape: AppShape.full,
          onPressed: () {},
          child: content,
        ),
      ),
    );
    expect(surfaceRing(tester), given);
  });

  for (final selected in [true, false]) {
    testWidgets('a ${selected ? 'selected' : 'resting'} connected button is '
        'ringed in the color that shows on it', (tester) async {
      final colors = await focus(
        tester,
        ConnectedButton(
          selected: selected,
          first: true,
          last: true,
          outer: 20,
          inner: 8,
          background: const Color(0xFFEEEEEE),
          onTap: () {},
          semanticLabel: 'choice',
          builder: (_) => content,
        ),
      );
      final box = tester.widget<DecoratedBox>(
        find
            .descendant(
              of: find.byType(FocusRing),
              matching: find.byWidgetPredicate(
                (widget) =>
                    widget is DecoratedBox &&
                    widget.position == DecorationPosition.foreground,
              ),
            )
            .first,
      );
      final shape = (box.decoration as ShapeDecoration).shape as OutlinedBorder;
      expect(shape.side.color, selected ? colors.onSurface : colors.primary);
    });
  }
}
