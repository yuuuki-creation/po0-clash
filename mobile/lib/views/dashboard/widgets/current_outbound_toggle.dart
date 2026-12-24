import 'dart:math' as math;
import 'dart:ui' show clampDouble, lerpDouble;

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/dashboard/style.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:prism_ui/prism_ui.dart';
import 'package:prism_ui/shapes/shapes.dart' hide Cubic;

import 'card.dart';

const outboundMorphDuration = Duration(milliseconds: 450);
const _stateDuration = Duration(milliseconds: 150);

final _startMorph = Morph(MaterialShapes.circle, MaterialShapes.cookie9Sided);

Path _morphPath(double progress) => _startMorph.toPath(progress: progress);

double _morphTurn(double progress) => progress * 2 * math.pi / 9;

/// What the start buttons share: the tap, the name they announce, and the M3
/// state layer, which each paints inside its shape: the card's decoration
/// covers the button, so ink on the card would never show.
class _StartPress extends ConsumerStatefulWidget {
  const _StartPress({
    required this.running,
    required this.suspended,
    required this.builder,
  });

  final bool running;
  final bool suspended;
  final Widget Function(double overlay, BorderSide? ring) builder;

  @override
  ConsumerState<_StartPress> createState() => _StartPressState();
}

class _StartPressState extends ConsumerState<_StartPress> {
  var _hovered = false;
  var _focused = false;

  double get _overlay => _focused
      ? 0.1
      : _hovered
      ? 0.08
      : 0;

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final colorScheme = context.colorScheme;
    final ring = _focused
        ? focusRingSide(colorScheme, fill: colorScheme.primary, standsOff: true)
        : null;
    final requested =
        ref.watch(androidServiceViewProvider.select((s) => s.last?.wanted)) ??
        widget.running;
    final tooltip = widget.suspended
        ? appLocalizations.suspended
        : requested
        ? appLocalizations.stop
        : appLocalizations.start;
    return Tooltip(
      message: tooltip,
      child: Semantics(
        button: true,
        enabled: true,
        label: tooltip,
        child: PressRegion(
          onTap: () => ref.read(commonActionProvider.notifier).toggleRunning(),
          onHover: (value) => setState(() => _hovered = value),
          onFocusChange: (value) => setState(() => _focused = value),
          child: ElasticPress(
            child: TweenAnimationBuilder<double>(
              tween: Tween(end: _overlay),
              duration: context.motionDuration(_stateDuration),
              builder: (_, overlay, _) => widget.builder(overlay, ring),
            ),
          ),
        ),
      ),
    );
  }
}

/// A circle with a play glyph while stopped that grows the cookie-9 of a
/// running tunnel, the way the M3 Expressive loader morphs between shapes.
class OutboundStartToggle extends StatefulWidget {
  const OutboundStartToggle({
    super.key,
    required this.size,
    required this.running,
    required this.suspended,
  });

  final double size;
  final bool running;
  final bool suspended;

  @override
  State<OutboundStartToggle> createState() => _OutboundStartToggleState();
}

class _OutboundStartToggleState extends State<OutboundStartToggle>
    with SingleTickerProviderStateMixin {
  late final AnimationController _controller = AnimationController(
    vsync: this,
    duration: outboundMorphDuration,
    value: widget.running ? 1 : 0,
  );
  late final CurvedAnimation _progress = CurvedAnimation(
    parent: _controller,
    curve: Curves.easeOutBack,
    reverseCurve: Curves.easeInCubic,
  );

  @override
  void didUpdateWidget(OutboundStartToggle oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.running != widget.running) {
      widget.running ? _controller.forward() : _controller.reverse();
    }
  }

  @override
  void dispose() {
    _progress.dispose();
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    final size = widget.size;
    final fill = colorScheme.primary;
    final ink = colorScheme.onPrimary;
    final glyph = SizedBox.square(
      dimension: size,
      child: Center(
        child: widget.suspended
            ? GlyphIcon(
                AppGlyphs.wifiOff,
                size: size * 0.34,
                color: ink,
                fill: 1,
              )
            : TweenAnimationBuilder<double>(
                tween: Tween(end: widget.running ? 1 : 0),
                duration: outboundMorphDuration,
                curve: Curves.easeOutBack,
                builder: (_, progress, _) => GlyphIcon(
                  AppGlyphs.playPause(progress),
                  size: size * 0.34,
                  color: ink,
                  fill: 1,
                ),
              ),
      ),
    );
    return _StartPress(
      running: widget.running,
      suspended: widget.suspended,
      builder: (overlay, ring) => AnimatedBuilder(
        animation: _progress,
        builder: (_, child) => CustomPaint(
          painter: _MorphPainter(
            progress: _progress.value,
            color: Color.alphaBlend(ink.withValues(alpha: overlay), fill),
            shadow: colorScheme.primary.withValues(alpha: 0.3),
            ring: ring,
          ),
          child: child,
        ),
        child: glyph,
      ),
    );
  }
}

class _MorphPainter extends CustomPainter {
  const _MorphPainter({
    required this.progress,
    required this.color,
    required this.shadow,
    required this.ring,
  });

  static const _shadowOffset = Offset(0, 6);
  static const _shadowBlur = 14.0;

  final double progress;
  final Color color;
  final Color shadow;
  final BorderSide? ring;

  @override
  void paint(Canvas canvas, Size size) {
    final path = _morphPath(progress);
    canvas
      ..save()
      ..translate(size.width / 2, size.height / 2)
      ..rotate(_morphTurn(progress))
      ..scale(size.width, size.height)
      ..translate(-0.5, -0.5);
    if (shadow.a > 0) {
      canvas
        ..save()
        ..translate(
          _shadowOffset.dx / size.width,
          _shadowOffset.dy / size.height,
        )
        ..drawPath(
          path,
          Paint()
            ..color = shadow
            ..maskFilter = MaskFilter.blur(
              BlurStyle.normal,
              _shadowBlur / 2 / size.width,
            ),
        )
        ..restore();
    }
    canvas.drawPath(path, Paint()..color = color);
    if (ring case final ring?) {
      strokeUnitShape(canvas, path, size.width, ring);
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_MorphPainter oldDelegate) =>
      oldDelegate.progress != progress ||
      oldDelegate.color != color ||
      oldDelegate.shadow != shadow ||
      oldDelegate.ring != ring;
}

const _bloomSpan = Duration(milliseconds: 500);
const _discDelay = Duration(milliseconds: 40);
const _closeDuration = Duration(milliseconds: 420);
const _bloomCurve = Cubic(0.3, 1.25, 0.5, 1);

final _bloomDuration = _bloomSpan + _discDelay;

// How far through its own opening a layer that waits [delay] is at [time].
double _layerAt(double time, [Duration delay = Duration.zero]) {
  final elapsed = time * _bloomDuration.inMicroseconds - delay.inMicroseconds;
  return _bloomCurve.transform(
    clampDouble(elapsed / _bloomSpan.inMicroseconds, 0, 1),
  );
}

class BloomStartToggle extends StatefulWidget {
  const BloomStartToggle({
    super.key,
    required this.size,
    required this.running,
    required this.suspended,
  });

  static const overhang = (_BloomPainter.cookieSize - 1) / 2;

  static const closedShare = 0.92;

  final double size;
  final bool running;
  final bool suspended;

  @override
  State<BloomStartToggle> createState() => _BloomStartToggleState();
}

class _BloomStartToggleState extends State<BloomStartToggle>
    with SingleTickerProviderStateMixin {
  static const _glyphShare = 0.26;

  // The disc has grown past the glyph by here, so the glyph takes the color
  // that reads on it.
  static const _glyphOnDisc = 0.6;

  late final _controller = AnimationController(
    vsync: this,
    value: widget.running ? 1 : 0,
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _controller
      ..duration = context.motionDuration(_bloomDuration)
      ..reverseDuration = context.motionDuration(_closeDuration);
  }

  @override
  void didUpdateWidget(BloomStartToggle oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.running != widget.running) {
      widget.running ? _controller.forward() : _controller.reverse();
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    final card = DashboardColors.of(context).card;
    final primary = colorScheme.primary;
    final ink = colorScheme.onPrimary;
    final size = widget.size;
    final glyph = widget.suspended ? AppGlyphs.wifiOff : AppGlyphs.power;
    return _StartPress(
      running: widget.running,
      suspended: widget.suspended,
      builder: (overlay, ring) => AnimatedBuilder(
        animation: _controller,
        builder: (_, _) {
          final time = _controller.value;
          final disc = _layerAt(time, _discDelay);
          return CustomPaint(
            painter: _BloomPainter(
              cookie: _layerAt(time),
              disc: disc,
              color: Color.alphaBlend(ink.withValues(alpha: overlay), primary),
              discColor: card,
              ring: ring,
            ),
            child: SizedBox.square(
              dimension: size,
              child: Center(
                child: GlyphIcon(
                  glyph,
                  size: size * _glyphShare,
                  color: Color.lerp(
                    ink,
                    primary,
                    clampDouble(disc / _glyphOnDisc, 0, 1),
                  ),
                  fill: 1,
                ),
              ),
            ),
          );
        },
      ),
    );
  }
}

class _BloomPainter extends CustomPainter {
  const _BloomPainter({
    required this.cookie,
    required this.disc,
    required this.color,
    required this.discColor,
    required this.ring,
  });

  static const cookieSize = 1.1;
  static const _discSize = 0.66;

  static const _discShadow = Color(0x29000000);
  static const _discShadowOffset = Offset(0, 2);
  static const _discShadowSigma = 3.0;

  final double cookie;
  final double disc;
  final Color color;
  final Color discColor;
  final BorderSide? ring;

  @override
  void paint(Canvas canvas, Size size) {
    final center = size.center(Offset.zero);
    final path = _morphPath(cookie);
    final extent =
        size.width *
        lerpDouble(BloomStartToggle.closedShare, cookieSize, cookie)!;
    canvas
      ..save()
      ..translate(center.dx, center.dy)
      ..rotate(_morphTurn(cookie))
      ..scale(extent)
      ..translate(-0.5, -0.5)
      ..drawPath(path, Paint()..color = color);
    if (ring != null) {
      strokeUnitShape(canvas, path, extent, ring!);
    }
    canvas.restore();
    if (disc > 0) {
      final radius = size.width * _discSize / 2 * disc;
      canvas
        ..drawCircle(
          center + _discShadowOffset * disc,
          radius,
          Paint()
            ..color = _discShadow
            ..maskFilter = const MaskFilter.blur(
              BlurStyle.normal,
              _discShadowSigma,
            ),
        )
        ..drawCircle(center, radius, Paint()..color = discColor);
    }
  }

  @override
  bool shouldRepaint(_BloomPainter oldDelegate) =>
      oldDelegate.cookie != cookie ||
      oldDelegate.disc != disc ||
      oldDelegate.color != color ||
      oldDelegate.discColor != discColor ||
      oldDelegate.ring != ring;
}
