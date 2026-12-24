import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:prism_ui/prism_ui.dart';

ButtonStyle statusBadgeStyle(
  BuildContext context, {
  Color? background,
  Color? foreground,
  required double glyphSize,
}) {
  final scheme = context.colorScheme;
  final glass = TonalButtonTheme.glassOf(context);
  return ButtonStyle.from(
    iconSize: glyphSize,
    padding: EdgeInsets.zero,
    pressLook: PressLook.none,
    foregroundColor: background == null ? scheme.onSurface : foreground,
    backgroundColor: glass
        ? Colors.transparent
        : background ?? context.raisedSurfaceLevel.colorOf(scheme),
    backgroundLayer: glass
        ? ButtonBackground(
            _glassBackground(
              background == null
                  ? LiquidGlassStyle.regular(scheme)
                  : LiquidGlassStyle.tinted(scheme, background),
            ),
            fill: WidgetStatePropertyAll(background),
          )
        : null,
  );
}

ButtonLayerBuilder _glassBackground(LiquidGlassStyle style) {
  return (context, states, child) => TweenAnimationBuilder<LiquidGlassStyle>(
    tween: _GlassTween(end: style),
    duration: context.motionDuration(PressSurface.lookMotion.duration),
    curve: PressSurface.lookMotion.curve,
    builder: (context, pane, child) => LiquidGlass(
      style: pane,
      pressed: states.contains(WidgetState.pressed),
      child: child,
    ),
    child: child,
  );
}

class _GlassTween extends Tween<LiquidGlassStyle> {
  _GlassTween({required super.end});

  @override
  LiquidGlassStyle lerp(double t) => LiquidGlassStyle.lerp(begin!, end!, t);
}
