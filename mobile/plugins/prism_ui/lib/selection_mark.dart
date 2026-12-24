import 'package:flutter/widgets.dart';
import 'package:prism_ui/context.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/list_leading_space.dart';
import 'package:prism_ui/metrics.dart';
import 'package:prism_ui/shape.dart';

class SelectionCheck extends StatelessWidget implements ListLeadingSpace {
  const SelectionCheck({super.key, this.visible = true});

  static const size = 24.0;

  /// Off, it stands as an empty box, so rows leading with it line up.
  final bool visible;

  @override
  ListLeadingFit leadingFitIn(BuildContext context) =>
      ListLeadingFit.ink(listLeadingGlyphInkInset * size / Glyph.size);

  @override
  Widget build(BuildContext context) {
    if (!visible) {
      return const SizedBox.square(dimension: size);
    }
    return GlyphIcon(
      Glyphs.check,
      size: size,
      fill: 1,
      color: context.colorScheme.primary,
    );
  }
}

class SelectionBadge extends StatelessWidget {
  const SelectionBadge({
    super.key,
    this.size = 22,
    this.glyph = Glyphs.check,
    this.tonal = false,
  });

  final double size;
  final Glyph glyph;
  final bool tonal;

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    return SizedBox.square(
      dimension: size,
      child: DecoratedBox(
        decoration: ShapeDecoration(
          shape: AppShape.circle,
          color: tonal
              ? colorScheme.primary.withValues(alpha: 0.14)
              : colorScheme.primary,
        ),
        child: Center(
          child: GlyphIcon(
            glyph,
            size: size - 6,
            fill: 1,
            color: tonal ? colorScheme.primary : colorScheme.onPrimary,
          ),
        ),
      ),
    );
  }
}
