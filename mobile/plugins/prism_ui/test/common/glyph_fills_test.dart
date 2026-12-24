import 'dart:math';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/hct/hct.dart';
import 'package:prism_ui/prism_ui.dart';

void main() {
  const seeds = [
    0xfff04d13,
    0xff007aff,
    0xff34c759,
    0xffcb30e0,
    0xff808080,
    0xff000000,
    0xffffffff,
    0xffffcc00,
  ];

  for (final brightness in Brightness.values) {
    for (final style in ColorStyle.values) {
      test('$style $brightness keeps four distinct, legible glyph plates', () {
        for (final seed in seeds) {
          final scheme = seededColorScheme(
            seedColor: Color(seed),
            brightness: brightness,
            style: style,
          );
          final fills = scheme.glyphFills;
          final pairs = GlyphTone.values.map(fills.of).toList();
          expect(pairs.map((p) => p.$1).toSet(), hasLength(4));
          for (final (plate, ink) in pairs) {
            final a = plate.computeLuminance() + 0.05;
            final b = ink.computeLuminance() + 0.05;
            expect(max(a, b) / min(a, b), greaterThanOrEqualTo(3));
          }
          expect(scheme.elevated.glyphFills, fills);
          expect(scheme.toPureBlack(true).glyphFills, fills);
          if (style == ColorStyle.monochrome) {
            final colors = pairs
                .map((p) => Hct.fromInt(p.$1.toARGB32()))
                .toList();
            for (final color in colors) {
              expect(color.chroma, lessThan(8));
            }
            for (var i = 1; i < colors.length; i++) {
              final step = colors[i].tone - colors[i - 1].tone;
              expect(
                brightness == Brightness.light ? step : -step,
                greaterThan(12),
              );
            }
          } else {
            expect(fills.of(GlyphTone.connection), (
              scheme.primary,
              scheme.onPrimary,
            ));
          }
        }
      });
    }
  }

  test('each rotation keeps its direction when crossing the error hue', () {
    for (final rotation in [108, -60]) {
      for (final target in [355, 5, 25, 50, 130, 260]) {
        final seed = Hct.from((target - rotation) % 360.0, 48, 55);
        final scheme = seededColorScheme(
          seedColor: Color(seed.toInt()),
          brightness: Brightness.light,
        );
        final fills = scheme.glyphFills;
        final plate = fills.of(
          rotation > 0 ? GlyphTone.data : GlyphTone.settings,
        );
        final hue = Hct.fromInt(plate.$1.toARGB32()).hue;
        final delta = (hue - target + 180) % 360 - 180;
        if (target == 130 || target == 260) {
          expect(delta, closeTo(0, 2));
        } else {
          expect(delta.sign, rotation.sign);
          expect(((hue - 25 + 180) % 360 - 180).abs(), greaterThan(40));
        }
      }
    }
  });

  test('glyph colors participate in scheme equality and interpolation', () {
    final a = ColorScheme.fromSeed(seedColor: const Color(0xff007aff));
    final b = a.copyWith(
      glyphFills: ColorScheme.fromSeed(
        seedColor: const Color(0xff34c759),
      ).glyphFills,
    );
    expect(a, isNot(b));
    expect(ColorScheme.lerp(a, b, 1), b);
    expect(
      ColorScheme.lerp(a, b, 0.5).glyphFills.of(GlyphTone.data).$1,
      Color.lerp(
        a.glyphFills.of(GlyphTone.data).$1,
        b.glyphFills.of(GlyphTone.data).$1,
        0.5,
      ),
    );
  });
}
