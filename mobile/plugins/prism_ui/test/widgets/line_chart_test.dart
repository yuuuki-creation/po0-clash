import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/line_chart.dart';

const _color = Color(0xFF3366FF);

final _canvas = find.descendant(
  of: find.byType(LineChart),
  matching: find.byType(CustomPaint),
);

Widget _chart(
  List<double> values, {
  required int revision,
  double baselineRatio = 1,
  double minScale = 1,
  int capacity = 30,
  Color color = _color,
}) {
  return Center(
    child: SizedBox(
      width: 290,
      height: 100,
      child: LineChart(
        values: values,
        revision: revision,
        capacity: capacity,
        minScale: minScale,
        color: color,
        baselineRatio: baselineRatio,
      ),
    ),
  );
}

Rect _lineBounds(WidgetTester tester) => _line(tester).getBounds();

Path _line(WidgetTester tester) {
  late Path line;
  expect(
    tester.renderObject(_canvas),
    paints..something((method, arguments) {
      if (method != #drawPath ||
          (arguments[1] as Paint).style != PaintingStyle.stroke) {
        return false;
      }
      line = arguments[0] as Path;
      return true;
    }),
  );
  return line;
}

void main() {
  testWidgets('a new sample redraws the chart and leaves nothing animating', (
    tester,
  ) async {
    await tester.pumpWidget(_chart(const [1, 2, 3], revision: 3));
    await tester.pumpWidget(_chart(const [1, 2, 3, 40], revision: 4));

    expect(
      tester.hasRunningAnimations,
      isFalse,
      reason: 'an animation here repaints the whole window on every vsync',
    );
    expect(
      tester.renderObject(_canvas),
      paints
        ..path(style: PaintingStyle.fill)
        ..path(color: _color, style: PaintingStyle.stroke),
    );
  });

  testWidgets('a spike stays below the top', (tester) async {
    final idle = List.filled(20, 0.0);
    await tester.pumpWidget(_chart([...idle, 10], revision: 21));
    expect(_lineBounds(tester).top, greaterThan(0));

    await tester.pumpWidget(_chart([...idle, 10, 0], revision: 22));
    expect(_lineBounds(tester).top, greaterThan(0));
  });

  testWidgets('an idle chart lies on its baseline', (tester) async {
    await tester.pumpWidget(
      _chart(List.filled(10, 0.0), revision: 10, baselineRatio: 0.9),
    );

    expect(_lineBounds(tester).top, closeTo(90, 0.01));
  });

  testWidgets('a clear starts the chart over', (tester) async {
    await tester.pumpWidget(_chart(const [1, 2, 3], revision: 3));
    expect(_lineBounds(tester).height, greaterThan(0));

    await tester.pumpWidget(_chart(const [], revision: 0));
    expect(_lineBounds(tester).height, 0);
  });

  testWidgets(
    'a zero delta reuses samples but applies scale, baseline and color',
    (tester) async {
      await tester.pumpWidget(_chart(const [1], revision: 1));
      final height = _lineBounds(tester).height;
      expect(height, closeTo(98 * 0.420919625, 0.01));
      const tint = Color(0x802288AA);
      await tester.pumpWidget(
        _chart(
          const [0],
          revision: 1,
          baselineRatio: 0.8,
          minScale: 2,
          color: tint,
        ),
      );
      final line = _lineBounds(tester);
      expect(line.bottom, closeTo(80, 0.01));
      expect(line.height, closeTo(height * 78 / 98 / 2, 0.01));
      expect(
        tester.renderObject(_canvas),
        paints
          ..save()
          ..clipRect(rect: const Rect.fromLTWH(0, 0, 290, 100))
          ..path(
            style: PaintingStyle.fill,
            color: tint.withValues(alpha: tint.a * 0.14),
          )
          ..path(style: PaintingStyle.stroke, color: tint, strokeWidth: 2)
          ..restore(),
      );
      expect(tester.binding.hasScheduledFrame, isFalse);
    },
  );

  testWidgets(
    'a capacity change, rollback or missing tail replaces the window',
    (tester) async {
      await tester.pumpWidget(_chart(const [100], revision: 8));
      await tester.pumpWidget(_chart(const [0], revision: 8, capacity: 6));
      expect(_lineBounds(tester), const Rect.fromLTRB(-290, 100, 290, 100));
      await tester.pumpWidget(_chart(const [100], revision: 9, capacity: 6));
      expect(_lineBounds(tester).height, greaterThan(0));
      await tester.pumpWidget(_chart(const [0], revision: 2, capacity: 6));
      expect(_lineBounds(tester).height, 0);
      await tester.pumpWidget(_chart(const [100], revision: 3, capacity: 6));
      await tester.pumpWidget(_chart(const [0], revision: 5, capacity: 6));
      expect(_lineBounds(tester).height, 0);
      expect(tester.binding.hasScheduledFrame, isFalse);
    },
  );

  testWidgets(
    'batched tail keeps its order and replaces only expired samples',
    (tester) async {
      await tester.pumpWidget(_chart(const [1], revision: 1));
      await tester.pumpWidget(_chart(const [0, 0, 0, 0, 0, 0, 2], revision: 7));
      final batched = _line(tester).computeMetrics().single;
      await tester.pumpWidget(_chart(const [1, 0, 0, 0, 0, 0, 2], revision: 0));
      final fresh = _line(tester).computeMetrics().single;
      expect(batched.length, fresh.length);
      for (var i = 0; i <= 128; i++) {
        final d = fresh.length * i / 128;
        expect(
          batched.getTangentForOffset(d)!.position,
          fresh.getTangentForOffset(d)!.position,
        );
      }
      expect(
        fresh.getTangentForOffset(fresh.length)!.position.dy,
        closeTo(100 - 196 * 0.420919625, 0.01),
      );
    },
  );

  testWidgets('the static scale includes the Catmull-Rom control points', (
    tester,
  ) async {
    await tester.pumpWidget(_chart(const [1, 0, 0], revision: 3));
    const left = 0.2150822685;
    const peak = 0.2787378616;
    const right = 0.2520826249;
    const control = peak + (right - left) / 6;
    expect(_lineBounds(tester).top, closeTo(100 - 98 * control, 0.001));
    await tester.pumpWidget(_chart(const [10, 0, 0], revision: 0));
    final metric = _line(tester).computeMetrics().single;
    expect(
      metric.getTangentForOffset(metric.length)!.position.dy,
      closeTo(100 - 98 * 0.1730452311 / control, 0.001),
    );
  });

  test('a shrinking first segment approaches the new endpoint tangent', () {
    const tail = [Offset(0, 15), Offset(100, 65), Offset(180, 10)];
    double height(List<Offset> points) {
      final metric = monotonePath(points).computeMetrics().single;
      for (var d = 0.0; d <= metric.length; d += 0.05) {
        final point = metric.getTangentForOffset(d)!.position;
        if (point.dx >= 25) return point.dy;
      }
      fail('curve ended before x = 25');
    }

    expect(
      height(const [Offset(-0.01, 14.99), ...tail]),
      closeTo(height(tail), 0.25),
    );
  });

  test('uneven and collapsed monotone segments stay inside local extrema', () {
    const points = [
      Offset(0, 60),
      Offset(2, 10),
      Offset(2, 40),
      Offset(20, 42),
      Offset(21, 80),
      Offset(60, 5),
    ];
    final metric = monotonePath(points).computeMetrics().single;
    expect(metric.getTangentForOffset(0)!.position, points.first);
    expect(metric.getTangentForOffset(metric.length)!.position, points.last);
    var sawVertical = false;
    for (var d = 0.0; d < metric.length; d += 0.1) {
      final p = metric.getTangentForOffset(d)!.position;
      if ((p.dx - 2).abs() < 1e-5) {
        if (p.dy > 20 && p.dy < 30) sawVertical = true;
      } else if (p.dx < 2) {
        expect(p.dy, inInclusiveRange(10, 60));
      } else if (p.dx < 20) {
        expect(p.dy, inInclusiveRange(40, 42));
      } else if (p.dx < 21) {
        expect(p.dy, inInclusiveRange(42, 80));
      } else {
        expect(p.dy, inInclusiveRange(5, 80));
      }
    }
    expect(sawVertical, isTrue);
  });

  testWidgets('monotone samples use the smoothed peak without a transition', (
    tester,
  ) async {
    Widget plot(List<double> values, int revision) => Center(
      child: SizedBox(
        width: 290,
        height: 100,
        child: LineChart.monotone(
          values: values,
          revision: revision,
          capacity: 30,
          minScale: 1,
          color: _color,
        ),
      ),
    );

    await tester.pumpWidget(plot(const [], 0));
    final idle = tester.widget<CustomPaint>(_canvas).painter!;
    await tester.pumpWidget(plot(const [0], 1));
    expect(
      tester.widget<CustomPaint>(_canvas).painter!.shouldRepaint(idle),
      isFalse,
    );
    await tester.pumpWidget(plot(const [1, 0, 0], 4));
    final peak = _lineBounds(tester);
    expect(peak.top, closeTo(100 - 98 * 0.2787378616, 0.001));
    expect(tester.hasRunningAnimations, isFalse);
    expect(tester.binding.hasScheduledFrame, isFalse);
    await tester.pump(const Duration(milliseconds: 100));
    await tester.pumpWidget(plot([1, 0, 0], 4));
    expect(_lineBounds(tester), peak);
    expect(tester.binding.hasScheduledFrame, isFalse);
    await tester.pumpWidget(plot(const [0, 0, 0], 4));
    expect(_lineBounds(tester), peak);
    await tester.pumpWidget(plot(const [10, 0, 0], 7));
    expect(_lineBounds(tester).top, closeTo(2, 0.001));
    await tester.pumpWidget(plot(const [], 0));
    expect(_lineBounds(tester).height, 0);
    expect(tester.binding.hasScheduledFrame, isFalse);
  });
}
