import 'dart:async';

import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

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

void main() {
  testWidgets('a rebuild in the body repaints neither the bar nor the page', (
    tester,
  ) async {
    final count = ValueNotifier(0);
    addTearDown(count.dispose);
    const pageKey = Key('page');
    await tester.pumpWidget(
      TestApp(
        wrapInProviderScope: true,
        child: RepaintBoundary(
          key: pageKey,
          child: Scaffold(
            title: 'Page',
            body: Column(
              children: [
                ValueListenableBuilder(
                  valueListenable: count,
                  builder: (_, value, _) =>
                      RepaintBoundary(child: Text('$value')),
                ),
              ],
            ),
          ),
        ),
      ),
    );
    final page = tester.renderObject<RenderRepaintBoundary>(
      find.byKey(pageKey),
    );
    page.debugResetMetrics();

    count.value++;
    await tester.pump();

    expect(find.text('1'), findsOneWidget);
    expect(page.debugSymmetricPaintCount + page.debugAsymmetricPaintCount, 0);
  });

  testWidgets(
    'a body repaint or rebuild does not repaint header, docked search, or page',
    (tester) async {
      tester.view.physicalSize = const Size(400, 860);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      final bodyColor = ValueNotifier(const Color(0xFFFF0000));
      final bodyCount = ValueNotifier(0);
      addTearDown(bodyColor.dispose);
      addTearDown(bodyCount.dispose);
      var headerPaints = 0;
      const pageKey = Key('page');

      await tester.pumpWidget(
        TestApp(
          wrapInProviderScope: true,
          overrides: [
            viewSizeProvider.overrideWithBuild((_, _) => const Size(400, 860)),
          ],
          child: const SizedBox.shrink(),
        ),
      );
      unawaited(
        tester
            .state<NavigatorState>(find.byType(Navigator))
            .push(
              HostPageRoute<void>(
                builder: (_) => RepaintBoundary(
                  key: pageKey,
                  child: Scaffold(
                    title: 'Requests',
                    header: _PaintProbe(
                      onPaint: () => headerPaints++,
                      child: const SizedBox(height: 44, child: Text('Filter')),
                    ),
                    searchState: AppBarSearchState(onSearch: (_) {}),
                    body: ValueListenableBuilder(
                      valueListenable: bodyCount,
                      builder: (_, value, _) => Column(
                        children: [
                          SizedBox(
                            height: 40.0 + value * 10,
                            child: Text('$value'),
                          ),
                          Expanded(child: _MutablePaintBox(color: bodyColor)),
                        ],
                      ),
                    ),
                  ),
                ),
              ),
            ),
      );
      await tester.pumpAndSettle();

      final page = tester.renderObject<RenderRepaintBoundary>(
        find.byKey(pageKey),
      );
      final searchField = find.byType(SearchField);
      expect(searchField, findsOneWidget);
      final searchBox = tester.renderObject(searchField);
      final repainted = <RenderObject>{};
      debugOnProfilePaint = repainted.add;
      addTearDown(() => debugOnProfilePaint = null);
      page.debugResetMetrics();
      headerPaints = 0;

      bodyColor.value = const Color(0xFF00FF00);
      await tester.pump();
      expect(headerPaints, 0);
      expect(repainted.contains(searchBox), isFalse);
      expect(page.debugSymmetricPaintCount + page.debugAsymmetricPaintCount, 0);

      repainted.clear();
      bodyCount.value++;
      await tester.pump();
      debugOnProfilePaint = null;

      expect(find.text('1'), findsOneWidget);
      expect(headerPaints, 0);
      expect(repainted.contains(searchBox), isFalse);
      expect(page.debugSymmetricPaintCount + page.debugAsymmetricPaintCount, 0);
    },
  );
}
