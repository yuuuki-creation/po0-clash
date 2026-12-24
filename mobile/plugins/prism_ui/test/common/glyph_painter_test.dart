import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/icons/icons.dart';

bool _paintsIntoLayer(
  Glyph glyph, {
  required double fill,
  required Color color,
}) {
  final canvas = TestRecordingCanvas();
  GlyphPainter(
    glyph: glyph,
    fill: fill,
    color: color,
  ).paint(canvas, const Size.square(Glyph.size));
  return canvas.invocations.any(
    (call) => call.invocation.memberName == #saveLayer,
  );
}

void main() {
  const opaque = Color(0xFF336699);

  test('a filled glyph with nothing to cut out paints without a layer', () {
    expect(_paintsIntoLayer(Glyphs.caretDown, fill: 1, color: opaque), isFalse);
    expect(_paintsIntoLayer(Glyphs.caretDown, fill: 0, color: opaque), isFalse);
  });

  test('a filled glyph cuts its details out of a layer of its own', () {
    expect(_paintsIntoLayer(Glyphs.eye, fill: 1, color: opaque), isTrue);
    expect(_paintsIntoLayer(Glyphs.eye, fill: 0, color: opaque), isFalse);
  });

  test('a translucent glyph paints into a layer whatever its fill', () {
    final translucent = opaque.withValues(alpha: 0.5);
    expect(
      _paintsIntoLayer(Glyphs.caretDown, fill: 1, color: translucent),
      isTrue,
    );
    expect(
      _paintsIntoLayer(Glyphs.caretDown, fill: 0, color: translucent),
      isTrue,
    );
  });

  test('a glyph shape caches its path across reads', () {
    const shapes = <GlyphShape>[
      GlyphBox(2, 2, 22, 22, 4),
      GlyphCircle(12, 12, 8),
      GlyphOval(3, 5, 21, 19),
      GlyphArc(12, 12, 8, 0, 1.5),
      GlyphLink(Offset(4, 12), Offset(20, 12), 2),
      GlyphPath('M 4 12 L 20 12'),
      GlyphPolyline([GlyphVertex(4, 4), GlyphVertex(20, 20)]),
    ];
    for (final shape in shapes) {
      expect(identical(shape.path, shape.path), isTrue);
    }
  });
}
