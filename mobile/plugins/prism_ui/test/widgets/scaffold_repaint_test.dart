import 'dart:ui' as ui;

import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

class _PaintProbe extends SingleChildRenderObjectWidget {
  const _PaintProbe({required this.onPaint, super.child});

  final VoidCallback onPaint;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      _RenderPaintProbe(onPaint);

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderPaintProbe renderObject,
  ) {
    renderObject.onPaint = onPaint;
  }
}

class _RenderPaintProbe extends RenderProxyBox {
  _RenderPaintProbe(this.onPaint);

  VoidCallback onPaint;

  @override
  void paint(PaintingContext context, Offset offset) {
    onPaint();
    super.paint(context, offset);
  }
}

class _MutablePaintBox extends LeafRenderObjectWidget {
  const _MutablePaintBox({required this.color});

  final ValueNotifier<Color> color;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      _RenderMutablePaintBox(color);

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderMutablePaintBox renderObject,
  ) {
    renderObject.color = color;
  }
}

class _RenderMutablePaintBox extends RenderBox {
  _RenderMutablePaintBox(this._color) {
    _color.addListener(markNeedsPaint);
  }

  ValueNotifier<Color> _color;

  set color(ValueNotifier<Color> value) {
    if (identical(_color, value)) {
      return;
    }
    _color.removeListener(markNeedsPaint);
    _color = value;
    _color.addListener(markNeedsPaint);
    markNeedsPaint();
  }

  @override
  void dispose() {
    _color.removeListener(markNeedsPaint);
    super.dispose();
  }

  @override
  bool get sizedByParent => true;

  @override
  Size computeDryLayout(BoxConstraints constraints) => constraints.biggest;

  @override
  void paint(PaintingContext context, Offset offset) {
    context.canvas.drawRect(offset & size, Paint()..color = _color.value);
  }
}

Future<Color> _behind(
  WidgetTester tester,
  ({Rect pane, Rect slot, Rect place, double scale, int level, ui.Image atlas})
  pane,
  Offset point,
) async {
  final texel = pane.place.topLeft + (point - pane.slot.topLeft) * pane.scale;
  final bytes = (await tester.runAsync(pane.atlas.toByteData))!;
  final offset = (texel.dy.floor() * pane.atlas.width + texel.dx.floor()) * 4;
  return Color.fromARGB(
    bytes.getUint8(offset + 3),
    bytes.getUint8(offset),
    bytes.getUint8(offset + 1),
    bytes.getUint8(offset + 2),
  );
}

Widget _withViewScope(Widget child) =>
    ViewScope(size: const Size(400, 860), isMobile: true, child: child);

ScaffoldBar _scaffoldBar({VoidCallback? onPaint}) {
  final loading = ValueNotifier(false);
  addTearDown(loading.dispose);
  return ScaffoldBar(
    isCompact: false,
    listenable: Listenable.merge(const []),
    loading: loading,
    builder: (_) {
      const bar = AppBar(title: Text('Page'));
      return onPaint == null ? bar : _PaintProbe(onPaint: onPaint, child: bar);
    },
  );
}

void main() {
  testWidgets(
    'repainting inside PrismScaffold body repaints neither header nor foot',
    (tester) async {
      final bodyColor = ValueNotifier(const Color(0xFFFF0000));
      addTearDown(bodyColor.dispose);
      var headerPaints = 0;
      var footPaints = 0;
      var barPaints = 0;

      await tester.pumpWidget(
        TestApp(
          child: _withViewScope(
            PrismScaffold(
              bar: _scaffoldBar(onPaint: () => barPaints++),
              headerBuilder: (_) => _PaintProbe(
                onPaint: () => headerPaints++,
                child: const SizedBox(height: 40, child: Text('Header')),
              ),
              foot: _PaintProbe(
                onPaint: () => footPaints++,
                child: const SizedBox(
                  height: 48,
                  width: 200,
                  child: Text('Foot'),
                ),
              ),
              body: _MutablePaintBox(color: bodyColor),
            ),
          ),
        ),
      );

      headerPaints = 0;
      footPaints = 0;
      barPaints = 0;

      bodyColor.value = const Color(0xFF00FF00);
      await tester.pump();

      expect(headerPaints, 0);
      expect(footPaints, 0);
      expect(barPaints, 0);
    },
  );

  testWidgets(
    'rebuilding inside PrismScaffold body repaints neither header, foot, nor page',
    (tester) async {
      final count = ValueNotifier(0);
      addTearDown(count.dispose);
      const pageKey = Key('page');
      var headerPaints = 0;
      var footPaints = 0;

      await tester.pumpWidget(
        TestApp(
          child: _withViewScope(
            RepaintBoundary(
              key: pageKey,
              child: PrismScaffold(
                bar: _scaffoldBar(),
                headerBuilder: (_) => _PaintProbe(
                  onPaint: () => headerPaints++,
                  child: const SizedBox(height: 40, child: Text('Header')),
                ),
                foot: _PaintProbe(
                  onPaint: () => footPaints++,
                  child: const SizedBox(
                    height: 48,
                    width: 200,
                    child: Text('Foot'),
                  ),
                ),
                body: ValueListenableBuilder(
                  valueListenable: count,
                  builder: (_, value, _) => Align(
                    alignment: Alignment.topLeft,
                    child: SizedBox(
                      height: 40.0 + value * 10,
                      child: Text('$value'),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      );

      final page = tester.renderObject<RenderRepaintBoundary>(
        find.byKey(pageKey),
      );
      page.debugResetMetrics();
      headerPaints = 0;
      footPaints = 0;

      count.value++;
      await tester.pump();

      expect(find.text('1'), findsOneWidget);
      expect(headerPaints, 0);
      expect(footPaints, 0);
      expect(page.debugSymmetricPaintCount + page.debugAsymmetricPaintCount, 0);
    },
  );

  testWidgets(
    'repainting or rebuilding inside PrismScaffold foot repaints neither body, header, nor page',
    (tester) async {
      final footColor = ValueNotifier(const Color(0xFFFF0000));
      final footCount = ValueNotifier(0);
      addTearDown(footColor.dispose);
      addTearDown(footCount.dispose);
      const pageKey = Key('page');
      var headerPaints = 0;
      var bodyPaints = 0;

      await tester.pumpWidget(
        TestApp(
          child: _withViewScope(
            RepaintBoundary(
              key: pageKey,
              child: PrismScaffold(
                bar: _scaffoldBar(),
                headerBuilder: (_) => _PaintProbe(
                  onPaint: () => headerPaints++,
                  child: const SizedBox(height: 40, child: Text('Header')),
                ),
                foot: ValueListenableBuilder(
                  valueListenable: footCount,
                  builder: (_, value, _) => SizedBox(
                    height: 48.0 + value * 4,
                    width: 200,
                    child: _MutablePaintBox(color: footColor),
                  ),
                ),
                body: _PaintProbe(
                  onPaint: () => bodyPaints++,
                  child: const SizedBox.expand(),
                ),
              ),
            ),
          ),
        ),
      );

      final page = tester.renderObject<RenderRepaintBoundary>(
        find.byKey(pageKey),
      );
      page.debugResetMetrics();
      headerPaints = 0;
      bodyPaints = 0;

      footColor.value = const Color(0xFF00FF00);
      await tester.pump();
      expect(headerPaints, 0);
      expect(bodyPaints, 0);
      expect(page.debugSymmetricPaintCount + page.debugAsymmetricPaintCount, 0);

      footCount.value++;
      await tester.pump();
      expect(headerPaints, 0);
      expect(bodyPaints, 0);
      expect(page.debugSymmetricPaintCount + page.debugAsymmetricPaintCount, 0);
    },
  );

  testWidgets(
    'glass foot updates its backdrop capture when body repaints without repainting foot',
    (tester) async {
      LiquidGlassDebug.lastCapture = null;
      addTearDown(() => LiquidGlassDebug.lastCapture = null);
      const red = Color(0xFFFF0000);
      const green = Color(0xFF00FF00);
      final bodyColor = ValueNotifier(red);
      addTearDown(bodyColor.dispose);
      var footPaints = 0;

      await tester.pumpWidget(
        HostApp(
          home: LiquidGlassScope(
            enabled: true,
            quality: LiquidGlassQuality.ultra,
            child: LiquidGlassHost(
              enabled: true,
              child: _withViewScope(
                PrismScaffold(
                  bar: _scaffoldBar(),
                  foot: _PaintProbe(
                    onPaint: () => footPaints++,
                    child: const SizedBox(
                      height: 56,
                      width: 240,
                      child: LiquidGlass(
                        style: LiquidGlassStyle(
                          tint: Colors.transparent,
                          blur: 0,
                        ),
                      ),
                    ),
                  ),
                  body: _MutablePaintBox(color: bodyColor),
                ),
              ),
            ),
          ),
        ),
      );

      final firstPane = LiquidGlassDebug.lastCapture!.panes.single;
      expect(await _behind(tester, firstPane, firstPane.pane.center), red);

      footPaints = 0;
      bodyColor.value = green;
      await tester.pump();

      expect(footPaints, 0);
      final nextCapture = LiquidGlassDebug.lastCapture!;
      expect(nextCapture.snapshots, 1);
      final nextPane = nextCapture.panes.single;
      expect(await _behind(tester, nextPane, nextPane.pane.center), green);
    },
  );

  testWidgets(
    'FloatingHeaderBody isolates body, header, and footer repaints from each other',
    (tester) async {
      final bodyColor = ValueNotifier(const Color(0xFFFF0000));
      final headerColor = ValueNotifier(const Color(0xFF0000FF));
      final footerColor = ValueNotifier(const Color(0xFF00FFFF));
      addTearDown(bodyColor.dispose);
      addTearDown(headerColor.dispose);
      addTearDown(footerColor.dispose);
      var bodyPaints = 0;
      var headerPaints = 0;
      var footerPaints = 0;

      await tester.pumpWidget(
        TestApp(
          child: FloatingHeaderBody(
            backgroundColor: const Color(0xFFFFFFFF),
            header: _PaintProbe(
              onPaint: () => headerPaints++,
              child: SizedBox(
                height: 56,
                child: _MutablePaintBox(color: headerColor),
              ),
            ),
            footer: _PaintProbe(
              onPaint: () => footerPaints++,
              child: SizedBox(
                height: 48,
                child: _MutablePaintBox(color: footerColor),
              ),
            ),
            body: _PaintProbe(
              onPaint: () => bodyPaints++,
              child: _MutablePaintBox(color: bodyColor),
            ),
          ),
        ),
      );

      bodyPaints = 0;
      headerPaints = 0;
      footerPaints = 0;
      bodyColor.value = const Color(0xFF00FF00);
      await tester.pump();
      expect(headerPaints, 0);
      expect(footerPaints, 0);

      bodyPaints = 0;
      headerPaints = 0;
      footerPaints = 0;
      headerColor.value = const Color(0xFFFFFF00);
      await tester.pump();
      expect(bodyPaints, 0);
      expect(footerPaints, 0);

      bodyPaints = 0;
      headerPaints = 0;
      footerPaints = 0;
      footerColor.value = const Color(0xFFFF00FF);
      await tester.pump();
      expect(bodyPaints, 0);
      expect(headerPaints, 0);
    },
  );

  testWidgets(
    'FloatingFootBar isolates body and bar repaints from each other',
    (tester) async {
      final bodyColor = ValueNotifier(const Color(0xFFFF0000));
      final barColor = ValueNotifier(const Color(0xFF0000FF));
      addTearDown(bodyColor.dispose);
      addTearDown(barColor.dispose);
      var bodyPaints = 0;
      var barPaints = 0;

      await tester.pumpWidget(
        TestApp(
          child: FloatingFootBar(
            bar: _PaintProbe(
              onPaint: () => barPaints++,
              child: SizedBox(
                width: 200,
                height: 48,
                child: _MutablePaintBox(color: barColor),
              ),
            ),
            body: _PaintProbe(
              onPaint: () => bodyPaints++,
              child: _MutablePaintBox(color: bodyColor),
            ),
          ),
        ),
      );

      bodyPaints = 0;
      barPaints = 0;
      bodyColor.value = const Color(0xFF00FF00);
      await tester.pump();
      expect(barPaints, 0);

      bodyPaints = 0;
      barPaints = 0;
      barColor.value = const Color(0xFFFFFF00);
      await tester.pump();
      expect(bodyPaints, 0);
    },
  );
}
