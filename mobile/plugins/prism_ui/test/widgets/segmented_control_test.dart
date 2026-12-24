import 'dart:math' as math;

import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/lens_content.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

const _labels = ['All', 'Active 12', 'Failed'];
const _ratio = 36 / 28;
const _liftX = 12 * _ratio;
const _liftY = 8 * _ratio;

Widget _app({
  required ValueChanged<int> onChanged,
  int value = 1,
  double? width,
  TextDirection direction = TextDirection.ltr,
  LiquidGlassQuality? glass,
  bool reducedMotion = false,
}) => TestApp(
  liquidGlass: glass,
  child: MediaQuery(
    data: MediaQueryData(disableAnimations: reducedMotion),
    child: Directionality(
      textDirection: direction,
      child: Center(
        child: SizedBox(
          width: width,
          child: SegmentedControl<int>(
            segments: [
              for (final (index, label) in _labels.indexed) (index, label),
            ],
            value: value,
            onChanged: onChanged,
          ),
        ),
      ),
    ),
  ),
);

final _control = find.byType(SegmentedControl<int>);
final _presses = find.descendant(
  of: _control,
  matching: find.byType(PressSurface),
);

Finder _thumb() => find.descendant(
  of: _control,
  matching: find.byWidgetPredicate(
    (widget) => widget.runtimeType.toString() == '_Thumb',
  ),
);

Future<void> _frames(WidgetTester tester, int milliseconds) async {
  for (var elapsed = 0; elapsed <= milliseconds; elapsed += 16) {
    await tester.pump(const Duration(milliseconds: 16));
  }
}

class _Counter extends CustomPainter {
  int paints = 0;

  @override
  void paint(Canvas canvas, Size size) => paints++;

  @override
  bool shouldRepaint(_Counter oldDelegate) => false;
}

final _outsideLens = find.byWidgetPredicate(
  (widget) => widget.runtimeType.toString() == 'OutsideLens',
);

Color _thumbFill(WidgetTester tester) =>
    (tester
                .widget<DecoratedBox>(
                  find.descendant(
                    of: _thumb(),
                    matching: find.byType(DecoratedBox),
                  ),
                )
                .decoration
            as ShapeDecoration)
        .color!;

final _panes = find.descendant(
  of: _control,
  matching: find.byType(LiquidGlass),
);

Finder _lensPane() =>
    find.descendant(of: _thumb(), matching: find.byType(LiquidGlass));

final _bend = find.descendant(
  of: find.byType(LensContent),
  matching: find.byType(LiquidGlass),
);

final _lensLabelsPaint = find.byWidgetPredicate(
  (widget) =>
      widget is CustomPaint &&
      widget.painter.runtimeType.toString() == '_LensLabels',
);

Color _lensInk(WidgetTester tester) =>
    _lensLabelsOf(tester).first.text!.style!.color!;

List<TextPainter> _lensLabelsOf(WidgetTester tester) {
  final painter = tester.widget<CustomPaint>(_lensLabelsPaint).painter!;
  return (painter as dynamic).labels as List<TextPainter>;
}

void main() {
  testWidgets('a stretched control shares the width equally and its thumb '
      'rests on the chosen segment, in either direction', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();

    expect(tester.getSize(_control), const Size(304, 44));
    for (final index in [0, 1, 2]) {
      expect(
        tester.getSize(_presses.at(index)).width,
        moreOrLessEquals(296 / 3, epsilon: 0.01),
      );
    }
    expect(
      tester.getRect(_thumb()).left,
      moreOrLessEquals(tester.getRect(_presses.at(0)).left),
    );
    expect(tester.getSize(_thumb()).width, moreOrLessEquals(296 / 3));
    expect(tester.getSize(_thumb()).height, 36);

    await tester.pumpWidget(
      _app(
        onChanged: (_) {},
        value: 0,
        width: 304,
        direction: TextDirection.rtl,
      ),
    );
    await tester.pumpAndSettle();
    expect(
      tester.getRect(_presses.at(0)).left,
      greaterThan(tester.getRect(_presses.at(2)).left),
    );
    expect(
      tester.getRect(_thumb()).left,
      moreOrLessEquals(tester.getRect(_presses.at(0)).left),
    );
    expect(
      tester.getRect(_thumb()).right,
      moreOrLessEquals(tester.getRect(_presses.at(0)).right),
    );
  });

  testWidgets('the lens lifts and stretches over a slide to a new value and '
      'comes down on it', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    final home = tester.getRect(_presses.at(0));
    final end = tester.getRect(_presses.at(2));

    await tester.pumpWidget(_app(onChanged: (_) {}, value: 2, width: 304));
    var widest = 0.0;
    var tallest = 0.0;
    var farthest = 0.0;
    for (var elapsed = 0; elapsed < 1600; elapsed += 16) {
      await tester.pump(const Duration(milliseconds: 16));
      final lens = tester.getRect(_thumb());
      widest = math.max(widest, lens.width);
      tallest = math.max(tallest, lens.height);
      farthest = math.max(farthest, lens.center.dx);
    }
    await tester.pumpAndSettle();

    expect(widest, greaterThan(home.width + 2 * _liftX));
    expect(tallest, greaterThan(home.height + _liftY));
    expect(farthest, greaterThan(end.center.dx));
    final rest = tester.getRect(_thumb());
    expect(rest.left, moreOrLessEquals(end.left));
    expect(rest.size.width, moreOrLessEquals(end.width));
    expect(rest.size.height, moreOrLessEquals(end.height));
  });

  testWidgets('with reduced motion the thumb moves at once', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      _app(onChanged: (_) {}, value: 0, width: 304, reducedMotion: true),
    );
    await tester.pumpWidget(
      _app(onChanged: (_) {}, value: 2, width: 304, reducedMotion: true),
    );
    expect(
      tester.getRect(_thumb()).left,
      moreOrLessEquals(tester.getRect(_presses.at(2)).left),
    );
  });

  testWidgets('a press on the thumb lifts it into a lens that stands '
      'proud of the track', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    final track = tester.getRect(_control);
    final thumb = tester.getRect(_thumb());

    final gesture = await tester.startGesture(thumb.center);
    await tester.pump();
    await _frames(tester, 600);
    final lens = tester.getRect(_thumb());

    expect(lens.center.dx, moreOrLessEquals(thumb.center.dx));
    expect(lens.width, moreOrLessEquals(thumb.width + 2 * _liftX));
    expect(lens.height, moreOrLessEquals(thumb.height + 2 * _liftY));
    expect(track.top - lens.top, moreOrLessEquals(6.3, epsilon: 0.1));
    expect(lens.left, lessThan(track.left));

    await gesture.up();
    await tester.pumpAndSettle();
    expect(tester.getRect(_thumb()).size.height, moreOrLessEquals(36));
  });

  testWidgets('dragging the thumb carries it after the finger, and letting go '
      'chooses the segment the finger is over', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final changes = <int>[];
    await tester.pumpWidget(_app(onChanged: changes.add, value: 0, width: 304));
    await tester.pumpAndSettle();

    final start = tester.getCenter(_thumb());
    final gesture = await tester.startGesture(start);
    await gesture.moveBy(const Offset(120, 0));
    await tester.pump(const Duration(milliseconds: 16));
    expect(tester.getCenter(_thumb()).dx, lessThan(start.dx + 120));
    await _frames(tester, 1500);
    expect(tester.getCenter(_thumb()).dx, moreOrLessEquals(start.dx + 120));
    expect(tester.getCenter(_thumb()).dy, start.dy);
    expect(changes, isEmpty);
    await gesture.moveBy(const Offset(500, 0));
    await _frames(tester, 1500);
    final last = tester.getCenter(_presses.at(2)).dx;
    expect(tester.getCenter(_thumb()).dx, moreOrLessEquals(last + 12));
    await gesture.up();
    await tester.pumpAndSettle();

    expect(changes, [2]);
  });

  testWidgets('a release chooses by where the finger is and not by how fast '
      'it was going', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final changes = <int>[];
    await tester.pumpWidget(_app(onChanged: changes.add, value: 0, width: 304));
    await tester.pumpAndSettle();
    final thumb = tester.getRect(_thumb());

    var gesture = await tester.startGesture(thumb.center);
    for (var step = 1; step <= 2; step++) {
      await gesture.moveBy(
        const Offset(20, 0),
        timeStamp: Duration(milliseconds: 8 * step),
      );
    }
    await gesture.up(timeStamp: const Duration(milliseconds: 20));
    await tester.pumpAndSettle();
    expect(changes, isEmpty);

    gesture = await tester.startGesture(thumb.center);
    await gesture.moveBy(Offset(thumb.width * 0.6, 0));
    await _frames(tester, 1500);
    await gesture.up();
    await tester.pumpAndSettle();
    expect(changes, [1]);
  });

  testWidgets('a fast drag stretches the lens along the way and squashes it '
      'on stopping, the area staying about the same', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    final thumb = tester.getRect(_thumb());
    final held = Size(thumb.width + 2 * _liftX, thumb.height + 2 * _liftY);

    final gesture = await tester.startGesture(thumb.center);
    await _frames(tester, 600);
    var widest = 0.0;
    var narrowest = double.infinity;
    var area = 1.0;
    for (var step = 1; step <= 12; step++) {
      await gesture.moveBy(const Offset(20, 0));
      await tester.pump(const Duration(milliseconds: 16));
      widest = math.max(widest, tester.getSize(_thumb()).width);
    }
    for (var elapsed = 0; elapsed < 900; elapsed += 16) {
      await tester.pump(const Duration(milliseconds: 16));
      final size = tester.getSize(_thumb());
      narrowest = math.min(narrowest, size.width);
      area = math.max(
        area,
        size.width * size.height / (held.width * held.height),
      );
    }

    expect(widest, greaterThan(held.width * 1.03));
    expect(narrowest, lessThan(held.width * 0.99));
    expect(area, lessThan(1.1));
    await gesture.up();
    await tester.pumpAndSettle();
  });

  testWidgets('a press on another segment dims its label to a fifth and '
      'gives it back, and does not lift the lens', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    final label = find.ancestor(
      of: find.text('Failed'),
      matching: find.byType(Opacity),
    );
    double opacity() => tester.widget<Opacity>(label).opacity;

    final gesture = await tester.startGesture(tester.getCenter(_presses.at(2)));
    await _frames(tester, 800);
    expect(opacity(), moreOrLessEquals(0.2, epsilon: 0.01));
    expect(tester.getSize(_thumb()).height, moreOrLessEquals(36));

    await gesture.cancel();
    await _frames(tester, 800);
    expect(opacity(), moreOrLessEquals(1, epsilon: 0.01));
  });

  testWidgets('a drag short of the next segment springs back and chooses '
      'nothing', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final changes = <int>[];
    await tester.pumpWidget(_app(onChanged: changes.add, value: 0, width: 304));
    await tester.pumpAndSettle();

    final gesture = await tester.startGesture(tester.getCenter(_thumb()));
    await gesture.moveBy(const Offset(30, 0));
    await tester.pump(const Duration(milliseconds: 16));
    await gesture.up();
    await tester.pumpAndSettle();

    expect(changes, isEmpty);
    expect(tester.getRect(_thumb()), tester.getRect(_presses.at(0)));
  });

  testWidgets('a drag that starts off the thumb does not move it', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final changes = <int>[];
    await tester.pumpWidget(_app(onChanged: changes.add, value: 0, width: 304));
    await tester.pumpAndSettle();

    final gesture = await tester.startGesture(tester.getCenter(_presses.at(2)));
    await gesture.moveBy(const Offset(-120, 0));
    await tester.pump(const Duration(milliseconds: 16));
    expect(tester.getRect(_thumb()), tester.getRect(_presses.at(0)));
    await gesture.cancel();
    expect(changes, isEmpty);
  });

  testWidgets('with Liquid Glass off the control stays solid, a raised track '
      'under a primary thumb, held or not', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    final context = tester.element(_control);
    final track = tester.widget<DecoratedBox>(
      find.descendant(of: _control, matching: find.byType(DecoratedBox)).first,
    );
    expect(
      (track.decoration as ShapeDecoration).color,
      context.raisedSurfaceLevel.colorOf(context.colorScheme),
    );

    final gesture = await tester.startGesture(tester.getCenter(_thumb()));
    await _frames(tester, 400);

    expect(_panes, findsNothing);
    expect(_thumbFill(tester), context.colorScheme.primary);
    expect(_lensInk(tester), context.colorScheme.onPrimary);

    await gesture.up();
    await tester.pumpAndSettle();
  });

  for (final quality in LiquidGlassQuality.values) {
    testWidgets('on ${quality.name} glass a held thumb turns into a clear lens '
        'with dark labels, and is solid again once let go', (tester) async {
      tester.view.physicalSize = const Size(400, 200);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(
        _app(onChanged: (_) {}, value: 0, width: 304, glass: quality),
      );
      await tester.pumpAndSettle();
      final colorScheme = tester.element(_control).colorScheme;
      expect(_panes, findsNothing);
      expect(_thumbFill(tester), colorScheme.primary);
      expect(_lensInk(tester), colorScheme.onPrimary);

      final gesture = await tester.startGesture(tester.getCenter(_thumb()));
      await tester.pumpAndSettle();

      final lens = tester.widget<LiquidGlass>(_lensPane());
      expect(
        lens.style,
        LiquidGlassStyle.lens(colorScheme).copyWith(dispersion: 0),
      );
      expect(
        _bend,
        quality == LiquidGlassQuality.ultra ? findsOneWidget : findsNothing,
      );
      // Where nothing bends, a LensContent would cut the labels a second time.
      expect(
        find.byType(LensContent),
        quality == LiquidGlassQuality.ultra ? findsOneWidget : findsNothing,
      );
      expect(_thumbFill(tester).a, 0);
      expect(_lensInk(tester), colorScheme.onSurface);

      await gesture.up();
      await tester.pumpAndSettle();
      expect(_panes, findsNothing);
      expect(_thumbFill(tester), colorScheme.primary);
      expect(_lensInk(tester), colorScheme.onPrimary);
    });
  }

  for (final direction in TextDirection.values) {
    testWidgets('on ultra glass a pane under the held lens bends the labels it '
        'shows, ${direction.name}', (tester) async {
      tester.view.physicalSize = const Size(400, 200);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(
        _app(
          onChanged: (_) {},
          value: 0,
          width: 304,
          direction: direction,
          glass: LiquidGlassQuality.ultra,
        ),
      );
      await tester.pumpAndSettle();
      expect(_bend, findsNothing);

      final gesture = await tester.startGesture(tester.getCenter(_thumb()));
      await tester.pumpAndSettle();
      await gesture.moveBy(
        Offset(direction == TextDirection.ltr ? 60 : -60, 0),
      );
      await tester.pumpAndSettle();

      expect(tester.widget<LiquidGlass>(_bend).style.refraction, isPositive);
      expect(
        tester.getRect(_bend),
        rectMoreOrLessEquals(tester.getRect(_thumb()), epsilon: 0.01),
      );
      expect(
        find.descendant(
          of: find.byType(LensContent),
          matching: _lensLabelsPaint,
        ),
        findsOneWidget,
      );

      await gesture.up();
      await tester.pumpAndSettle();
      expect(_bend, findsNothing);
    });
  }

  testWidgets('the lens casts its shadow around itself and none of it shows '
      'through the glass', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final key = GlobalKey();
    debugDisableShadows = false;
    try {
      await tester.pumpWidget(
        TestApp(
          liquidGlass: LiquidGlassQuality.ultra,
          theme: ThemeData(),
          themeMode: ThemeMode.light,
          child: RepaintBoundary(
            key: key,
            child: ColoredBox(
              color: const Color(0xFFFFFFFF),
              child: Center(
                child: SizedBox(
                  width: 304,
                  child: SegmentedControl<int>(
                    segments: [
                      for (final (index, label) in _labels.indexed)
                        (index, label),
                    ],
                    value: 0,
                    onChanged: (_) {},
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final control = tester.getRect(_control);
      final gesture = await tester.startGesture(tester.getCenter(_thumb()));
      await _frames(tester, 600);
      final lens = tester.getRect(_thumb());

      final image =
          (key.currentContext!.findRenderObject()! as RenderRepaintBoundary)
              .toImageSync();
      await tester.runAsync(() async {
        final bytes = (await image.toByteData())!;
        int redAt(Offset point) => bytes.getUint8(
          (point.dy.round() * image.width + point.dx.round()) * 4,
        );
        final underLabel = control.bottom - 5;
        final through = redAt(Offset(lens.center.dx, underLabel));
        final track = redAt(Offset(control.right - 54, underLabel));
        expect((through - track).abs(), lessThanOrEqualTo(1));
        final around = redAt(Offset(lens.center.dx, lens.bottom + 3));
        expect(around, inInclusiveRange(236, 248));
      });
      image.dispose();

      await gesture.up();
      await tester.pumpAndSettle();
    } finally {
      debugDisableShadows = true;
    }
  });

  testWidgets('a dragged lens let go is solid again while it still wobbles', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      _app(
        onChanged: (_) {},
        value: 0,
        width: 304,
        glass: LiquidGlassQuality.ultra,
      ),
    );
    await tester.pumpAndSettle();
    final gesture = await tester.startGesture(tester.getCenter(_thumb()));
    await _frames(tester, 300);
    for (var i = 0; i < 4; i++) {
      await gesture.moveBy(const Offset(25, 0));
      await tester.pump(const Duration(milliseconds: 16));
    }
    await gesture.up();
    await _frames(tester, 480);

    expect(tester.binding.hasScheduledFrame, isTrue);
    expect(_panes, findsNothing);
    await tester.pumpAndSettle();
  });

  testWidgets('a drag on ultra glass takes one snapshot a frame, for the lens '
      'and the pane that bends its labels', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      _app(
        onChanged: (_) {},
        value: 0,
        width: 304,
        glass: LiquidGlassQuality.ultra,
      ),
    );
    await tester.pumpAndSettle();
    final gesture = await tester.startGesture(tester.getCenter(_thumb()));
    await tester.pump();
    for (var i = 0; i < 5; i++) {
      await gesture.moveBy(const Offset(20, 0));
      LiquidGlassDebug.lastCapture = null;
      await tester.pump(const Duration(milliseconds: 16));
      final capture = LiquidGlassDebug.lastCapture!;
      expect(capture.snapshots, 1);
      expect(capture.panes, hasLength(2));
    }
    await gesture.up();
    await tester.pumpAndSettle();
  });

  testWidgets('a screen reader reads the chosen segment as selected and '
      'activates another as a press would', (tester) async {
    final semantics = tester.ensureSemantics();
    final changes = <int>[];
    await tester.pumpWidget(_app(onChanged: changes.add, width: 304));
    await tester.pumpAndSettle();

    expect(
      tester.getSemantics(find.text('Active 12')),
      matchesSemantics(
        label: 'Active 12',
        isButton: true,
        isSelected: true,
        hasSelectedState: true,
        hasTapAction: true,
        isEnabled: true,
        hasEnabledState: true,
        isFocusable: true,
        hasFocusAction: true,
      ),
    );
    tester.semantics.tap(find.semantics.byLabel('Failed'));
    expect(changes, [2]);
    semantics.dispose();
  });

  testWidgets('the lens draws every label in the chosen weight inside its '
      'own shape, over labels of the regular weight', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    final lensLabels = find.descendant(
      of: _control,
      matching: find.byWidgetPredicate(
        (widget) =>
            widget is CustomPaint &&
            widget.painter.runtimeType.toString() == '_LensLabels',
      ),
    );

    final painted =
        (tester.widget<CustomPaint>(lensLabels).painter! as dynamic).labels
            as List<TextPainter>;
    expect(painted.map((label) => label.text!.style!.fontWeight), [
      for (final _ in _labels) FontWeight.w500,
    ]);
    expect(
      tester.renderObject(lensLabels),
      paints
        ..clipPath()
        ..paragraph()
        ..paragraph()
        ..paragraph(),
    );
    for (final label in _labels) {
      expect(
        tester.widget<Text>(find.text(label)).style!.fontWeight,
        FontWeight.w400,
      );
    }
  });

  testWidgets('a drag taken over by a scroll drops the lens back on the '
      'value and chooses nothing', (tester) async {
    tester.view.physicalSize = const Size(400, 400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final changes = <int>[];
    await tester.pumpWidget(
      TestApp(
        child: Directionality(
          textDirection: TextDirection.ltr,
          child: SingleChildScrollView(
            child: Column(
              children: [
                SegmentedControl<int>(
                  segments: [
                    for (final (index, label) in _labels.indexed)
                      (index, label),
                  ],
                  value: 1,
                  onChanged: changes.add,
                ),
                const SizedBox(height: 1200),
              ],
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final rest = tester.getRect(_thumb());

    final gesture = await tester.startGesture(rest.center);
    await _frames(tester, 400);
    expect(tester.getRect(_thumb()).height, greaterThan(rest.height + 8));
    await gesture.moveBy(const Offset(0, -120));
    await _frames(tester, 1500);
    await gesture.up();
    await tester.pumpAndSettle();

    expect(changes, isEmpty);
    expect(
      tester.getRect(_thumb()).center.dx,
      moreOrLessEquals(rest.center.dx),
    );
    expect(tester.getRect(_thumb()).height, moreOrLessEquals(rest.height));
  });

  testWidgets('a value that is no segment cuts no hole in the labels and '
      'draws no lens', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 9, width: 304));
    await tester.pumpAndSettle();

    expect(_thumb(), findsNothing);
    expect(tester.renderObject(_outsideLens).debugLayer, isNull);

    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    expect(tester.renderObject(_outsideLens).debugLayer, isA<ClipPathLayer>());
  });

  testWidgets('the labels are laid out again only when what they are made '
      'of changes', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    final first = _lensLabelsOf(tester);

    await tester.pumpWidget(_app(onChanged: (_) {}, value: 2, width: 304));
    await tester.pumpAndSettle();
    expect(identical(_lensLabelsOf(tester), first), isTrue);

    await tester.pumpWidget(_app(onChanged: (_) {}, value: 2, width: 280));
    await tester.pumpAndSettle();
    expect(identical(_lensLabelsOf(tester), first), isFalse);
  });

  for (final glass in [null, LiquidGlassQuality.ultra]) {
    testWidgets('moving the lens repaints the control and nothing outside it '
        '(glass ${glass == null ? 'off' : 'on'})', (tester) async {
      tester.view.physicalSize = const Size(400, 200);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final counter = _Counter();
      await tester.pumpWidget(
        TestApp(
          liquidGlass: glass,
          child: Directionality(
            textDirection: TextDirection.ltr,
            child: Center(
              child: RepaintBoundary(
                child: CustomPaint(
                  painter: counter,
                  child: SizedBox(
                    width: 304,
                    child: SegmentedControl<int>(
                      segments: [
                        for (final (index, label) in _labels.indexed)
                          (index, label),
                      ],
                      value: 0,
                      onChanged: (_) {},
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final painted = counter.paints;
      final thumb = tester.getRect(_thumb());

      final gesture = await tester.startGesture(thumb.center);
      await _frames(tester, 200);
      for (var i = 0; i < 12; i++) {
        await gesture.moveBy(const Offset(14, 0));
        await tester.pump(const Duration(milliseconds: 16));
      }
      await _frames(tester, 400);
      final dragged = tester.getRect(_thumb()).center.dx;
      await gesture.up();
      await _frames(tester, 1400);

      expect(dragged, greaterThan(thumb.center.dx + 100));
      expect(counter.paints, painted);
    });
  }

  testWidgets('a lens flicked to an end and back reaches no further past '
      'the control than the exported overhang', (tester) async {
    tester.view.physicalSize = const Size(800, 400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 360));
    await tester.pumpAndSettle();
    final control = tester.getRect(_control);
    var up = 0.0;
    var down = 0.0;
    var left = 0.0;
    var right = 0.0;
    void look() {
      final lens = tester.getRect(_thumb());
      up = math.max(up, control.top - lens.top);
      down = math.max(down, lens.bottom - control.bottom);
      left = math.max(left, control.left - lens.left);
      right = math.max(right, lens.right - control.right);
    }

    for (final step in [30.0, 120.0]) {
      for (final toEnd in [true, false]) {
        final gesture = await tester.startGesture(tester.getCenter(_thumb()));
        final direction = toEnd ? 1.0 : -1.0;
        for (final sign in [direction, -direction]) {
          for (var i = 0; i < 40; i++) {
            await gesture.moveBy(Offset(sign * step, 0));
            await tester.pump(const Duration(milliseconds: 16));
            look();
          }
        }
        await gesture.up();
        for (var i = 0; i < 90; i++) {
          await tester.pump(const Duration(milliseconds: 16));
          look();
        }
      }
    }

    expect(up, lessThanOrEqualTo(segmentedControlOverhangY));
    expect(down, lessThanOrEqualTo(segmentedControlOverhangY));
    expect(left, lessThanOrEqualTo(36));
    expect(right, lessThanOrEqualTo(36));
    expect(up, greaterThan(_liftY - 4));
  });

  testWidgets('a value or segments that change under a finger are taken when '
      'it lets go', (tester) async {
    tester.view.physicalSize = const Size(800, 400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final changes = <int>[];
    Widget app(int value, int count) => TestApp(
      child: Directionality(
        textDirection: TextDirection.ltr,
        child: Center(
          child: SizedBox(
            width: 300,
            child: SegmentedControl<int>(
              segments: [for (var i = 0; i < count; i++) (i, 'Segment $i')],
              value: value,
              onChanged: changes.add,
            ),
          ),
        ),
      ),
    );
    await tester.pumpWidget(app(1, 3));
    await tester.pumpAndSettle();

    final gesture = await tester.startGesture(tester.getCenter(_thumb()));
    await _frames(tester, 200);
    await tester.pumpWidget(app(2, 3));
    await _frames(tester, 200);
    await gesture.up();
    await tester.pumpAndSettle();

    expect(changes, [1]);

    changes.clear();
    await tester.pumpWidget(app(2, 3));
    await tester.pumpAndSettle();
    final grab = await tester.startGesture(tester.getCenter(_thumb()));
    await _frames(tester, 200);
    await tester.pumpWidget(app(0, 2));
    await grab.moveBy(const Offset(-40, 0));
    await _frames(tester, 200);
    await grab.up();
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    expect(changes.every((value) => value < 2), isTrue);
    expect(tester.getRect(_thumb()).center.dx, lessThan(450));
  });

  testWidgets('a segment still under the lens that is leaving it can be '
      'tapped', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final changes = <int>[];
    await tester.pumpWidget(_app(onChanged: changes.add, value: 0, width: 304));
    await tester.pumpAndSettle();
    final all = tester.getCenter(find.text('All'));

    await tester.pumpWidget(_app(onChanged: changes.add, value: 2, width: 304));
    await _frames(tester, 16);
    expect(tester.getRect(_thumb()).contains(all), isTrue);
    await tester.tapAt(all);
    await tester.pump();

    expect(changes, [0]);
  });

  testWidgets('moving the thumb rebuilds only the thumb and leaves the labels '
      'unpainted', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();
    final labels = tester.renderObject<RenderRepaintBoundary>(
      find
          .ancestor(
            of: find.text('All'),
            matching: find.byType(RepaintBoundary),
          )
          .first,
    );
    final rebuilt = <Type>{};
    debugOnRebuildDirtyWidget = (element, _) =>
        rebuilt.add(element.widget.runtimeType);
    addTearDown(() => debugOnRebuildDirtyWidget = null);

    await tester.pumpWidget(_app(onChanged: (_) {}, value: 2, width: 304));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
    rebuilt.clear();
    final painted = labels.debugSymmetricPaintCount;
    final thumb = tester.getRect(_thumb()).left;
    await tester.pump(const Duration(milliseconds: 16));
    await tester.pump(const Duration(milliseconds: 16));

    expect(tester.getRect(_thumb()).left, isNot(thumb));
    expect(labels.debugSymmetricPaintCount, painted);
    expect(rebuilt, isNot(contains(PressSurface)));
    expect(rebuilt, isNot(contains(Text)));
    expect(rebuilt, isNot(contains(SegmentedControl<int>)));
  });

  testWidgets('a flick from the end segment takes the lens no more than 12 '
      'past the center of the last', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 2, width: 304));
    await tester.pumpAndSettle();
    final end = tester.getCenter(_presses.at(2)).dx;

    final gesture = await tester.startGesture(tester.getCenter(_thumb()));
    await _frames(tester, 600);
    for (var step = 1; step <= 4; step++) {
      await gesture.moveBy(
        const Offset(30, 0),
        timeStamp: Duration(milliseconds: 600 + 8 * step),
      );
    }
    await gesture.up(timeStamp: const Duration(milliseconds: 640));
    var farthest = 0.0;
    for (var elapsed = 0; elapsed < 1600; elapsed += 16) {
      await tester.pump(const Duration(milliseconds: 16));
      farthest = math.max(farthest, tester.getCenter(_thumb()).dx);
    }
    await tester.pumpAndSettle();

    expect(farthest, lessThanOrEqualTo(end + 12 + 0.5));
    expect(tester.getCenter(_thumb()).dx, moreOrLessEquals(end));
  });

  testWidgets('a choice the parent does not adopt leaves the thumb back on '
      'the value', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final asked = <int>[];
    await tester.pumpWidget(_app(onChanged: asked.add, value: 0, width: 304));
    await tester.pumpAndSettle();

    final gesture = await tester.startGesture(tester.getCenter(_thumb()));
    await gesture.moveBy(const Offset(190, 0));
    await tester.pump(const Duration(milliseconds: 16));
    await gesture.up();
    await tester.pumpAndSettle();

    expect(asked, [2]);
    expect(tester.getRect(_thumb()), tester.getRect(_presses.at(0)));
  });

  testWidgets('a press on the thumb that is unmounted before it drags '
      'leaves nothing behind', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(_app(onChanged: (_) {}, value: 0, width: 304));
    await tester.pumpAndSettle();

    await tester.startGesture(tester.getCenter(_thumb()));
    await tester.pump();
    await tester.pumpWidget(const TestApp(child: SizedBox()));
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
  });

  testWidgets('in right to left the thumb follows the finger and a drag '
      'leftwards chooses the next segment', (tester) async {
    tester.view.physicalSize = const Size(400, 200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final changes = <int>[];
    await tester.pumpWidget(
      _app(
        onChanged: changes.add,
        value: 0,
        width: 304,
        direction: TextDirection.rtl,
      ),
    );
    await tester.pumpAndSettle();

    final start = tester.getCenter(_thumb());
    final gesture = await tester.startGesture(start);
    await gesture.moveBy(const Offset(-120, 0));
    await _frames(tester, 1500);
    expect(tester.getCenter(_thumb()).dx, moreOrLessEquals(start.dx - 120));
    await gesture.up();
    await tester.pumpAndSettle();

    expect(changes, [1]);
  });
}
