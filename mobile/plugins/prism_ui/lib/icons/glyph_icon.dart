import 'package:flutter/widgets.dart';
import 'package:prism_ui/icons/glyph.dart';
import 'package:prism_ui/icons/glyph_painter.dart';
import 'package:prism_ui/list_leading_space.dart';
import 'package:prism_ui/metrics.dart';

class GlyphIcon extends StatelessWidget implements ListLeadingSpace {
  const GlyphIcon(this.glyph, {super.key, this.fill, this.size, this.color});

  final Glyph glyph;
  final double? fill;
  final double? size;
  final Color? color;

  /// [context] is the row's, not the glyph's own: they agree on the size
  /// because the row's icon theme merge sets a color and leaves the size.
  @override
  ListLeadingFit leadingFitIn(BuildContext context) => ListLeadingFit.ink(
    listLeadingGlyphInkInset *
        (size ?? IconTheme.of(context).size ?? Glyph.size) /
        Glyph.size,
  );

  @override
  Widget build(BuildContext context) {
    final iconTheme = IconTheme.of(context);
    final color = this.color ?? iconTheme.color!;
    final opacity = iconTheme.opacity ?? 1;
    final side = size ?? iconTheme.size ?? Glyph.size;
    final icon = SizedBox.square(
      dimension: side,
      child: Center(
        child: CustomPaint(
          size: Size.square(side),
          painter: GlyphPainter(
            glyph: glyph,
            fill: fill ?? iconTheme.fill ?? 0,
            color: color.withValues(alpha: color.a * opacity),
          ),
        ),
      ),
    );
    if (glyph.matchTextDirection &&
        Directionality.of(context) == TextDirection.rtl) {
      return Transform.flip(flipX: true, child: icon);
    }
    return icon;
  }
}
