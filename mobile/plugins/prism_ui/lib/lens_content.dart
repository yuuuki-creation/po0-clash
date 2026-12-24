import 'dart:math' as math;

import 'package:flutter/widgets.dart';
import 'package:prism_ui/context.dart';
import 'package:prism_ui/liquid_glass.dart';
import 'package:prism_ui/shape.dart';

const _unseenLift = 1 / 255;

/// The clear glass a selection lifts into, [fill] fading out of it.
class LensGlass extends StatelessWidget {
  const LensGlass({
    super.key,
    required this.lift,
    required this.shadow,
    this.fill,
    this.dispersion,
  });

  final double lift;

  /// As at full lift.
  final BoxShadow shadow;
  final Color? fill;
  final double? dispersion;

  static double seen(double lift) => lift > _unseenLift ? math.min(lift, 1) : 0;

  @override
  Widget build(BuildContext context) {
    final amount = seen(lift);
    final fill = this.fill;
    final body = fill == null
        ? null
        : DecoratedBox(
            decoration: ShapeDecoration(
              color: fill.withValues(alpha: fill.a * (1 - amount)),
              shape: AppShape.full,
            ),
          );
    if (amount == 0) {
      return body ?? const SizedBox.shrink();
    }
    return LiquidGlass(
      style: LiquidGlassStyle.lens(
        context.colorScheme,
      ).copyWith(dispersion: dispersion).scale(amount),
      // The pane casts it only outside itself; a decoration's fills the whole
      // shape and shows through the clear lens as a grey smudge.
      shadows: [
        shadow.copyWith(
          color: shadow.color.withValues(alpha: shadow.color.a * amount),
        ),
      ],
      child: body,
    );
  }
}

/// [child] as a lens over it shows it: cut to the lens, and on
/// [LiquidGlassQuality.ultra] bent by a pane of its own, in [style] at full
/// lift. It is drawn offscreen for that pane, which then reads it alone and not
/// what the lens stands on, showing [ground] where it parts colors past it.
class LensContent extends StatelessWidget {
  const LensContent({
    super.key,
    required this.rect,
    required this.textDirection,
    required this.lift,
    required this.style,
    required this.ground,
    required this.child,
  });

  /// The lens in the box this fills, from the start edge of [textDirection].
  final Rect rect;
  final TextDirection textDirection;
  final double lift;
  final LiquidGlassStyle style;
  final Color ground;
  final Widget child;

  static bool bendsIn(BuildContext context) =>
      LiquidGlassScope.qualityOf(context) == LiquidGlassQuality.ultra;

  /// [color] for something drawn in a [LensContent], lit here where there is
  /// no pane to add the light.
  static Color lit(BuildContext context, Color color) {
    final light =
        context.dependOnInheritedWidgetOfExactType<_LensLight>()?.light ?? 1;
    return Color.from(
      alpha: color.a,
      red: math.min(color.r * light, 1),
      green: math.min(color.g * light, 1),
      blue: math.min(color.b * light, 1),
    );
  }

  @override
  Widget build(BuildContext context) {
    final ultra = bendsIn(context);
    final amount = LensGlass.seen(lift);
    final bends = ultra && amount > 0;
    return _LensLight(
      light: ultra ? 1 : style.brightness,
      child: ClipPath(
        clipper: _LensClip(rect, textDirection),
        clipBehavior: bends ? Clip.antiAliasWithSaveLayer : Clip.antiAlias,
        child: Stack(
          clipBehavior: Clip.none,
          children: [
            Positioned.fill(child: child),
            if (bends)
              Positioned.directional(
                textDirection: textDirection,
                start: rect.left,
                top: rect.top,
                width: rect.width,
                height: rect.height,
                child: LiquidGlass(
                  style: style.copyWith(ground: ground).scale(amount),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

class _LensLight extends InheritedWidget {
  const _LensLight({required this.light, required super.child});

  final double light;

  @override
  bool updateShouldNotify(_LensLight oldWidget) => light != oldWidget.light;
}

class _LensClip extends CustomClipper<Path> {
  const _LensClip(this.rect, this.textDirection);

  final Rect rect;
  final TextDirection textDirection;

  @override
  Path getClip(Size size) => AppShape.full.getOuterPath(
    textDirection == TextDirection.ltr
        ? rect
        : Rect.fromLTRB(
            size.width - rect.right,
            rect.top,
            size.width - rect.left,
            rect.bottom,
          ),
  );

  @override
  bool shouldReclip(_LensClip oldClipper) =>
      rect != oldClipper.rect || textDirection != oldClipper.textDirection;
}
