import 'dart:math' as math;

import 'package:fl_clash/common/app_update.dart';
import 'package:fl_clash/database/usage.dart';
import 'package:fl_clash/ui/percent_ring.dart';
import 'package:fl_clash/views/dashboard/style.dart';
import 'package:fl_clash/views/dashboard/widgets/live_status_builtin.dart';
import 'package:fl_clash/views/dashboard/widgets/live_status_card.dart';
import 'package:fl_clash/views/usage/usage_summary.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

class _TickCanvas extends Fake implements Canvas {
  final ticks = <(Offset, Offset, double, StrokeCap, Color)>[];

  @override
  void drawLine(Offset p1, Offset p2, Paint paint) {
    ticks.add((p1, p2, paint.strokeWidth, paint.strokeCap, paint.color));
  }
}

void _expectRing(
  WidgetTester tester,
  double diameter,
  int lit, {
  required double width,
  required Color Function(BuildContext) off,
}) {
  final ring = find.byWidgetPredicate(
    (w) => w is CustomPaint && w.painter is PercentRingPainter,
  );
  final size = tester.getSize(ring);
  expect(size, Size.square(diameter));
  final context = tester.element(ring);
  final active = context.colorScheme.primary;
  final track = off(context);
  final canvas = _TickCanvas();
  tester.widget<CustomPaint>(ring).painter!.paint(canvas, size);
  expect(canvas.ticks, hasLength(60));
  final center = size.center(Offset.zero);
  final scale = diameter / 132;
  for (final (i, (outer, inner, stroke, cap, color)) in canvas.ticks.indexed) {
    final angle = i * math.pi / 30;
    final direction = Offset(math.sin(angle), -math.cos(angle));
    expect(outer, offsetMoreOrLessEquals(center + direction * (62 * scale)));
    expect(
      inner,
      offsetMoreOrLessEquals(
        center + direction * ((i % 5 == 0 ? 49 : 54) * scale),
      ),
    );
    expect(stroke, closeTo(width, 0.00001));
    expect(cap, StrokeCap.round);
    expect(color.toARGB32(), (i < lit ? active : track).toARGB32());
  }
}

void main() {
  for (final brightness in Brightness.values) {
    testWidgets(
      'download ticks keep their original geometry in ${brightness.name}',
      (tester) async {
        await tester.pumpWidget(
          TestApp(
            theme: ThemeData(brightness: brightness),
            wrapInProviderScope: true,
            child: Center(
              child: SizedBox(
                width: 320,
                child: LiveStatusDeckCard(
                  status: const UpdateStatus(
                    UpdateDownloading('v0.9.4', received: 25, total: 100),
                  ),
                  asking: kAlwaysDismissedAnimation,
                  confirming: false,
                  onAsk: () {},
                  onUnask: () {},
                  expansion: kAlwaysDismissedAnimation,
                  listOpen: false,
                  onToggleList: () {},
                ),
              ),
            ),
          ),
        );
        expect(find.text('25%'), findsOneWidget);
        _expectRing(
          tester,
          132,
          15,
          width: 2.4,
          off: (context) => context.colorScheme.primary.withValues(alpha: 0.22),
        );
      },
    );
    for (final size in [70.0, 76.0]) {
      testWidgets(
        'usage ticks at $size in ${brightness.name} match the proxy share',
        (tester) async {
          for (final (percent, lit) in [
            (0, 0),
            (1, 1),
            (70, 42),
            (99, 59),
            (100, 60),
          ]) {
            await tester.pumpWidget(
              TestApp(
                theme: ThemeData(brightness: brightness),
                child: Center(
                  child: UsageFigures(
                    sum: UsageSum(proxyDown: percent, directUp: 100 - percent),
                    ringSize: size,
                  ),
                ),
              ),
            );
            await tester.pumpAndSettle();
            expect(find.text('$percent%'), findsOneWidget);
            _expectRing(
              tester,
              size,
              lit,
              width: 2.4 * size / 132 * 1.12,
              off: (context) => DashboardColors.of(context).series2,
            );
          }
        },
      );
    }
  }
}
