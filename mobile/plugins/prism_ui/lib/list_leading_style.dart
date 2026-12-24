import 'package:flutter/widgets.dart';
import 'package:prism_ui/color.dart';
import 'package:prism_ui/glyph_badge.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/list_leading_space.dart';

/// A glyph's own color, fill or size takes precedence over [toneOf].
class ListLeadingStyle extends InheritedWidget {
  const ListLeadingStyle({super.key, this.toneOf, required super.child});

  final GlyphTone Function(Glyph glyph)? toneOf;

  static ListLeadingStyle? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<ListLeadingStyle>();

  Widget? apply(Widget? leading, {BuildContext? itemContext}) {
    if (leading case GlyphIcon(
      :final glyph,
      color: null,
      fill: null,
      size: null,
    )) {
      final toneOf = this.toneOf;
      if (toneOf != null) return GlyphBadge(glyph: glyph, tone: toneOf(glyph));
      if (itemContext != null &&
          leading.runtimeType == GlyphIcon &&
          IconTheme.of(itemContext).fill == 0) {
        return _ItemLineIcon(glyph, key: leading.key);
      }
    }
    return leading;
  }

  @override
  bool updateShouldNotify(ListLeadingStyle oldWidget) =>
      toneOf != oldWidget.toneOf;
}

class _ItemLineIcon extends GlyphIcon {
  const _ItemLineIcon(super.glyph, {super.key}) : super(size: 22, fill: 0);

  @override
  ListLeadingFit leadingFitIn(BuildContext context) =>
      ListLeadingFit.lineIcon(super.leadingFitIn(context).ink);
}
