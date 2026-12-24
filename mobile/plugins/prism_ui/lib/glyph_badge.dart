import 'package:flutter/widgets.dart';
import 'package:prism_ui/color.dart';
import 'package:prism_ui/context.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/list_leading_space.dart';
import 'package:prism_ui/metrics.dart';
import 'package:prism_ui/shape.dart';

/// A glyph filled on a rounded plate, as iOS sets a settings row's
/// icon. A badge is given only a [tone]: it reads the colors from the theme
/// itself, and which tone a glyph takes is [ListLeadingStyle]'s to pick.
class GlyphBadge extends StatelessWidget implements ListLeadingSpace {
  const GlyphBadge({super.key, required this.glyph, required this.tone});

  final Glyph glyph;
  final GlyphTone tone;

  @override
  ListLeadingFit leadingFitIn(BuildContext context) =>
      const ListLeadingFit.badge();

  @override
  Widget build(BuildContext context) {
    final (plate, color) = context.colorScheme.glyphFills.of(tone);
    return DecoratedBox(
      decoration: ShapeDecoration(color: plate, shape: AppShape.sm),
      child: SizedBox.square(
        dimension: listBadgeSize,
        child: Center(
          child: GlyphIcon(
            glyph,
            size: listBadgeGlyphSize,
            color: color,
            fill: 1,
          ),
        ),
      ),
    );
  }
}
