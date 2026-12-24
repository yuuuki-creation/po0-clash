import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:prism_ui/icons/glyphs.dart';
import 'package:prism_ui/lens_content.dart';
import 'package:prism_ui/prism_ui.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import '../helpers/test_app.dart';

void main() {
  test('corner curves lie on the superellipse the engine clips to', () {
    for (final (size, radius) in [
      (const Size(338, 62), 31.0),
      (const Size(84, 54), 27.0),
      (const Size(44, 44), 22.0),
      (const Size(270, 160), 34.0),
      (const Size(60, 200), 30.0),
    ]) {
      final corners = BorderRadius.circular(radius);
      final path = Path()
        ..addRSuperellipse(corners.toRSuperellipse(Offset.zero & size));
      final outline = [
        for (final metric in path.computeMetrics())
          for (var at = 0.0; at < metric.length; at += 0.02)
            metric.getTangentForOffset(at)!.position,
      ];
      double offPath(Offset point) =>
          outline.map((on) => (on - point).distance).reduce(math.min);

      final curves = liquidGlassCornerCurves(size, corners);
      final half = size.center(Offset.zero);
      final shift = half.dx - half.dy;
      final octants = [
        (
          a: half.dx,
          curve: curves.sublist(0, 4),
          center: Offset(curves[8], curves[9]),
          place: (Offset w) => half - Offset(w.dx, w.dy - shift),
        ),
        (
          a: half.dy,
          curve: curves.sublist(4, 8),
          center: Offset(curves[10], curves[11]),
          place: (Offset w) => half - Offset(w.dy + shift, w.dx),
        ),
      ];
      for (final (:a, :curve, :center, :place) in octants) {
        final [n, jx, jy, arc] = curve;
        for (var x = 0.0; x <= jx; x += jx / 16) {
          final y = math.pow(1 - math.pow(x / a, n), 1 / n) * a;
          expect(offPath(place(Offset(x, y))), lessThan(0.06));
        }
        final from = (Offset(jx, jy) - center).direction;
        for (var step = 0; step <= 8; step++) {
          final turn = from - (from - math.pi / 4) * step / 8;
          final point = center + Offset.fromDirection(turn, arc);
          expect(offPath(place(point)), lessThan(0.06));
        }
      }
    }
    expect(
      liquidGlassCornerCurves(const Size(40, 20), BorderRadius.zero),
      everyElement(0),
    );
  });

  testWidgets('a pane casts its shadow over its own layer, so that it does not '
      'read it', (tester) async {
    await tester.pumpWidget(
      TestApp(
        liquidGlass: LiquidGlassQuality.ultra,
        child: Center(
          child: RepaintBoundary(
            child: SizedBox(
              width: 100,
              height: 40,
              child: LiquidGlass(
                style: LiquidGlassStyle.banner(
                  ColorScheme.fromSeed(seedColor: const Color(0xFF6750A4)),
                ),
                shadows: const [BoxShadow(blurRadius: 4)],
              ),
            ),
          ),
        ),
      ),
    );
    final pane = tester.layers.singleWhere(
      (layer) => layer.runtimeType.toString() == '_LiquidGlassLayer',
    );

    expect(pane.nextSibling, isA<PictureLayer>());
    expect(pane.previousSibling, isNull);
  });

  testWidgets('the dock and the segmented control tell their content lens '
      'the color under it', (tester) async {
    await tester.pumpWidget(
      TestApp(
        liquidGlass: LiquidGlassQuality.ultra,
        theme: ThemeData(
          colorScheme: ColorScheme.fromSeed(
            seedColor: const Color(0xFF2196F3),
            brightness: Brightness.dark,
          ),
        ),
        themeMode: ThemeMode.light,
        child: Center(
          child: SizedBox(
            width: 304,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                SegmentedControl<int>(
                  segments: const [(0, 'One'), (1, 'Two')],
                  value: 0,
                  onChanged: (_) {},
                ),
                const SizedBox(height: 40),
                SizedBox(
                  height: 62,
                  child: FloatingNavigationBar(
                    destinations: const [
                      NavigationDockDestination(
                        glyph: Glyphs.close,
                        label: 'One',
                      ),
                      NavigationDockDestination(
                        glyph: Glyphs.arrowBack,
                        label: 'Two',
                      ),
                    ],
                    selectedIndex: 0,
                    onSelected: (_) {},
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    for (final (control, under) in <(Finder, Color Function(BuildContext))>[
      (
        find.byType(SegmentedControl<int>),
        (context) => context.raisedSurfaceLevel.colorOf(context.colorScheme),
      ),
      (
        find.byType(FloatingNavigationBar),
        (context) => SurfaceLevel.floatingOf(
          context.colorScheme,
        ).colorOf(context.colorScheme),
      ),
    ]) {
      final context = tester.element(control);
      final color = under(context);
      expect(color, isNot(context.colorScheme.surface));
      final rect = tester.getRect(control);
      final gesture = await tester.startGesture(
        rect.centerLeft + Offset(rect.width / 4, 0),
      );
      await tester.pumpAndSettle();

      final lens = tester.widget<LiquidGlass>(
        find.descendant(
          of: find.descendant(of: control, matching: find.byType(LensContent)),
          matching: find.byType(LiquidGlass),
        ),
      );
      expect(lens.style.ground, color);

      await gesture.up();
      await tester.pumpAndSettle();
    }
  });

  testWidgets('a pane of goo keeps to its pills', (tester) async {
    final key = GlobalKey();
    await tester.pumpWidget(
      HostApp(
        home: Center(
          child: RepaintBoundary(
            key: key,
            child: GooSurface(
              glass: LiquidGlassStyle.regular(
                ColorScheme.fromSeed(seedColor: const Color(0xFF2196F3)),
              ),
              color: const Color(0xFF2196F3),
              child: const Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  GooPane(child: SizedBox(width: 60, height: 30)),
                  SizedBox(width: 60),
                  GooPane(child: SizedBox(width: 60, height: 30)),
                ],
              ),
            ),
          ),
        ),
      ),
    );
    final boundary =
        key.currentContext!.findRenderObject()! as RenderRepaintBoundary;
    final image = boundary.toImageSync();
    addTearDown(image.dispose);

    await tester.runAsync(() async {
      final bytes = (await image.toByteData())!;
      int alphaAt(int x, int y) =>
          bytes.getUint8((y * image.width + x) * 4 + 3);
      expect(alphaAt(30, 15), greaterThan(0));
      expect(alphaAt(150, 15), greaterThan(0));
      expect(alphaAt(60, 15), 0);
      expect(alphaAt(119, 15), 0);
      expect(alphaAt(90, 15), 0);
    });
  });

  testWidgets('a snapshot taken without panes holds only what stands on them', (
    tester,
  ) async {
    final key = GlobalKey();
    await tester.pumpWidget(
      HostApp(
        home: Center(
          child: RepaintBoundary(
            key: key,
            child: const SizedBox.square(
              dimension: 40,
              child: LiquidGlass(
                style: LiquidGlassStyle(tint: Color(0xFF2196F3)),
              ),
            ),
          ),
        ),
      ),
    );
    final boundary =
        key.currentContext!.findRenderObject()! as RenderRepaintBoundary;
    final bare = LiquidGlass.withoutPanes(boundary.toImageSync);
    final glass = boundary.toImageSync();
    addTearDown(bare.dispose);
    addTearDown(glass.dispose);

    Future<int> centerAlpha(ui.Image image) async {
      final bytes = (await image.toByteData())!;
      return bytes.getUint8(
        ((image.height ~/ 2) * image.width + image.width ~/ 2) * 4 + 3,
      );
    }

    await tester.runAsync(() async {
      expect(await centerAlpha(bare), 0);
      expect(await centerAlpha(glass), greaterThan(0));
    });
  });
}
