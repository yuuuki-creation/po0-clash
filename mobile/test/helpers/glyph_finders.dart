import 'package:fl_clash/ui/icons/icons.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

extension GlyphFinders on CommonFinders {
  Finder byGlyph(Glyph glyph) => byWidgetPredicate(
    (widget) => widget is GlyphIcon && widget.glyph == glyph,
    description: 'GlyphIcon($glyph)',
  );

  Finder widgetWithGlyph(Type widgetType, Glyph glyph) =>
      ancestor(of: byGlyph(glyph), matching: byType(widgetType));
}

void expectVariedGlyphSections(
  List<int> lengths, {
  Set<Glyph> hidden = const {},
}) {
  const style = ListLeadingStyle(toneOf: glyphToneOf, child: SizedBox.shrink());
  final sections = <List<GlyphTone>>[];
  for (final element in find.byType(ListRow).evaluate()) {
    final row = element.widget as ListRow;
    final position = element
        .getInheritedWidgetOfExactType<ItemPositionProvider>()
        ?.position;
    if (position == ItemPosition.start ||
        position == ItemPosition.startAndEnd) {
      sections.add([]);
    }
    if (style.apply(row.leading) case GlyphBadge(
      :final glyph,
      :final tone,
    ) when position != null && !hidden.contains(glyph)) {
      sections.last.add(tone);
    }
  }
  final long = sections.where((rows) => rows.length >= 3);
  expect(long.map((rows) => rows.length), lengths);
  final variants = <GlyphTone>[];
  for (final rows in long) {
    final tones = rows.toSet();
    expect(tones.length, greaterThanOrEqualTo(2), reason: rows.toString());
    if (tones.length == 2) {
      variants.addAll(
        tones.where((tone) => rows.indexOf(tone) == rows.lastIndexOf(tone)),
      );
    }
  }
  if (variants.length > 1) {
    expect(
      variants.toSet().length,
      greaterThanOrEqualTo(2),
      reason: 'Vary the accent between sections',
    );
  }
}
