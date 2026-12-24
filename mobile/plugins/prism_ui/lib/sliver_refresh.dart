import 'dart:math' as math;
import 'dart:ui' show PathMetric;

import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:prism_ui/context.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/inherited.dart';
import 'package:prism_ui/loading.dart';
import 'package:prism_ui/theme_data.dart';

class RefreshScrollView extends StatefulWidget {
  const RefreshScrollView({
    super.key,
    required this.controller,
    required this.padding,
    required this.semanticChildCount,
    this.scrollCacheExtent,
    this.bounces = false,
    this.onRefresh,
    this.onArmed,
    this.refreshing = false,
    this.label,
    this.refreshingLabel,
    this.glyph,
    required this.sliver,
  });

  final ScrollController controller;
  final EdgeInsets padding;
  final int semanticChildCount;
  final ScrollCacheExtent? scrollCacheExtent;
  final bool bounces;
  final Future<void> Function()? onRefresh;
  final VoidCallback? onArmed;
  final bool refreshing;
  final String? label;
  final String? refreshingLabel;
  final Glyph? glyph;
  final Widget sliver;

  @override
  State<RefreshScrollView> createState() => _RefreshScrollViewState();
}

enum _Pull { dragging, armed, withdrawn }

class _RefreshScrollViewState extends State<RefreshScrollView> {
  static const _threshold = 88.0;
  _Pull? _pull;
  bool _holding = false;
  bool _active = true;

  void _settle(bool active) {
    if (_active == active) return;
    _active = active;
    _pull = null;
    if (!widget.controller.hasClients) return;
    final position = widget.controller.position;
    if (position.hasContentDimensions &&
        (position.outOfRange || position.isScrollingNotifier.value)) {
      position.jumpTo(
        position.pixels.clamp(
          position.minScrollExtent,
          position.maxScrollExtent,
        ),
      );
    }
  }

  bool get _busy => widget.refreshing || _holding;

  bool _onScroll(ScrollNotification event) {
    if (event.depth != 0) return false;
    final metrics = event.metrics;
    final pastThreshold =
        metrics.minScrollExtent - metrics.pixels >= _threshold;
    if (event is ScrollStartNotification) {
      _pull = event.dragDetails != null && !pastThreshold && !_busy && _active
          ? _Pull.dragging
          : null;
    } else if (_pull != null) {
      if (event is ScrollUpdateNotification && event.dragDetails != null) {
        if (pastThreshold) {
          if (_pull == _Pull.dragging) widget.onArmed?.call();
          _pull = _Pull.armed;
        } else if (_pull == _Pull.armed) {
          _pull = _Pull.withdrawn;
        }
      } else if (event is ScrollEndNotification ||
          event is ScrollUpdateNotification) {
        final submit = _pull == _Pull.armed;
        _pull = null;
        if (submit) _refresh();
      }
    }
    return false;
  }

  Future<void> _refresh({bool fromSemantics = false}) async {
    final refresh = widget.onRefresh;
    if (refresh == null || _busy) return;
    if (fromSemantics) widget.onArmed?.call();
    setState(() => _holding = true);
    try {
      await refresh();
    } finally {
      if (mounted) setState(() => _holding = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final enabled = widget.onRefresh != null;
    if (!enabled) _pull = null;
    final label = widget.label;
    final padding = widget.padding;
    final view = Semantics(
      customSemanticsActions: !enabled || label == null
          ? null
          : {
              CustomSemanticsAction(label: label): () =>
                  _refresh(fromSemantics: true),
            },
      child: Listener(
        // An accepted drag rebounds identically on release and cancellation.
        onPointerCancel: (_) => _pull = null,
        child: CustomScrollView(
          controller: widget.controller,
          physics: enabled || widget.bounces
              ? const AlwaysScrollableScrollPhysics(
                  parent: BouncingScrollPhysics(),
                )
              : null,
          scrollCacheExtent: widget.scrollCacheExtent,
          semanticChildCount: widget.semanticChildCount,
          slivers: [
            if (enabled)
              SliverPadding(
                padding: EdgeInsets.only(top: padding.top),
                sliver: Builder(
                  builder: (context) {
                    _settle(PageActivityScope.isActiveOf(context));
                    return SliverRefresh(
                      active: _active,
                      held: _holding,
                      visible: _holding || !widget.refreshing,
                      label: _holding ? widget.refreshingLabel ?? label : label,
                      glyph: widget.glyph,
                    );
                  },
                ),
              ),
            SliverPadding(
              key: const ValueKey('content'),
              padding: enabled ? padding.copyWith(top: 0) : padding,
              sliver: widget.sliver,
            ),
          ],
        ),
      ),
    );
    return NotificationListener<ScrollNotification>(
      onNotification: enabled ? _onScroll : null,
      child: view,
    );
  }
}

class SliverRefresh extends SingleChildRenderObjectWidget {
  SliverRefresh({
    super.key,
    required this.active,
    required this.held,
    required bool visible,
    String? label,
    Glyph? glyph,
  }) : super(
         child: LayoutBuilder(
           builder: (context, constraints) {
             if (!visible || constraints.maxHeight == 0) {
               return const SizedBox.shrink();
             }
             final progress =
                 (constraints.maxHeight / _RefreshScrollViewState._threshold)
                     .clamp(0.0, 1.0);
             return Center(
               child: Semantics(
                 label: label,
                 liveRegion: held,
                 child: _RefreshIndicator(glyph, progress, held),
               ),
             );
           },
         ),
       );

  final bool active;
  final bool held;

  @override
  RenderSliver createRenderObject(BuildContext context) =>
      RenderSliverRefresh(held);

  @override
  void updateRenderObject(
    BuildContext context,
    covariant RenderSliverRefresh renderObject,
  ) {
    renderObject.setHolding(held, active: active);
  }
}

class RenderSliverRefresh extends RenderSliverSingleBoxAdapter {
  RenderSliverRefresh(this._held);

  bool _held;
  double _extent = 0;

  bool _activeAtChange = true;

  void setHolding(bool value, {required bool active}) {
    if (_held == value) return;
    _held = value;
    _activeAtChange = active;
    markNeedsLayout();
  }

  @override
  void performLayout() {
    final extent = _held ? 72.0 : 0.0;
    // Keep the following grid anchored when the refresh row enters or leaves.
    if (_extent != extent) {
      final delta = extent - _extent;
      _extent = extent;
      // A kept page can lay out this change only when its tickers resume.
      final correction = _activeAtChange
          ? delta
          : delta.clamp(-constraints.scrollOffset, 0.0);
      if (correction != 0) {
        geometry = SliverGeometry(scrollOffsetCorrection: correction);
        return;
      }
    }
    final pull = math.max(0.0, -constraints.overlap);
    final height = extent + pull;
    final remaining = math.max(0.0, height - constraints.scrollOffset);
    final available = math.min(
      constraints.viewportMainAxisExtent,
      constraints.remainingPaintExtent + pull,
    );
    final paintExtent = math.min(remaining, available);
    child!.layout(
      constraints.asBoxConstraints(maxExtent: remaining == 0 ? 0 : height),
    );
    geometry = SliverGeometry(
      scrollExtent: extent,
      paintOrigin: -pull,
      paintExtent: paintExtent,
      hasVisualOverflow: paintExtent > 0 && paintExtent < height,
      maxPaintExtent: height,
      layoutExtent: calculatePaintOffset(constraints, from: 0, to: extent),
    );
    setChildParentData(child!, constraints, geometry!);
  }
}

class _RefreshIndicator extends StatefulWidget {
  const _RefreshIndicator(this.glyph, this.progress, this.held);

  final Glyph? glyph;
  final double progress;
  final bool held;

  bool get armed => !held && progress == 1;

  @override
  State<_RefreshIndicator> createState() => _RefreshIndicatorState();
}

class _RefreshIndicatorState extends State<_RefreshIndicator>
    with SingleTickerProviderStateMixin {
  late final _motion = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 320),
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _animate();
  }

  @override
  void didUpdateWidget(_RefreshIndicator oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.held != oldWidget.held || widget.armed != oldWidget.armed) {
      _animate();
    }
  }

  void _animate() {
    if (context.disableAnimations) {
      _motion.value = 1;
    } else if (widget.held) {
      _motion
        ..value = 1
        ..repeat(period: ActivityIndicator.pageLoop);
    } else if (widget.armed) {
      _motion.forward(from: widget.glyph == null ? null : 0);
    } else if (_motion.isAnimating) {
      _motion.value = 1;
    }
  }

  @override
  void dispose() {
    _motion.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final colors = context.colorScheme;
    if (widget.glyph == null) {
      return SizedBox.square(
        dimension: 64,
        child: FittedBox(
          child: ActivityIndicator.page(
            color: widget.held || widget.armed
                ? colors.primary
                : colors.onSurfaceVariant,
            refresh: (
              motion: _motion,
              pull: widget.held ? null : widget.progress,
            ),
          ),
        ),
      );
    }
    return RepaintBoundary(
      child: CustomPaint(
        size: const Size.square(40),
        painter: _PullPainter(widget, colors, _motion),
      ),
    );
  }
}

class _PullPainter extends CustomPainter {
  _PullPainter(this.indicator, this.colors, this.motion)
    : super(repaint: motion);

  final _RefreshIndicator indicator;
  final ColorScheme colors;
  final Animation<double> motion;
  static final _metrics = Expando<List<PathMetric>>();

  @override
  void paint(Canvas canvas, Size size) {
    final glyph = indicator.glyph!;
    final hold = indicator.held;
    final pull = !hold && !indicator.armed;
    final t = motion.value;
    final color = pull ? colors.onSurfaceVariant : colors.primary;
    final stroke = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = Glyph.strokeWidth
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    canvas.save();
    canvas.translate(size.width / 2, size.height / 2);
    canvas.scale(math.min(28, size.shortestSide) / Glyph.size);
    if (pull) {
      canvas.translate(-12, -12);
      final metrics = _metrics[glyph] ??= [
        for (final shape in glyph.shapes) ...shape.path.computeMetrics(),
      ];
      for (final shape in glyph.shapes) {
        canvas.drawPath(
          shape.path,
          stroke..color = color.withValues(alpha: 0.11),
        );
      }
      for (final metric in metrics) {
        final end = metric.length * indicator.progress;
        canvas.drawPath(metric.extractPath(0, end), stroke..color = color);
      }
    } else {
      final pulse = hold ? 1.0 : math.sin(math.pi * math.min(1, t * 1.6));
      final angle = hold ? t * 2 * math.pi : 0.0;
      final radius = 13 + pulse;
      final ring = Rect.fromCircle(center: Offset.zero, radius: radius);
      stroke
        ..strokeWidth = 1.15
        ..color = color.withValues(alpha: pulse * 0.55);
      canvas.drawArc(ring, angle - 0.35, 0.7, false, stroke);
      canvas.drawArc(ring, angle + math.pi - 0.35, 0.7, false, stroke);
      canvas.scale(1 + (hold ? 0 : 0.1 * pulse));
      canvas.translate(-12, -12);
      GlyphPainter(
        glyph: glyph,
        color: color,
        fill: hold ? 1 : math.min(1, t * 5),
      ).paint(canvas, const Size.square(Glyph.size));
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_PullPainter oldDelegate) =>
      oldDelegate.colors != colors ||
      oldDelegate.indicator.glyph != indicator.glyph ||
      oldDelegate.indicator.held != indicator.held ||
      oldDelegate.indicator.progress != indicator.progress;
}
