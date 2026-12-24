import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:prism_ui/color.dart';
import 'package:prism_ui/common_button.dart';
import 'package:prism_ui/context.dart';
import 'package:prism_ui/shape.dart';
import 'package:prism_ui/theme_data.dart';

part 'liquid_glass_capture.dart';

const _shaderAsset = 'packages/prism_ui/shaders/liquid_glass.frag';
const _glowIn = Duration(milliseconds: 120);
const _glowOut = Duration(milliseconds: 360);
const double _glowSpread = 3;
// kLine in shaders/liquid_glass.frag.
const double _hairlineWidth = 0.67;
// kPartReach, past kLine + kRimTail, and kCornerGap in liquid_glass.frag.
const double _rimReach = 10;
const double _cornerGap = 0.03;
// In corner radii from the corner of the bounds.
const _shineAround = [
  (along: 1.53, down: 0.0, lit: 0.68),
  (along: 1.0, down: 0.0, lit: 0.48),
  (along: 0.3, down: 0.3, lit: 0.38),
  (along: 0.0, down: 1.0, lit: 0.17),
  (along: 0.0, down: 1.5, lit: 0.07),
  (along: 0.0, down: 2.0, lit: 0.03),
];
const _shineBands = [
  (depth: 0.0, width: 1 / 3, lit: 1.0),
  (depth: 1 / 3, width: 1 / 3, lit: 0.7),
  (depth: 2 / 3, width: 1 / 3, lit: 0.47),
  (depth: 1.0, width: 2 / 3, lit: 0.18),
  (depth: 5 / 3, width: 2 / 3, lit: 0.12),
  (depth: 7 / 3, width: 2 / 3, lit: 0.085),
  (depth: 3.0, width: 2 / 3, lit: 0.065),
  (depth: 11 / 3, width: 2 / 3, lit: 0.045),
  (depth: 13 / 3, width: 2 / 3, lit: 0.035),
];
// The size of uShineEnds in shaders/liquid_glass.frag.
const _shineSlots = 12;
final _noShine = List<double>.unmodifiable(
  List<double>.filled(2 * (_shineAround.length + 2) + 2 * _shineSlots, 0),
);
// The size of uPills in shaders/liquid_glass.frag.
const _gooPills = 6;
final _noGoo = List<double>.unmodifiable(
  List<double>.filled(10 * _gooPills + 8, 0),
);

/// How much of iOS's glass the panes draw (.agents/architecture.md).
enum LiquidGlassQuality { standard, ultra }

/// Whether the navigation dock and the buttons of a page's bar are glass.
class LiquidGlassScope extends InheritedWidget {
  const LiquidGlassScope({
    super.key,
    required this.enabled,
    this.quality = LiquidGlassQuality.ultra,
    required super.child,
  });

  final bool enabled;
  final LiquidGlassQuality quality;

  static bool of(BuildContext context) => _of(context)?.enabled ?? false;

  static LiquidGlassQuality qualityOf(BuildContext context) =>
      _of(context)?.quality ?? LiquidGlassQuality.ultra;

  static LiquidGlassScope? _of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<LiquidGlassScope>();

  @override
  bool updateShouldNotify(LiquidGlassScope oldWidget) =>
      enabled != oldWidget.enabled || quality != oldWidget.quality;
}

/// Keeps the panes below on one level, as iOS's GlassEffectContainer does.
/// Groups given the same [shared] object are one, wherever they lie.
class LiquidGlassGroup extends InheritedWidget {
  const LiquidGlassGroup({super.key, this.shared, required super.child});

  final Object? shared;

  static Object? _of(BuildContext context) {
    final element = context
        .getElementForInheritedWidgetOfExactType<LiquidGlassGroup>();
    return (element?.widget as LiquidGlassGroup?)?.shared ?? element;
  }

  @override
  bool updateShouldNotify(LiquidGlassGroup oldWidget) => false;
}

/// Lengths are dp. The shader shrinks [bevel] and [refraction] to fit a pane
/// too small for them, so that a button bends in proportion to the dock.
@immutable
class LiquidGlassStyle {
  const LiquidGlassStyle({
    required this.tint,
    this.contrast = 0,
    this.blur = 2.5,
    this.haze = 0,
    this.hazeBlur = 0,
    this.refraction = 60,
    this.bevel = 20,
    this.saturation = 1.5,
    this.brightness = 1,
    this.rim = 0.6,
    this.rimWidth = 1.3,
    this.rimTail = 0,
    this.rimFocus = 0,
    this.rimAdded = 0,
    this.endShade = 0,
    this.dispersion = 0,
    this.ground = const Color(0xFF000000),
    this.rimBlur = 0,
    this.hairline = 0,
    this.hairlineSide,
  });

  factory LiquidGlassStyle.regular(ColorScheme colorScheme) {
    final dark = colorScheme.brightness == Brightness.dark;
    return dark
        ? LiquidGlassStyle(
            tint: _darkGlassTint(colorScheme).withValues(alpha: 0.62),
            contrast: -0.4,
            saturation: 2.84,
            rim: 0.28,
            rimWidth: 1.2,
            rimTail: 0.17,
            rimFocus: 1,
            rimAdded: 0.38,
            hairlineSide: 0.75,
          )
        : const LiquidGlassStyle(
            tint: Color(0x8AFDFDFD),
            contrast: 0.4,
            saturation: 2.08,
            rim: 0.28,
            rimWidth: 1.2,
            rimTail: 0.17,
            rimFocus: 1,
            rimAdded: 0.38,
            hairline: 0.25,
            hairlineSide: 0.75,
          );
  }

  factory LiquidGlassStyle.pill(ColorScheme colorScheme) {
    final dark = colorScheme.brightness == Brightness.dark;
    return dark
        ? LiquidGlassStyle(
            tint: _darkGlassTint(colorScheme).withValues(alpha: 0.48),
            contrast: -0.4,
            blur: 0,
            haze: 0.72,
            hazeBlur: 15.6,
            saturation: 1.925,
            rim: 0.35,
          )
        : const LiquidGlassStyle(
            tint: Color(0x93F4F4F4),
            contrast: 0.4,
            blur: 0,
            haze: 0.72,
            hazeBlur: 15.6,
            saturation: 2.1,
            hairline: 0.35,
          );
  }

  /// iOS 27's notification banner (.agents/architecture.md).
  factory LiquidGlassStyle.banner(ColorScheme colorScheme, {Color? fill}) {
    final dark = colorScheme.brightness == Brightness.dark;
    final regular = LiquidGlassStyle.regular(colorScheme);
    return LiquidGlassStyle(
      tint:
          fill?.withValues(alpha: _bannerFillAlpha) ??
          (dark
              ? colorScheme.surfaceContainer
                    .shiftTone(_darkBannerTintOverCard)
                    .withValues(alpha: 0.42)
              : const Color(0x86F9F9F9)),
      blur: 0,
      haze: 0.72,
      hazeBlur: 15.6,
      saturation: dark ? 1.925 : 2.1,
      rim: regular.rim,
      rimWidth: regular.rimWidth,
      rimTail: regular.rimTail,
      rimFocus: regular.rimFocus,
      rimAdded: regular.rimAdded,
      hairline: regular.hairline,
      hairlineSide: regular.hairlineSide,
    );
  }

  /// Thicker than [LiquidGlassStyle.regular], for rows that read over anything.
  /// It takes its rim from a [LiquidGlassRim].
  factory LiquidGlassStyle.menu(ColorScheme colorScheme) {
    final dark = colorScheme.brightness == Brightness.dark;
    return dark
        ? LiquidGlassStyle(
            tint: _darkGlassTint(colorScheme).withValues(alpha: 0.63),
            contrast: -0.53,
            blur: 12,
            saturation: 1.75,
            brightness: 1.8,
            rim: 0,
          )
        : LiquidGlassStyle(
            tint: colorScheme.surfaceBright.withValues(alpha: 0.55),
            blur: 12,
            saturation: 2,
            brightness: 1.1,
            rim: 0,
          );
  }

  /// iOS 27's edit menu, far clearer than a menu card.
  factory LiquidGlassStyle.editMenu(ColorScheme colorScheme) {
    final dark = colorScheme.brightness == Brightness.dark;
    return dark
        ? const LiquidGlassStyle(
            tint: Color(0x85454545),
            contrast: -0.33,
            blur: 0,
            haze: 0.71,
            hazeBlur: 15.6,
            saturation: 1.8,
            brightness: 1.55,
            rim: 0.28,
            rimWidth: 1.2,
            rimTail: 0.17,
            rimFocus: 1,
            rimAdded: 0.38,
            hairlineSide: 0.75,
          )
        : const LiquidGlassStyle(
            tint: Color(0x85FFFFFF),
            blur: 0,
            haze: 0.71,
            hazeBlur: 15.6,
            saturation: 1.97,
            brightness: 0.98,
            rim: 0.28,
            rimWidth: 1.2,
            rimTail: 0.17,
            rimFocus: 1,
            rimAdded: 0.38,
            hairline: 0.25,
            hairlineSide: 0.75,
          );
  }

  factory LiquidGlassStyle.alert(ColorScheme colorScheme) =>
      LiquidGlassStyle.menu(colorScheme).copyWith(blur: 16);

  factory LiquidGlassStyle.tinted(ColorScheme colorScheme, Color color) {
    final dark = colorScheme.brightness == Brightness.dark;
    return LiquidGlassStyle(
      tint: color.withValues(alpha: 0.82),
      saturation: 1.2,
      rim: dark ? 0.14 : 0.2,
      rimWidth: 1.2,
      rimTail: 0.17,
      rimFocus: 1,
      rimAdded: 0.38,
      hairline: dark ? 0 : 0.34,
      hairlineSide: dark ? 0.73 : 0.5,
    );
  }

  factory LiquidGlassStyle.lens(ColorScheme colorScheme) {
    final dark = colorScheme.brightness == Brightness.dark;
    return LiquidGlassStyle(
      tint: Colors.transparent,
      blur: 0,
      refraction: -4.3,
      bevel: 5.5,
      saturation: 1,
      brightness: dark ? 1.33 : 1,
      rim: dark ? 0.3 : 0.6,
      rimWidth: 1.1,
      endShade: 0.045,
      dispersion: 6.5,
      rimBlur: 1.5,
      hairline: 0.42,
    );
  }

  factory LiquidGlassStyle.lensContent(ColorScheme colorScheme) {
    final dark = colorScheme.brightness == Brightness.dark;
    return LiquidGlassStyle(
      tint: Colors.transparent,
      blur: 0,
      refraction: 14,
      bevel: 11.2,
      saturation: 1,
      brightness: dark ? 1.33 : 1,
      rim: 0,
      dispersion: 3.6,
      rimBlur: 2.5,
    );
  }

  final Color tint;

  /// How far the tint thickens toward opaque over content much darker, or if
  /// negative much lighter, than it, so what sits on the glass stays legible.
  final double contrast;
  final double blur;

  /// The share of the backdrop seen through [hazeBlur] rather than [blur].
  final double haze;
  final double hazeBlur;

  /// Negative for a raised lens, which reads outward all around its rim.
  final double refraction;
  final double bevel;
  final double saturation;
  final double brightness;

  final double rim;
  final double rimWidth;

  final double rimTail;

  /// 0 dims [rim] round the ends as on iOS's tab bar, 1 as on its controls.
  final double rimFocus;

  /// The share of [rim] added as light rather than screened toward white.
  final double rimAdded;

  final double endShade;
  final double dispersion;

  /// The opaque color under a pane that reads content drawn alone, as
  /// `LensContent`'s does: where [dispersion] reaches past that content, the
  /// channels it left show this.
  final Color ground;

  final double rimBlur;
  final double hairline;
  final double? hairlineSide;

  /// Eases in from bare air, as glass materializes by bending, not fading.
  LiquidGlassStyle scale(double t) {
    final amount = t.clamp(0.0, 1.0);
    return copyWith(
      tint: tint.withValues(alpha: tint.a * amount),
      contrast: contrast * amount,
      blur: blur * amount,
      haze: haze * amount,
      refraction: refraction * amount,
      saturation: 1 + (saturation - 1) * amount,
      brightness: 1 + (brightness - 1) * amount,
      rim: rim * amount,
      endShade: endShade * amount,
      dispersion: dispersion * amount,
      rimBlur: rimBlur * amount,
      hairline: hairline * amount,
      hairlineSide: hairlineSide == null ? null : hairlineSide! * amount,
    );
  }

  LiquidGlassStyle copyWith({
    Color? tint,
    double? contrast,
    double? blur,
    double? haze,
    double? hazeBlur,
    double? refraction,
    double? bevel,
    double? saturation,
    double? brightness,
    double? rim,
    double? rimWidth,
    double? rimTail,
    double? rimFocus,
    double? rimAdded,
    double? endShade,
    double? dispersion,
    Color? ground,
    double? rimBlur,
    double? hairline,
    double? hairlineSide,
  }) => LiquidGlassStyle(
    tint: tint ?? this.tint,
    contrast: contrast ?? this.contrast,
    blur: blur ?? this.blur,
    haze: haze ?? this.haze,
    hazeBlur: hazeBlur ?? this.hazeBlur,
    refraction: refraction ?? this.refraction,
    bevel: bevel ?? this.bevel,
    saturation: saturation ?? this.saturation,
    brightness: brightness ?? this.brightness,
    rim: rim ?? this.rim,
    rimWidth: rimWidth ?? this.rimWidth,
    rimTail: rimTail ?? this.rimTail,
    rimFocus: rimFocus ?? this.rimFocus,
    rimAdded: rimAdded ?? this.rimAdded,
    endShade: endShade ?? this.endShade,
    dispersion: dispersion ?? this.dispersion,
    ground: ground ?? this.ground,
    rimBlur: rimBlur ?? this.rimBlur,
    hairline: hairline ?? this.hairline,
    hairlineSide: hairlineSide ?? this.hairlineSide,
  );

  static LiquidGlassStyle lerp(
    LiquidGlassStyle a,
    LiquidGlassStyle b,
    double t,
  ) {
    double between(double a, double b) => ui.lerpDouble(a, b, t)!;
    return LiquidGlassStyle(
      tint: Color.lerp(a.tint, b.tint, t)!,
      contrast: between(a.contrast, b.contrast),
      blur: between(a.blur, b.blur),
      haze: between(a.haze, b.haze),
      hazeBlur: between(a.hazeBlur, b.hazeBlur),
      refraction: between(a.refraction, b.refraction),
      bevel: between(a.bevel, b.bevel),
      saturation: between(a.saturation, b.saturation),
      brightness: between(a.brightness, b.brightness),
      rim: between(a.rim, b.rim),
      rimWidth: between(a.rimWidth, b.rimWidth),
      rimTail: between(a.rimTail, b.rimTail),
      rimFocus: between(a.rimFocus, b.rimFocus),
      rimAdded: between(a.rimAdded, b.rimAdded),
      endShade: between(a.endShade, b.endShade),
      dispersion: between(a.dispersion, b.dispersion),
      ground: Color.lerp(a.ground, b.ground, t)!,
      rimBlur: between(a.rimBlur, b.rimBlur),
      hairline: between(a.hairline, b.hairline),
      hairlineSide: between(a._hairlineSide, b._hairlineSide),
    );
  }

  @override
  bool operator ==(Object other) =>
      other is LiquidGlassStyle &&
      other.tint == tint &&
      other.contrast == contrast &&
      other.blur == blur &&
      other.haze == haze &&
      other.hazeBlur == hazeBlur &&
      other.refraction == refraction &&
      other.bevel == bevel &&
      other.saturation == saturation &&
      other.brightness == brightness &&
      other.rim == rim &&
      other.rimWidth == rimWidth &&
      other.rimTail == rimTail &&
      other.rimFocus == rimFocus &&
      other.rimAdded == rimAdded &&
      other.endShade == endShade &&
      other.dispersion == dispersion &&
      other.ground == ground &&
      other.rimBlur == rimBlur &&
      other.hairline == hairline &&
      other.hairlineSide == hairlineSide;

  @override
  int get hashCode => Object.hash(
    tint,
    contrast,
    blur,
    haze,
    hazeBlur,
    refraction,
    bevel,
    saturation,
    brightness,
    rim,
    rimWidth,
    rimTail,
    rimFocus,
    rimAdded,
    endShade,
    dispersion,
    ground,
    rimBlur,
    hairline,
    hairlineSide,
  );

  double get _hairlineSide => hairlineSide ?? hairline;

  /// The standard tier's: no colors parted, and a haze for the whole frost.
  LiquidGlassStyle get _standard {
    if (haze == 0 && dispersion == 0) {
      return this;
    }
    return copyWith(
      blur: haze > 0 ? hazeBlur : blur,
      haze: 0,
      hazeBlur: 0,
      dispersion: 0,
    );
  }
}

const _darkGlassTintOverCard = 7.0;
const _darkBannerTintOverCard = 18.0;
const _bannerFillAlpha = 0.8;

final _darkGlassTints = <Color, Color>{};

Color _darkGlassTint(ColorScheme colorScheme) {
  final card = colorScheme.surfaceContainer;
  if (_darkGlassTints.length > 8) {
    _darkGlassTints.clear();
  }
  return _darkGlassTints.putIfAbsent(
    card,
    () => card.shiftTone(_darkGlassTintOverCard),
  );
}

/// An iOS 27 menu's or alert's, measured over white below, above and beside
/// it: one wide shadow, glass or not.
List<BoxShadow> menuShadows(ColorScheme colorScheme, [double depth = 1]) {
  final strength = colorScheme.brightness == Brightness.dark ? 1.5 : 1.0;
  return [
    BoxShadow(
      color: colorScheme.shadow.withValues(alpha: 0.118 * strength * depth),
      blurRadius: 29,
      offset: const Offset(0, 8),
    ),
  ];
}

Color glassFillOf(ColorScheme colorScheme) =>
    (colorScheme.brightness == Brightness.dark ? Colors.white : Colors.black)
        .withValues(alpha: 0.13);

/// iOS 27's rim around a menu's or an alert's glass (.agents/architecture.md).
@immutable
class LiquidGlassRim {
  const LiquidGlassRim({
    required this.side,
    required this.corner,
    required this.flat,
    required this.shine,
  });

  factory LiquidGlassRim.alert(ColorScheme colorScheme) =>
      colorScheme.brightness == Brightness.dark
      ? const LiquidGlassRim(side: 0.75, corner: 0.1, flat: 0.03, shine: 0.22)
      : const LiquidGlassRim(side: 0.35, corner: 0.22, flat: 0.12, shine: 0.16);

  factory LiquidGlassRim.menu(ColorScheme colorScheme) =>
      colorScheme.brightness == Brightness.dark
      ? const LiquidGlassRim(side: 0.27, corner: 0.1, flat: 0.02, shine: 0.22)
      : const LiquidGlassRim(side: 0.25, corner: 0.15, flat: 0.09, shine: 0.16);

  final double side;
  final double corner;
  final double flat;

  /// Added light, not white laid over: iOS lifts dark and light panes alike.
  final double shine;

  LiquidGlassRim scale(double t) {
    final amount = t.clamp(0.0, 1.0);
    return LiquidGlassRim(
      side: side * amount,
      corner: corner * amount,
      flat: flat * amount,
      shine: shine * amount,
    );
  }

  /// The line, outside the pane; the pane given this rim draws the highlight.
  void paintLine(Canvas canvas, Rect rect, double radius) {
    if (rect.isEmpty) {
      return;
    }
    final round = _roundOf(rect.size, radius);
    final shape = AppRadius.all(round).toRSuperellipse(rect);
    final across = math.min(round / rect.width, 0.4);
    Color dark(double alpha) => Colors.black.withValues(alpha: alpha);
    canvas.drawRSuperellipse(
      shape.inflate(_hairlineWidth / 2),
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = _hairlineWidth
        ..shader = LinearGradient(
          colors: [
            dark(side),
            dark(corner),
            dark(flat),
            dark(flat),
            dark(corner),
            dark(side),
          ],
          stops: [0, across / 4, across, 1 - across, 1 - across / 4, 1],
        ).createShader(rect),
    );
  }

  static double _roundOf(Size size, double radius) =>
      math.min(math.max(0.0, radius), size.shortestSide / 2);

  List<double> _uniforms(Size size, double radius) {
    final turns = _turns(size, _roundOf(size, radius));
    final ends = [for (final band in _shineBands) band.depth + band.width];
    return [
      for (final (turn, _) in turns) turn,
      for (final (_, lit) in turns) shine * lit,
      for (var index = 0; index < _shineSlots; index++)
        ends[math.min(index, ends.length - 1)],
      for (var index = 0; index < _shineSlots; index++)
        index < _shineBands.length ? _shineBands[index].lit : 0.0,
    ];
  }

  void _paintShine(Canvas canvas, Rect rect, double radius) {
    final round = _roundOf(rect.size, radius);
    final shape = AppRadius.all(round).toRSuperellipse(rect);
    final around = _sweepStops(rect.size, round);
    final stops = [for (final (stop, _) in around) stop];
    for (final band in _shineBands) {
      final alpha = shine * band.lit;
      // A ring, not a stroke: Impeller widens a stroke thinner than a pixel.
      canvas.drawPath(
        Path()
          ..fillType = PathFillType.evenOdd
          ..addRSuperellipse(shape.deflate(band.depth))
          ..addRSuperellipse(shape.deflate(band.depth + band.width)),
        Paint()
          ..blendMode = BlendMode.plus
          ..shader = SweepGradient(
            colors: [
              for (final (_, lit) in around)
                Colors.white.withValues(alpha: math.min(alpha * lit, 1)),
            ],
            stops: stops,
          ).createShader(rect),
      );
    }
  }

  static List<(double, double)> _turns(Size size, double round) {
    final halfWidth = size.width / 2;
    final halfHeight = size.height / 2;
    final turns = [(0.0, 1.0)];
    for (final (:along, :down, :lit) in _shineAround) {
      final turn = math.atan2(
        halfWidth - math.min(along * round, halfWidth),
        halfHeight - math.min(down * round, halfHeight),
      );
      turns.add((math.max(turns.last.$1, turn), lit));
    }
    turns.add((math.pi / 2, 0));
    return turns;
  }

  static List<(double, double)> _sweepStops(Size size, double round) {
    final turns = _turns(size, round);
    const full = 2 * math.pi;
    return [
      for (final (turn, lit) in turns.reversed)
        ((math.pi / 2 - turn) / full, lit),
      for (final (turn, lit) in turns.skip(1))
        ((math.pi / 2 + turn) / full, lit),
      for (final (turn, lit) in turns.reversed.skip(1))
        ((math.pi * 1.5 - turn) / full, lit),
      for (final (turn, lit) in turns.skip(1))
        ((math.pi * 1.5 + turn) / full, lit),
    ];
  }

  @override
  bool operator ==(Object other) =>
      other is LiquidGlassRim &&
      other.side == side &&
      other.corner == corner &&
      other.flat == flat &&
      other.shine == shine;

  @override
  int get hashCode => Object.hash(side, corner, flat, shine);
}

/// Light a press casts on a pane, in its coordinates: [strength] at [center],
/// falling off over [reach] to [wash] of it across the rest of the pane.
@immutable
class LiquidGlassGlow {
  const LiquidGlassGlow({
    required this.center,
    required this.reach,
    required this.strength,
    this.wash = 0,
  });

  static const none = LiquidGlassGlow(
    center: Offset.zero,
    reach: 1,
    strength: 0,
  );

  final Offset center;
  final double reach;
  final double strength;
  final double wash;

  @override
  bool operator ==(Object other) =>
      other is LiquidGlassGlow &&
      other.center == center &&
      other.reach == reach &&
      other.strength == strength &&
      other.wash == wash;

  @override
  int get hashCode => Object.hash(center, reach, strength, wash);
}

/// A pane of glass behind [child], after iOS's Liquid Glass, a pill unless
/// [borderRadius] rounds it. It casts [shadows] only outside itself, as one
/// under it would show through. Without Impeller's shader filters it frosts
/// but does not bend.
class LiquidGlass extends StatelessWidget {
  const LiquidGlass({
    super.key,
    required this.style,
    this.borderRadius,
    this.shadows = const [],
    this.pressed = false,
    this.glow,
    this.hold,
    this.steadyFrost = false,
    this.child,
  });

  final LiquidGlassStyle style;

  /// As [LiquidGlassPane.paint] takes it, but from the pane's top left.
  final Rect? hold;
  final bool steadyFrost;

  /// Rounds each corner on its own in place of the pill.
  final BorderRadius? borderRadius;

  /// Cast over the pane's layer, so that the pane does not read them.
  final List<BoxShadow> shadows;

  final bool pressed;

  /// Lights the pane in place of the glow [pressed] lights at its center.
  final LiquidGlassGlow? glow;

  final Widget? child;

  /// Builds the scenes of [capture] without panes, for a snapshot: offscreen
  /// a pane has no backdrop to bend and comes out a flat tint.
  static T withoutPanes<T>(T Function() capture) {
    _LiquidGlassLayer._skipped++;
    try {
      return capture();
    } finally {
      _LiquidGlassLayer._skipped--;
    }
  }

  /// Stands a button's content on glass, for a button with no fill.
  /// A pane tinted with what [fillOf] resolves, clear where that is null.
  static ButtonBackground buttonBackground(
    ColorScheme colorScheme,
    Color? Function(Set<WidgetState> states) fillOf,
  ) {
    return ButtonBackground((context, states, child) {
      final fill = fillOf(states);
      return LiquidGlass(
        style: fill == null
            ? LiquidGlassStyle.regular(colorScheme)
            : LiquidGlassStyle.tinted(colorScheme, fill),
        pressed: states.contains(WidgetState.pressed),
        child: child,
      );
    }, fill: WidgetStateProperty.resolveWith(fillOf));
  }

  @override
  Widget build(BuildContext context) {
    final group = LiquidGlassGroup._of(context);
    if (glow case final glow?) {
      return _LiquidGlassPane(
        group: group,
        style: style,
        borderRadius: borderRadius,
        shadows: shadows,
        press: 0,
        fading: false,
        glow: glow,
        hold: hold,
        steadyFrost: steadyFrost,
        child: child,
      );
    }
    return TweenAnimationBuilder<double>(
      tween: Tween(end: pressed ? 1 : 0),
      duration: context.motionDuration(pressed ? _glowIn : _glowOut),
      curve: Curves.easeOut,
      builder: (context, press, child) => _LiquidGlassPane(
        group: group,
        style: style,
        borderRadius: borderRadius,
        shadows: shadows,
        press: press,
        fading: !pressed,
        glow: null,
        hold: hold,
        steadyFrost: steadyFrost,
        child: child,
      ),
      child: child,
    );
  }
}

class _LiquidGlassPane extends SingleChildRenderObjectWidget {
  const _LiquidGlassPane({
    required this.group,
    required this.style,
    required this.borderRadius,
    required this.shadows,
    required this.press,
    required this.fading,
    required this.glow,
    required this.hold,
    required this.steadyFrost,
    super.child,
  });

  final Object? group;
  final LiquidGlassStyle style;
  final BorderRadius? borderRadius;
  final List<BoxShadow> shadows;
  final double press;
  final bool fading;
  final LiquidGlassGlow? glow;
  final Rect? hold;
  final bool steadyFrost;

  @override
  _RenderLiquidGlass createRenderObject(BuildContext context) {
    return _RenderLiquidGlass(
      group: group,
      style: style,
      borderRadius: borderRadius,
      shadows: shadows,
      press: press,
      fading: fading,
      glow: glow,
      hold: hold,
      steadyFrost: steadyFrost,
    );
  }

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderLiquidGlass renderObject,
  ) {
    renderObject
      ..group = group
      ..style = style
      ..borderRadius = borderRadius
      ..shadows = shadows
      ..press = press
      ..fading = fading
      ..glow = glow
      ..hold = hold
      ..steadyFrost = steadyFrost;
  }
}

class _RenderLiquidGlass extends RenderProxyBox {
  _RenderLiquidGlass({
    required Object? group,
    required LiquidGlassStyle style,
    required BorderRadius? borderRadius,
    required List<BoxShadow> shadows,
    required double press,
    required bool fading,
    required LiquidGlassGlow? glow,
    required Rect? hold,
    required bool steadyFrost,
  }) : _hold = hold,
       _steadyFrost = steadyFrost,
       _group = group,
       _style = style,
       _borderRadius = borderRadius,
       _shadows = shadows,
       _press = press,
       _fading = fading,
       _glow = glow;

  late final _pane = LiquidGlassPane(markNeedsPaint);

  Rect? _hold;
  set hold(Rect? value) {
    if (value == _hold) {
      return;
    }
    _hold = value;
    markNeedsPaint();
  }

  bool _steadyFrost;
  set steadyFrost(bool value) {
    if (value == _steadyFrost) {
      return;
    }
    _steadyFrost = value;
    markNeedsPaint();
  }

  Object? _group;
  set group(Object? value) {
    if (identical(value, _group)) {
      return;
    }
    _group = value;
    markNeedsPaint();
  }

  LiquidGlassStyle _style;
  set style(LiquidGlassStyle value) {
    if (value == _style) {
      return;
    }
    _style = value;
    markNeedsPaint();
  }

  BorderRadius? _borderRadius;
  set borderRadius(BorderRadius? value) {
    if (value == _borderRadius) {
      return;
    }
    _borderRadius = value;
    markNeedsPaint();
  }

  List<BoxShadow> _shadows;
  set shadows(List<BoxShadow> value) {
    if (listEquals(value, _shadows)) {
      return;
    }
    _shadows = value;
    markNeedsPaint();
  }

  double _press;
  set press(double value) {
    if (value == _press) {
      return;
    }
    _press = value;
    if (value == 0) {
      _touch = null;
    }
    markNeedsPaint();
  }

  bool _fading;
  set fading(bool value) {
    if (value == _fading) {
      return;
    }
    _fading = value;
    markNeedsPaint();
  }

  // The pane wraps what it is the glass of, so it hears the presses on it and
  // lights from the finger, as iOS does; a key press lights its center.
  Offset? _touch;

  @override
  void handleEvent(PointerEvent event, BoxHitTestEntry entry) {
    if (event is PointerDownEvent || event is PointerMoveEvent) {
      _touch = event.localPosition;
      if (_press > 0) {
        markNeedsPaint();
      }
    } else if (_press == 0) {
      _touch = null;
    }
  }

  LiquidGlassGlow? _glow;
  set glow(LiquidGlassGlow? value) {
    if (value == _glow) {
      return;
    }
    _glow = value;
    markNeedsPaint();
  }

  @override
  bool get alwaysNeedsCompositing => true;

  @override
  void dispose() {
    _pane.dispose();
    super.dispose();
  }

  @override
  void paint(PaintingContext context, Offset offset) {
    if (size.isEmpty) {
      _pane.clear();
    } else {
      _pane.paint(
        context,
        offset & size,
        shape: LiquidGlassCorners(
          _borderRadius ?? BorderRadius.circular(size.shortestSide / 2),
          shadows: _shadows,
        ),
        style: _style,
        group: _group,
        hold: _hold?.shift(offset),
        steadyFrost: _steadyFrost,
        glow:
            _glow ??
            LiquidGlassGlow(
              center: _touch ?? size.center(Offset.zero),
              reach:
                  size.height /
                  math.sqrt2 *
                  (1 + (_fading ? _glowSpread * (1 - _press) : 0)),
              strength: _press * 0.16,
            ),
      );
    }
    super.paint(context, offset);
  }
}

sealed class LiquidGlassShape {
  const LiquidGlassShape();

  _PlacedShape _placed(Rect rect);
}

/// A rounded rectangle, no corner rounder than half the pane's short side. It
/// casts [shadows] only outside itself.
final class LiquidGlassCorners extends LiquidGlassShape {
  const LiquidGlassCorners(this.radius, {this.shadows = const [], this.rim});

  LiquidGlassCorners.circular(
    double radius, {
    this.shadows = const [],
    this.rim,
  }) : radius = BorderRadius.circular(radius);

  final BorderRadius radius;
  final List<BoxShadow> shadows;
  final LiquidGlassRim? rim;

  @override
  _PlacedCorners _placed(Rect rect) {
    final limit = Radius.circular(rect.shortestSide / 2);
    return _PlacedCorners(
      rect,
      BorderRadius.only(
        topLeft: radius.topLeft.clamp(maximum: limit),
        topRight: radius.topRight.clamp(maximum: limit),
        bottomLeft: radius.bottomLeft.clamp(maximum: limit),
        bottomRight: radius.bottomRight.clamp(maximum: limit),
      ),
      rim,
    );
  }
}

/// `GooSurface`'s pills, outlined by [path], each blending into the one before.
/// With [firstRadius] the first is a rectangle rounded so, not a pill.
final class LiquidGlassGoo extends LiquidGlassShape {
  const LiquidGlassGoo(this.path, this.pills, this.blends, {this.firstRadius})
    : assert(pills.length <= _gooPills);

  final Path path;
  final List<Rect> pills;
  final List<double> blends;
  final double? firstRadius;

  @override
  _PlacedShape _placed(Rect rect) => _PlacedGoo(path.shift(rect.topLeft), (
    corners: BorderRadius.zero,
    rim: null,
    inscribed: _inscribed,
    pills: _Floats(_uniforms),
  ));

  /// The others only add to the first pill, which so lies as deep in the goo.
  (Rect, double)? get _inscribed {
    if (pills.isEmpty) {
      return null;
    }
    final first = pills.first;
    final round = first.shortestSide / 2;
    final radius = firstRadius ?? 0.0;
    return (first, radius > 0 ? math.min(radius, round) : round);
  }

  List<double> get _uniforms {
    final octants = [
      for (var index = 0; index < _gooPills; index++)
        index < pills.length
            ? _superellipseOctant(
                pills[index].longestSide / 2,
                pills[index].shortestSide / 2,
              )
            : _noOctant,
    ];
    return [
      for (var index = 0; index < _gooPills; index++)
        if (index < pills.length) ...[
          pills[index].center.dx,
          pills[index].center.dy,
          pills[index].width / 2,
          pills[index].height / 2,
        ] else ...const [0.0, 0.0, 0.0, 0.0],
      pills.length.toDouble(),
      for (var index = 1; index < _gooPills; index++)
        index < pills.length ? blends[index - 1] : 0.0,
      firstRadius ?? 0.0,
      0.0,
      for (final (:n, :joint, :radius, center: _) in octants) ...[
        n,
        joint.dx,
        joint.dy,
        radius,
      ],
      for (final octant in octants) ...[octant.center.dx, octant.center.dy],
    ];
  }
}

/// What the shader reads of a pane's shape; [pills] stand in for [corners].
typedef _Geometry = ({
  BorderRadius corners,
  LiquidGlassRim? rim,
  (Rect, double)? inscribed,
  _Floats? pills,
});

/// A [LiquidGlassShape] where its pane lies.
sealed class _PlacedShape {
  _Geometry get geometry;

  void pushClip(ui.SceneBuilder builder);

  void clip(Canvas canvas);

  void draw(Canvas canvas, Paint paint);

  /// Strokes [width] of the shape inward from its edge, under its clip.
  void stroke(Canvas canvas, Paint paint, double width);
}

@immutable
final class _PlacedCorners extends _PlacedShape {
  _PlacedCorners(this.rect, this.corners, this.rim);

  final Rect rect;
  final BorderRadius corners;
  final LiquidGlassRim? rim;

  RSuperellipse get _outline => corners.toRSuperellipse(rect);

  @override
  late final _Geometry geometry = (
    corners: corners,
    rim: rim,
    inscribed: (
      Offset.zero & rect.size,
      [
        corners.topLeft.x,
        corners.topRight.x,
        corners.bottomRight.x,
        corners.bottomLeft.x,
      ].reduce(math.max),
    ),
    pills: null,
  );

  @override
  void pushClip(ui.SceneBuilder builder) =>
      builder.pushClipRSuperellipse(_outline);

  @override
  void clip(Canvas canvas) => canvas.clipRSuperellipse(_outline);

  @override
  void draw(Canvas canvas, Paint paint) =>
      canvas.drawRSuperellipse(_outline, paint);

  @override
  void stroke(Canvas canvas, Paint paint, double width) =>
      canvas.drawRSuperellipse(
        _outline.deflate(width / 2),
        paint..strokeWidth = width,
      );

  @override
  bool operator ==(Object other) =>
      other is _PlacedCorners &&
      other.rect == rect &&
      other.corners == corners &&
      other.rim == rim;

  @override
  int get hashCode => Object.hash(rect, corners, rim);
}

final class _PlacedGoo extends _PlacedShape {
  _PlacedGoo(this.path, this.geometry);

  final Path path;

  @override
  final _Geometry geometry;

  @override
  void pushClip(ui.SceneBuilder builder) => builder.pushClipPath(path);

  @override
  void clip(Canvas canvas) => canvas.clipPath(path);

  @override
  void draw(Canvas canvas, Paint paint) => canvas.drawPath(path, paint);

  // The clip keeps the inner half of a stroke twice as wide.
  @override
  void stroke(Canvas canvas, Paint paint, double width) =>
      canvas.drawPath(path, paint..strokeWidth = width * 2);
}

/// A pane for a render object that shapes the glass itself, as a morph does.
class LiquidGlassPane {
  LiquidGlassPane(this.onReady);

  final VoidCallback onReady;

  final _layer = LayerHandle<_LiquidGlassLayer>();

  /// A pane moving within [hold] keeps one capture (.agents/architecture.md),
  /// taken at [holdFrost] where the shader frosts past it. A [steadyFrost]
  /// pane frosts by [style]'s blur in the host's dp however it is scaled, so
  /// it keeps that capture as it grows or shrinks.
  void paint(
    PaintingContext context,
    Rect rect, {
    required LiquidGlassShape shape,
    required LiquidGlassStyle style,
    LiquidGlassGlow glow = LiquidGlassGlow.none,
    Rect? hold,
    double? holdFrost,
    bool steadyFrost = false,
    Object? group,
    double fade = 1,
  }) {
    if (fade <= 0) {
      clear();
      return;
    }
    final pane = _layer.layer ??= _LiquidGlassLayer();
    final placed = shape._placed(rect);
    pane
      ..program = _GlassProgram.request(onReady)
      ..rect = rect
      ..shape = placed
      ..style = style
      ..glow = glow
      ..hold = hold
      ..holdFrost = holdFrost
      ..steadyFrost = steadyFrost
      ..group = group
      ..fade = fade;
    context.addLayer(pane);
    // Cast before the pane, a shadow lies in what it captures, and shows as
    // noise through a lens.
    if (shape case LiquidGlassCorners(:final shadows) when shadows.isNotEmpty) {
      _paintShadows(context.canvas, rect, placed.geometry.corners, shadows);
    }
  }

  void clear() => _layer.layer = null;

  void dispose() {
    _GlassProgram.forget(onReady);
    clear();
  }

  static void _paintShadows(
    Canvas canvas,
    Rect rect,
    BorderRadius corners,
    List<BoxShadow> shadows,
  ) {
    final shape = AppShape.of(corners);
    final reach = shadows.fold(
      0.0,
      (reach, shadow) => math.max(
        reach,
        shadow.offset.distance + shadow.spreadRadius + shadow.blurRadius * 2,
      ),
    );
    canvas
      ..save()
      ..clipPath(
        Path()
          ..fillType = PathFillType.evenOdd
          ..addRect(rect.inflate(reach))
          ..addPath(shape.getOuterPath(rect), Offset.zero),
      );
    for (final shadow in shadows) {
      canvas.drawRSuperellipse(
        corners.toRSuperellipse(
          rect.shift(shadow.offset).inflate(shadow.spreadRadius),
        ),
        shadow.toPaint(),
      );
    }
    canvas.restore();
  }
}

abstract final class _GlassProgram {
  static ui.FragmentProgram? _program;
  static Future<void>? _loading;

  /// Final: a bundled shader that failed once fails again, and every attempt
  /// loads synchronously on the UI isolate.
  static var _failed = false;
  static final _waiting = <VoidCallback>{};

  static ui.FragmentProgram? request(VoidCallback onLoaded) {
    if (_program != null ||
        _failed ||
        !ui.ImageFilter.isShaderFilterSupported) {
      return _program;
    }
    _waiting.add(onLoaded);
    _loading ??= _load().then(
      (program) {
        _program = program;
        final waiting = _waiting.toList();
        _waiting.clear();
        for (final callback in waiting) {
          callback();
        }
      },
      onError: (Object error, StackTrace stack) {
        _failed = true;
        _waiting.clear();
        FlutterError.reportError(
          FlutterErrorDetails(
            exception: error,
            stack: stack,
            library: 'liquid glass',
          ),
        );
      },
    );
    return null;
  }

  static void forget(VoidCallback onLoaded) => _waiting.remove(onLoaded);

  static Future<ui.FragmentProgram> _load() =>
      ui.FragmentProgram.fromAsset(_shaderAsset);
}

class _LiquidGlassLayer extends Layer {
  static int _skipped = 0;

  ui.FragmentProgram? program;
  Rect rect = Rect.zero;
  late _PlacedShape shape;
  LiquidGlassStyle style = const LiquidGlassStyle(tint: Colors.transparent);
  LiquidGlassGlow glow = LiquidGlassGlow.none;
  Rect? hold;
  double? holdFrost;
  bool steadyFrost = false;
  Object? group;
  double fade = 1;
  _Placement? _held;
  _Placement? _heldHaze;

  ui.Picture? _frost;
  (Rect, _PlacedShape, LiquidGlassStyle, double)? _frostKey;

  int _capturedPass = -1;
  ui.Picture? _captured;
  ui.FragmentShader? _captureShader;
  _LookInput? _lookKey;
  List<double>? _lookCache;
  Object? _captureInputKey;

  @override
  bool get alwaysNeedsAddToScene => true;

  @override
  void dispose() {
    _frost?.dispose();
    _dropCaptured();
    super.dispose();
  }

  @override
  void addToScene(ui.SceneBuilder builder) {
    if (_skipped > 0) {
      return;
    }
    if (_capturedPass == _LiquidGlassHostLayer._pass) {
      if (_captured case final picture?) {
        builder.addPicture(Offset.zero, picture);
      }
      return;
    }
    _dropCaptured();
    _addFrost(builder);
  }

  void _addFrost(ui.SceneBuilder builder) {
    final key = (rect, shape, style, fade);
    if (_frost == null || key != _frostKey) {
      _frost?.dispose();
      _frost = _paintFrost();
      _frostKey = key;
    }
    shape.pushClip(builder);
    builder.addPicture(Offset.zero, _frost!);
    builder.pop();
  }

  _LookInput _lookInput(LiquidGlassStyle style) => (
    size: rect.size,
    geometry: shape.geometry,
    style: style,
    glow: glow,
    skipsRim: !kDebugMode || LiquidGlassDebug.skipRimOverride != false,
  );

  List<double> _cachedLook(_LookInput input) {
    if (_lookCache != null && _lookKey == input) {
      return _lookCache!;
    }
    assert(() {
      LiquidGlassDebug.lookRecomputes++;
      return true;
    }());
    _lookKey = input;
    return _lookCache = _look(input);
  }

  /// Draws the pane from [atlas], where a host laid out what lies behind it,
  /// until the next pass of the host; [mapping] places the pane's slot.
  void _captureFrom(
    int pass,
    ui.Image atlas,
    _Mapping mapping,
    BlendMode blendMode,
    LiquidGlassStyle style, {
    ui.Image? contrastImage,
    Offset? contrastUv,
  }) {
    _capturedPass = pass;
    final program = this.program;
    final look = _lookInput(style);
    final inputKey = (
      atlas,
      rect.topLeft,
      shape,
      blendMode,
      program,
      look,
      contrastImage,
      contrastUv,
      mapping,
      fade,
    );
    if (_captured != null && _captureInputKey == inputKey) {
      return;
    }
    // Src would replace what lies behind a fading pane.
    final blend = fade < 1 ? BlendMode.srcOver : blendMode;
    final recorder = ui.PictureRecorder();
    final canvas = Canvas(recorder);
    if (program == null) {
      _frostFrom(canvas, atlas, mapping, blend, style);
    } else {
      final uniforms = <double>[
        ..._uniformsToShape(atlas, -rect.topLeft, mapping, rect.size, style),
        ..._cachedLook(look),
        contrastUv?.dx ?? 0,
        contrastUv?.dy ?? 0,
        fade,
      ];
      final shader = _captureShader ??= program.fragmentShader();
      shader
        ..setImageSampler(0, atlas, filterQuality: FilterQuality.low)
        ..setImageSampler(
          1,
          contrastImage ?? atlas,
          filterQuality: FilterQuality.none,
        );
      for (final (index, value) in uniforms.indexed) {
        shader.setFloat(index, value);
      }
      final paint = Paint()
        ..shader = shader
        ..blendMode = blend;
      shape.draw(canvas, paint);
    }
    _hold(recorder.endRecording());
    _captureInputKey = inputKey;
  }

  /// Frosts the pane, without bending it, from the part of [atlas] behind it,
  /// which holds its blur already.
  void _frostFrom(
    Canvas canvas,
    ui.Image atlas,
    _Mapping mapping,
    BlendMode blendMode,
    LiquidGlassStyle style,
  ) {
    canvas.save();
    shape.clip(canvas);
    final saturate = ColorFilter.matrix(
      _optics(style.saturation, style.brightness),
    );
    void drawSlot(_Sample sample, Paint paint) => canvas.drawImageRect(
      atlas,
      Rect.fromLTWH(
        -sample.origin.dx / sample.step.dx,
        -sample.origin.dy / sample.step.dy,
        rect.width / sample.step.dx,
        rect.height / sample.step.dy,
      ),
      rect,
      paint
        ..filterQuality = FilterQuality.low
        ..colorFilter = saturate,
    );
    drawSlot(
      mapping.sample,
      Paint()
        ..color = Color.fromRGBO(0, 0, 0, fade)
        ..blendMode = blendMode,
    );
    if (mapping.haze case (:final sample, :final share) when share > 0) {
      drawSlot(sample, Paint()..color = Color.fromRGBO(0, 0, 0, share * fade));
    }
    final veil = mapping.veil;
    if (veil.a > 0) {
      canvas.drawPaint(Paint()..color = veil.withValues(alpha: veil.a * fade));
    }
    _drawFrost(canvas, overCapture: true);
    canvas.restore();
  }

  /// Draws nothing until the next pass of the host, as nothing of the pane
  /// shows.
  void _captureNothing(int pass) {
    _capturedPass = pass;
    _dropCaptured();
  }

  // The shader samples the last atlas set on it until it is disposed.
  void _dropCaptured() {
    _hold(null);
    _captureInputKey = null;
    _captureShader?.dispose();
    _captureShader = null;
  }

  void _hold(ui.Picture? captured) {
    assert(() {
      if ((captured == null) != (_captured == null)) {
        LiquidGlassDebug.heldCaptures += captured == null ? -1 : 1;
      }
      return true;
    }());
    _captured?.dispose();
    _captured = captured;
  }

  ui.Picture _paintFrost() {
    final recorder = ui.PictureRecorder();
    _drawFrost(Canvas(recorder));
    return recorder.endRecording();
  }

  /// Thickens the tint to stand in for the frost, unless the pane lies
  /// [overCapture], which holds the blur.
  void _drawFrost(Canvas canvas, {bool overCapture = false}) {
    final tint = style.tint;
    final fill = Paint()
      ..color = tint.withValues(
        alpha: (overCapture ? tint.a : math.min(1.0, tint.a + 0.2)) * fade,
      );
    final rim = style.rim * fade;
    final stroke = Paint()
      ..style = PaintingStyle.stroke
      ..shader = LinearGradient(
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
        colors: [
          Colors.white.withValues(alpha: rim),
          Colors.white.withValues(alpha: rim * 0.15),
          Colors.white.withValues(alpha: rim * 0.5),
        ],
      ).createShader(rect);
    final hairline = Paint()
      ..style = PaintingStyle.stroke
      ..color = Colors.black.withValues(
        alpha: (style.hairline + style._hairlineSide) / 2 * 0.3 * fade,
      );
    shape
      ..draw(canvas, fill)
      ..stroke(canvas, stroke, style.rimWidth)
      ..stroke(canvas, hairline, _hairlineWidth);
    final geometry = shape.geometry;
    geometry.rim
        ?.scale(fade)
        ._paintShine(canvas, rect, geometry.corners.topLeft.x);
  }
}

/// All the uniforms after uShape are read from, and so their cache key.
typedef _LookInput = ({
  Size size,
  _Geometry geometry,
  LiquidGlassStyle style,
  LiquidGlassGlow glow,
  bool skipsRim,
});

List<double> _look(_LookInput input) {
  final (:size, :geometry, :style, :glow, :skipsRim) = input;
  final (:corners, :rim, :inscribed, :pills) = geometry;
  final inner = !skipsRim || inscribed == null
      ? Rect.zero
      : liquidGlassInner(
          inscribed.$1,
          inscribed.$2,
          size,
          style,
          shine: rim != null,
        );
  return [
    corners.topLeft.x,
    corners.topRight.x,
    corners.bottomRight.x,
    corners.bottomLeft.x,
    ...liquidGlassCornerCurves(size, corners),
    style.refraction,
    style.saturation,
    style.brightness,
    style.tint.r,
    style.tint.g,
    style.tint.b,
    style.tint.a,
    style.rim,
    style.rimWidth,
    style.endShade,
    glow.center.dx,
    glow.center.dy,
    glow.strength,
    style.contrast,
    glow.reach,
    glow.wash,
    style.hairline,
    style.dispersion,
    style.rimBlur,
    style.ground.r,
    style.ground.g,
    style.ground.b,
    style.rimTail,
    style.rimFocus,
    style.rimAdded,
    style._hairlineSide,
    pills == null ? 0.0 : 1.0,
    ...rim?._uniforms(size, corners.topLeft.x) ?? _noShine,
    ...pills?.values ?? _noGoo,
    inner.left,
    inner.top,
    inner.right,
    inner.bottom,
  ];
}

/// Uniforms that are equal where their values are.
@immutable
class _Floats {
  const _Floats(this.values);

  final List<double> values;

  @override
  bool operator ==(Object other) =>
      other is _Floats && listEquals(other.values, values);

  @override
  int get hashCode => Object.hashAll(values);
}

/// Where the shader skips the rim of a pane; nowhere in a lens or a shaded end.
@visibleForTesting
Rect liquidGlassInner(
  Rect inscribed,
  double radius,
  Size size,
  LiquidGlassStyle style, {
  required bool shine,
}) {
  if (style.refraction < 0 || style.endShade != 0) {
    return Rect.zero;
  }
  final halfMinor = size.shortestSide / 2;
  final rimReach = [
    _rimReach,
    _hairlineWidth + style.rimWidth,
    if (shine) _shineBands.last.depth + _shineBands.last.width,
  ].reduce(math.max);
  final shaderBevel = math.min(style.bevel, halfMinor / 2);
  final depth = math.max(shaderBevel, rimReach + _cornerGap * halfMinor) + 0.01;
  final withinCornerArc = math.max(radius - depth, 0) * (1 - math.sqrt1_2);
  final inner = inscribed.deflate(depth + withinCornerArc);
  return inner.isEmpty ? Rect.zero : inner;
}

@visibleForTesting
List<double> liquidGlassCornerCurves(Size size, BorderRadius corners) => [
  for (final radius in [
    corners.topLeft.x,
    corners.topRight.x,
    corners.bottomRight.x,
    corners.bottomLeft.x,
  ])
    ..._cornerCurve(size.width / 2, size.height / 2, radius),
];

List<double> _cornerCurve(double halfWidth, double halfHeight, double radius) {
  final along = _superellipseOctant(halfWidth, radius);
  final across = _superellipseOctant(halfHeight, radius);
  return [
    along.n,
    along.joint.dx,
    along.joint.dy,
    along.radius,
    across.n,
    across.joint.dx,
    across.joint.dy,
    across.radius,
    along.center.dx,
    along.center.dy,
    across.center.dx,
    across.center.dy,
  ];
}

typedef _Octant = ({double n, Offset joint, Offset center, double radius});

const _Octant _noOctant = (
  n: 0,
  joint: Offset.zero,
  center: Offset.zero,
  radius: 0,
);

/// ComputeOctant in impeller/geometry/round_superellipse_param.cc, which the
/// shader's cornerInset follows.
_Octant _superellipseOctant(double a, double radius) {
  if (radius <= 1e-3) {
    return _noOctant;
  }
  final (n, jointAt) = _octantFit(a * 2 / radius);
  final joint = Offset(
    jointAt * a,
    math.pow(1 - math.pow(jointAt, n), 1 / n) * a,
  );
  final tangent = math.pow(joint.dx / joint.dy, n - 1);
  final diagonal = (joint.dx - tangent * joint.dy) / (1 - tangent);
  final meet = a - _octantGap * radius;
  final arc = (meet - diagonal) * math.sqrt2;
  final chord = Offset(meet, meet) - joint;
  final reach = math.sqrt(math.max(0, arc * arc - chord.distanceSquared / 4));
  final center =
      (joint + Offset(meet, meet)) / 2 +
      Offset(chord.dy, -chord.dx) / chord.distance * reach;
  return (n: n, joint: joint, center: center, radius: arc);
}

const _octantGap = 1 - math.sqrt1_2;

/// By the ratio of an octant's side to its radius: n, and 1 / (1 - xJ / a).
const _octantFits = [
  (2.0, 2.00000000, 1.13276676),
  (2.1, 2.18349805, 1.20311921),
  (2.2, 2.33888662, 1.28698796),
  (2.3, 2.48660575, 1.36351941),
  (2.4, 2.62226596, 1.44717976),
  (2.5, 2.75148990, 1.53385819),
  (3.0, 3.36298265, 1.98288283),
  (3.5, 4.08649929, 2.23811846),
  (4.0, 4.85481134, 2.47563463),
  (4.5, 5.62945551, 2.72948597),
  (5.0, 6.43023796, 2.98020421),
];

(double, double) _octantFit(double ratio) {
  final (lastRatio, lastN, lastK) = _octantFits.last;
  final past = ratio - lastRatio;
  if (past > 0) {
    return (lastN + 1.559599389 * past, 1 - 1 / (lastK + 0.522807185 * past));
  }
  var index = 0;
  while (index < _octantFits.length - 2 && ratio > _octantFits[index + 1].$1) {
    index++;
  }
  final (r0, n0, k0) = _octantFits[index];
  final (r1, n1, k1) = _octantFits[index + 1];
  final t = math.max(0.0, (ratio - r0) / (r1 - r0));
  return (ui.lerpDouble(n0, n1, t)!, 1 - 1 / ui.lerpDouble(k0, k1, t)!);
}

List<double> _optics(double saturation, double brightness) {
  final red = 0.2126 * brightness;
  final green = 0.7152 * brightness;
  final blue = 0.0722 * brightness;
  final rest = 1 - saturation;
  final kept = saturation * brightness;
  return [
    red * rest + kept, green * rest, blue * rest, 0, 0, //
    red * rest, green * rest + kept, blue * rest, 0, 0,
    red * rest, green * rest, blue * rest + kept, 0, 0,
    0, 0, 0, 1, 0,
  ];
}
