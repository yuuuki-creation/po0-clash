import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:xml/xml.dart';

import 'generate_status_icons.dart' as status_icons;
import 'src/icons/ico.dart';

const _source = 'assets_source/images/icon/app.svg';
const _res = 'android/app/src/main/res';
const _macIcon = 'macos/Runner/AppIcon.icon';
const _banner = '$_res/mipmap-xhdpi/ic_banner.png';
const _wordmark = 'wordmark.png';
const _runningGlyphs = [
  'assets_source/images/icon/glyph.svg',
  'assets_source/images/icon/status_2.svg',
];
const _runningGradient = 'fill';
const _serviceIcon = 'android/service/src/main/res/drawable/ic_service.xml';
const _xlink = 'http://www.w3.org/1999/xlink';

// The dark designs: each stop of a `#plate-fill` gradient takes a color and,
// when given, an opacity; each light, named by the filter or mask it is drawn
// through, takes the attributes given.
const _darkPlate = {
  'basecolor': [('#34303a', null), ('#26232c', null), ('#1d1b23', null)],
  'cool': [('#4a5684', '0.15'), ('#4a5684', '0.1'), ('#4a5684', null)],
  'warm': [('#7a4a4a', '0.2'), ('#7a4a4a', '0.13'), ('#7a4a4a', null)],
};
const _darkLights = {
  'glow': {'fill': '#ff6a5c', 'opacity': '0.28'},
  'drop': {'fill': '#120204', 'opacity': '0.7'},
  'innerlight': {'opacity': '0.15'},
  'toplight': {'fill': '#ffc2ae', 'opacity': '0.28'},
};

// Phone and TV glyph heights use dp on a 108 dp canvas. The phone glyph must
// fit inside the 66 dp safe circle. The Play Store height uses px on a 512 px canvas.
const _bareGlyphHeightShare = 0.982;
const _phoneGlyphDp = 45.69;
const _safeRadiusDp = 33.0;
const _glowFadeDp = 29.0;
const _tvGlyphDp = 70.12;
const _playGlyphPx = 336.0;
const _splashDp = 288.0;

const _touchIconPx = 180.0;
const _adaptiveDp = 108.0;
const _adaptiveVisibleDp = 72.0;
const _haloPx = 160;

const _densities = {
  'mdpi': 1.0,
  'hdpi': 1.5,
  'xhdpi': 2.0,
  'xxhdpi': 3.0,
  'xxxhdpi': 4.0,
};

Future<void> main() async {
  for (final tool in ['rsvg-convert', 'cwebp']) {
    if ((await Process.run('which', [tool])).exitCode != 0) {
      stderr.writeln('$tool is required (librsvg and webp).');
      exitCode = 1;
      return;
    }
  }
  final products = iconProducts(File(_source).readAsStringSync());
  final temp = await Directory.systemTemp.createTemp('app_icons_');
  try {
    await File(_banner).copy('${temp.path}/$_wordmark');
    final out = _Output(temp);
    for (final product in products) {
      final file = File(product.path)..parent.createSync(recursive: true);
      switch (product) {
        case TextProduct(:final text):
          file.writeAsStringSync(text);
        case ImageProduct(:final svg) when product.path.endsWith('.webp'):
          await out.webp(file, svg);
        case ImageProduct(:final svg):
          file.writeAsBytesSync(await out.render(svg));
        case IcoProduct(:final images):
          file.writeAsBytesSync(
            buildIco([
              for (final MapEntry(key: size, value: svg) in images.entries)
                IcoEntry(size: size, png: await out.render(svg)),
            ]),
          );
      }
      stdout.writeln('Generated ${product.path}');
    }
  } finally {
    await temp.delete(recursive: true);
  }
  await status_icons.main();
}

/// A file the generator writes.
sealed class IconProduct {
  const IconProduct(this.path);

  final String path;
}

final class TextProduct extends IconProduct {
  const TextProduct(super.path, this.text);

  final String text;
}

/// A PNG, or a WebP by its path, rendered from [svg].
final class ImageProduct extends IconProduct {
  const ImageProduct(super.path, this.svg);

  final String svg;
}

final class IcoProduct extends IconProduct {
  const IcoProduct(super.path, this.images);

  final Map<int, String> images;
}

/// Every file drawn from the app.svg [source], in the order they are written.
/// The running gradient goes into the tray files as [read] returns them.
List<IconProduct> iconProducts(
  String source, {
  String Function(String path) read = _read,
}) {
  final icon = _AppIcon.parse(source);
  return [
    ImageProduct(
      'assets/images/icon.png',
      icon.document(1024, 1024, icon.bare(1024)),
    ),
    for (final path in [
      'assets/images/icon.ico',
      'windows/runner/resources/app_icon.ico',
    ])
      IcoProduct(path, {
        for (final size in icoSizes)
          size: icon.document(size, size, icon.bare(size.toDouble())),
      }),
    ..._macIconProducts(icon),
    ImageProduct(
      'site/icon.png',
      icon.document(
        _touchIconPx,
        _touchIconPx,
        '${icon.layer('plate-fill', _touchIconPx)}'
        '${icon.layer('art', _touchIconPx)}',
      ),
    ),
    TextProduct('$_res/drawable/ic_launcher_plate.xml', _plate(icon)),
    TextProduct('$_res/values/ic_launcher_background.xml', _splashColor(icon)),
    ImageProduct(
      '$_res/drawable-xxxhdpi/ic_launcher_halo.webp',
      icon.haloDocument(_haloPx),
    ),
    TextProduct(
      '$_res/drawable/ic_launcher_glyph.xml',
      _glyphVector(icon, innerLight: true),
    ),
    TextProduct(
      '$_res/drawable/ic_splash_glyph.xml',
      _glyphVector(icon, innerLight: false),
    ),
    const TextProduct(
      '$_res/drawable/ic_launcher_art.xml',
      '<layer-list xmlns:android="http://schemas.android.com/apk/res/android">\n'
          '    <item android:drawable="@drawable/ic_launcher_halo" />\n'
          '    <item android:drawable="@drawable/ic_launcher_glyph" />\n'
          '</layer-list>\n',
    ),
    TextProduct(
      '$_res/drawable/ic_launcher_foreground.xml',
      _inset('ic_launcher_art', icon, _phoneGlyphDp, _adaptiveDp),
    ),
    TextProduct(
      '$_res/drawable/ic_launcher_foreground_tv.xml',
      _inset('ic_launcher_art', icon, _tvGlyphDp, _adaptiveDp),
    ),
    TextProduct(
      '$_res/drawable/ic_splash.xml',
      _inset(
        'ic_splash_glyph',
        icon,
        _phoneGlyphDp / _adaptiveDp * _splashDp,
        _splashDp,
      ),
    ),
    TextProduct('$_res/drawable/ic_launcher_monochrome.xml', _monochrome(icon)),
    for (final MapEntry(key: density, value: scale) in _densities.entries)
      ..._mipmaps(icon, density, scale),
    ImageProduct(
      'android/app/src/main/ic_launcher-playstore.png',
      icon.document(512, 512, icon.fullBleed(512, _playGlyphPx)),
    ),
    ImageProduct(
      _banner,
      icon.document(
        320,
        180,
        '<image xlink:href="$_wordmark" width="320" height="180"/>'
        '<rect width="140" height="180" fill="#F5F5F5"/>'
        '${icon.art(96, 73.5, 89.5)}',
      ),
    ),
    ..._runningGradientProducts(icon, read),
  ];
}

List<IconProduct> _mipmaps(_AppIcon icon, String density, double scale) {
  final size = 48 * scale;
  final u = size / 192;
  final tv = 80 * scale;
  return [
    ImageProduct(
      '$_res/mipmap-$density/ic_launcher.webp',
      icon.document(
        size,
        size,
        icon.framed(
          _Frame.square(20 * u, 152 * u, 12 * u),
          _Shadow(dy: 2 * u, blur: 2 * u, opacity: .49),
        ),
      ),
    ),
    ImageProduct(
      '$_res/mipmap-$density/ic_launcher_round.webp',
      icon.document(
        size,
        size,
        icon.framed(
          _Frame.circle(96 * u, 88 * u),
          _Shadow(dy: 2 * u, blur: 2 * u, opacity: .38),
        ),
      ),
    ),
    ImageProduct(
      '$_res/mipmap-television-$density/ic_launcher.webp',
      icon.document(tv, tv, icon.fullBleed(tv, tv * _tvGlyphDp / _adaptiveDp)),
    ),
  ];
}

/// The `#plate-fill` of [source] as it stands, over gradients in the dark colors.
String darkPlateDocument(String source, int size) =>
    _AppIcon.parse(source).darkPlate.plateDocument(size);

/// The macOS `#art` layer of [source] with its shadow and lights in the dark colors.
String darkArtDocument(String source, int size) {
  final icon = _AppIcon.parse(source).darkArt;
  return icon.document(size, size, icon.layer('art', size.toDouble()));
}

List<IconProduct> _macIconProducts(_AppIcon icon) {
  const layers = {'art': 'art', 'plate': 'plate-fill'};
  final dark = icon.darkArt;
  return [
    for (final MapEntry(key: name, value: id) in layers.entries)
      ImageProduct(
        '$_macIcon/Assets/$name.png',
        icon.document(1024, 1024, icon.layer(id, 1024)),
      ),
    ImageProduct(
      '$_macIcon/Assets/art_dark.png',
      dark.document(1024, 1024, dark.layer('art', 1024)),
    ),
    ImageProduct(
      '$_macIcon/Assets/plate_dark.png',
      icon.darkPlate.plateDocument(1024),
    ),
    TextProduct(
      '$_macIcon/icon.json',
      '${const JsonEncoder.withIndent('  ').convert({
        'groups': [
          for (final name in layers.keys) {
              'layers': [
                {
                  'glass': false,
                  'image-name-specializations': [
                    {'value': '$name.png'},
                    {'appearance': 'dark', 'value': '${name}_dark.png'},
                  ],
                  'name': name,
                },
              ],
              'shadow': {'kind': 'none', 'opacity': 0},
              'specular': false,
              'translucency': {'enabled': false, 'value': 0.5},
            },
        ],
        'supported-platforms': {
          'squares': ['macOS'],
        },
      })}\n',
    ),
  ];
}

String _read(String path) => File(path).readAsStringSync();

List<IconProduct> _runningGradientProducts(
  _AppIcon icon,
  String Function(String path) read,
) {
  final base = icon.runningGradient;
  return [
    for (final path in _runningGlyphs)
      TextProduct(
        path,
        _replaceGradients(
          read(path),
          (element) => element.getAttribute('id') == _runningGradient,
          name: base.linear ? 'linearGradient' : 'radialGradient',
          attributes: base.svgAttributes,
          stop: 'stop',
          stops: base.svgStops,
        ),
      ),
    TextProduct(
      _serviceIcon,
      _replaceGradients(
        read(_serviceIcon),
        (element) => element.name.qualified == 'gradient',
        name: 'gradient',
        attributes: base.androidAttributes,
        stop: 'item',
        stops: base.androidItems,
      ),
    ),
  ];
}

/// [text] with each gradient [select] picks redrawn as [name] with
/// [attributes] and [stops]. Its other attributes keep their place, its stops
/// keep the spacing between them, and the library writes the document.
String _replaceGradients(
  String text,
  bool Function(XmlElement element) select, {
  required String name,
  required Map<String, String> attributes,
  required String stop,
  required List<Map<String, String>> stops,
}) {
  XmlAttribute attribute(MapEntry<String, String> entry) =>
      XmlAttribute(XmlName.parse(entry.key), entry.value);
  final document = XmlDocument.parse(text);
  final targets = document.descendantElements.where(select).toList();
  if (targets.isEmpty) throw StateError('no gradient to replace');
  bool places(XmlAttribute old) => _gradientGeometry.contains(old.name.local);
  for (final target in targets) {
    final at = target.attributes.indexWhere(places);
    final spacing = [
      for (final node in target.children)
        if (node is XmlText) node.value,
    ];
    target.replace(
      XmlElement(
        XmlName.parse(name),
        [
          for (final old in target.attributes)
            if (!places(old)) old.copy(),
        ]..insertAll(
          at < 0 ? target.attributes.length : at,
          attributes.entries.map(attribute),
        ),
        [
          for (final values in stops) ...[
            if (spacing.isNotEmpty) XmlText(spacing.first),
            XmlElement(XmlName.parse(stop), values.entries.map(attribute)),
          ],
          if (spacing.isNotEmpty) XmlText(spacing.last),
        ],
      ),
    );
  }
  return document.toXmlString();
}

/// The attributes, by local name, that place a gradient in SVG or Android.
const _gradientGeometry = {
  'type',
  'x1', 'y1', 'x2', 'y2', 'cx', 'cy', 'r', 'fx', 'fy', //
  'startX', 'startY', 'endX', 'endY', 'centerX', 'centerY', 'gradientRadius',
};

String _inset(String drawable, _AppIcon icon, double glyphDp, double canvasDp) {
  final artDp = glyphDp * icon.size / icon.glyphHeight;
  final inset = (canvasDp - artDp) / 2 / canvasDp * 100;
  return '<inset xmlns:android="http://schemas.android.com/apk/res/android"\n'
      '    android:drawable="@drawable/$drawable"\n'
      '    android:inset="${_fixed(inset, 4)}%" />\n';
}

/// `#body` as a vector. The inner light, the glyph less a blurred copy of
/// itself, becomes a stroke of twice the blur's deviation clipped to the glyph
/// at the band's mean opacity. The splash goes without it: at 288 dp the
/// stroke reads as a soft rim.
String glyphVector(String source, {required bool innerLight}) =>
    _glyphVector(_AppIcon.parse(source), innerLight: innerLight);

String _glyphVector(_AppIcon icon, {required bool innerLight}) {
  final artDp = _phoneGlyphDp * icon.size / icon.glyphHeight;
  String layer(_Part part) =>
      '        <path android:pathData="${_pathData(part.shapes)}">\n'
      '            <aapt:attr name="android:fillColor">\n'
      '${part.gradient.android(' ' * 16)}'
      '            </aapt:attr>\n'
      '        </path>\n';
  return '<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
      '    xmlns:aapt="http://schemas.android.com/aapt"\n'
      '    android:width="${_fixed(artDp, 2)}dp"\n'
      '    android:height="${_fixed(artDp, 2)}dp"\n'
      '    android:viewportWidth="${_fixed(icon.size, 4)}"\n'
      '    android:viewportHeight="${_fixed(icon.size, 4)}">\n'
      '${_glyphGroup(icon, 1)}'
      '${icon.parts.map(layer).join()}'
      '${innerLight ? _innerLight(icon) : ''}'
      '    </group>\n'
      '</vector>\n';
}

String _innerLight(_AppIcon icon) {
  final light = icon.innerLight;
  final shapes = _pathData(light.shapes);
  return '        <group>\n'
      '            <clip-path android:pathData="$shapes" />\n'
      '            <path android:pathData="$shapes"\n'
      '                android:strokeColor="${_androidColor(light.color, 1)}"\n'
      '                android:strokeAlpha="${_fixed(light.opacity / math.sqrt(2 * math.pi), 3)}"\n'
      '                android:strokeWidth="${_fixed(2 * light.blur, 2)}" />\n'
      '        </group>\n';
}

String _pathData(List<_Shape> shapes) =>
    shapes.map((shape) => shape.pathData).join();

String _glyphGroup(_AppIcon icon, double scale) =>
    '    <group\n'
    '        android:scaleX="${_fixed(scale, 5)}"\n'
    '        android:scaleY="${_fixed(scale, 5)}"\n'
    '        android:translateX="${_fixed(icon.size / 2 - scale * icon.glyphCenter.x, 3)}"\n'
    '        android:translateY="${_fixed(icon.size / 2 - scale * icon.glyphCenter.y, 3)}">\n';

String _vector(_AppIcon icon, {bool aapt = false}) =>
    '<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
    '${aapt ? '    xmlns:aapt="http://schemas.android.com/aapt"\n' : ''}'
    '    android:width="${_fixed(_adaptiveDp, 2)}dp"\n'
    '    android:height="${_fixed(_adaptiveDp, 2)}dp"\n'
    '    android:viewportWidth="${_fixed(icon.size, 4)}"\n'
    '    android:viewportHeight="${_fixed(icon.size, 4)}">\n';

String _plate(_AppIcon icon) =>
    '${_vector(icon, aapt: true)}'
    '${icon.plate.map(_platePath).join()}'
    '</vector>\n';

/// The bottom plate gradient's middle stop: the one color a pre-12 splash
/// and the launcher background can show.
String _splashColor(_AppIcon icon) {
  final stops = icon.plate.first.gradient.stops;
  final color = stops[stops.length ~/ 2].color.substring(1).toUpperCase();
  return '<?xml version="1.0" encoding="utf-8"?>\n'
      '<resources>\n'
      '    <color name="ic_launcher_background">#$color</color>\n'
      '</resources>\n';
}

String _platePath(
  ({math.Rectangle<double> rect, _SvgGradient gradient}) layer,
) {
  final rect = layer.rect;
  String n(double value) => _fixed(value, 4);
  return '    <path android:pathData="M${n(rect.left)},${n(rect.top)}'
      'h${n(rect.width)}v${n(rect.height)}h-${n(rect.width)}z">\n'
      '        <aapt:attr name="android:fillColor">\n'
      '${layer.gradient.android(' ' * 12)}'
      '        </aapt:attr>\n'
      '    </path>\n';
}

String _monochrome(_AppIcon icon) {
  final scale = _phoneGlyphDp / _adaptiveDp * icon.size / icon.glyphHeight;
  return '${_vector(icon)}'
      '${_glyphGroup(icon, scale)}'
      '${icon.parts.first.shapes.map((shape) => '        <path android:fillColor="#FF000000"\n'
          '            android:pathData="${shape.pathData}" />\n').join()}'
      '    </group>\n'
      '</vector>\n';
}

String _androidColor(String color, double opacity) =>
    '#${(opacity * 255).round().toRadixString(16).padLeft(2, '0')}'
            '${color.substring(1)}'
        .toUpperCase();

String _fixed(double value, int digits) {
  final text = value.toStringAsFixed(digits);
  return text.contains('.')
      ? text.replaceFirst(RegExp(r'0+$'), '').replaceFirst(RegExp(r'\.$'), '')
      : text;
}

/// A translation and a uniform scale, the only transforms the glyph's shapes
/// keep their round caps under.
final class _Affine {
  const _Affine(this.scale, this.dx, this.dy);

  factory _Affine.parse(String? transform) {
    var affine = identity;
    for (final step in RegExp(
      r'(\w+)\(([^)]*)\)',
    ).allMatches(transform ?? '')) {
      final values = [
        for (final value in RegExp(
          r'-?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?',
        ).allMatches(step[2]!))
          double.parse(value[0]!),
      ];
      affine = affine.then(switch ((step[1], values)) {
        ('translate', [final x]) => _Affine(1, x, 0),
        ('translate', [final x, final y]) => _Affine(1, x, y),
        ('scale', [final s]) => _Affine(s, 0, 0),
        ('scale', [final x, final y]) when x == y => _Affine(x, 0, 0),
        _ => throw StateError(
          'app.svg uses ${step[0]}, not a translate or uniform scale',
        ),
      });
    }
    return affine;
  }

  static const identity = _Affine(1, 0, 0);

  final double scale;
  final double dx;
  final double dy;

  /// This transform after [inner] has been applied.
  _Affine then(_Affine inner) => _Affine(
    scale * inner.scale,
    scale * inner.dx + dx,
    scale * inner.dy + dy,
  );

  _Affine get inverse => _Affine(1 / scale, -dx / scale, -dy / scale);

  math.Point<double> apply(math.Point<double> p) =>
      math.Point(scale * p.x + dx, scale * p.y + dy);

  @override
  bool operator ==(Object other) =>
      other is _Affine &&
      other.scale == scale &&
      other.dx == dx &&
      other.dy == dy;

  @override
  int get hashCode => Object.hash(scale, dx, dy);
}

final class _SvgGradient {
  const _SvgGradient._(this.linear, this.geometry, this.stops);

  factory _SvgGradient.parse(XmlElement element) {
    final linear = switch (element.name.local) {
      'linearGradient' => true,
      'radialGradient' => false,
      _ => throw StateError('<${element.name}> is not a gradient'),
    };
    if (element.getAttribute('gradientUnits') != 'userSpaceOnUse' ||
        _href(element) != null) {
      throw StateError(
        '#${element.getAttribute('id')} must be a user space gradient '
        'with its own stops',
      );
    }
    return _SvgGradient._(
      linear,
      {
        for (final name
            in linear ? ['x1', 'y1', 'x2', 'y2'] : ['cx', 'cy', 'r'])
          name: _double(element, name),
      },
      [
        for (final stop in element.findElements('stop'))
          (
            offset: _double(stop, 'offset'),
            color: _color(stop.getAttribute('stop-color')),
            opacity: double.parse(stop.getAttribute('stop-opacity') ?? '1'),
          ),
      ],
    ).mapped(_Affine.parse(element.getAttribute('gradientTransform')));
  }

  final bool linear;
  final Map<String, double> geometry;
  final List<({double offset, String color, double opacity})> stops;

  _SvgGradient mapped(_Affine affine) {
    final geometry = Map.of(this.geometry);
    for (final (x, y) in [('x1', 'y1'), ('x2', 'y2'), ('cx', 'cy')]) {
      if (geometry[x] case final px?) {
        final p = affine.apply(math.Point(px, geometry[y]!));
        geometry[x] = p.x;
        geometry[y] = p.y;
      }
    }
    if (geometry['r'] case final r?) geometry['r'] = r * affine.scale;
    return _SvgGradient._(linear, geometry, stops);
  }

  Map<String, String> get svgAttributes => {
    for (final value in geometry.entries) value.key: _fixed(value.value, 2),
  };

  List<Map<String, String>> get svgStops => [
    for (final stop in stops)
      {
        'offset': _fixed(stop.offset, 4),
        'stop-color': stop.color,
        'stop-opacity': _fixed(stop.opacity, 4),
      },
  ];

  Map<String, String> get androidAttributes {
    final names = linear
        ? const {'startX': 'x1', 'startY': 'y1', 'endX': 'x2', 'endY': 'y2'}
        : const {'centerX': 'cx', 'centerY': 'cy', 'gradientRadius': 'r'};
    return {
      'android:type': linear ? 'linear' : 'radial',
      for (final name in names.entries)
        'android:${name.key}': _fixed(geometry[name.value]!, 2),
    };
  }

  List<Map<String, String>> get androidItems => [
    for (final stop in stops)
      {
        'android:offset': _fixed(stop.offset, 4),
        'android:color': _androidColor(stop.color, stop.opacity),
      },
  ];

  String android(String indent) =>
      '$indent<gradient\n'
      '${androidAttributes.entries.map((value) => '$indent    ${value.key}="${value.value}"').join('\n')}>\n'
      '${androidItems.map((item) => '$indent    <item ${item.entries.map((value) => '${value.key}="${value.value}"').join(' ')} />\n').join()}'
      '$indent</gradient>\n';
}

double _double(XmlElement element, String name) => double.parse(
  element.getAttribute(name) ??
      (throw StateError('<${element.name}> has no $name')),
);

String _color(String? value) {
  if (value == null || !RegExp(r'^#[0-9a-fA-F]{6}$').hasMatch(value)) {
    throw StateError('$value is not a #rrggbb color');
  }
  return value;
}

String? _href(XmlElement element) =>
    element.getAttribute('href', namespaceUri: _xlink) ??
    element.getAttribute('href');

/// The id a `url(#id)` or `#id` reference names.
String? _id(String? reference) => RegExp(
  r'^\s*(?:url\(\s*)?#([^\s)]+)\s*\)?\s*$',
).firstMatch(reference ?? '')?[1];

final class _Shadow {
  const _Shadow({required this.dy, required this.blur, required this.opacity});

  final double dy;
  final double blur;
  final double opacity;
}

final class _Frame {
  _Frame.square(double inset, double size, double radius)
    : element =
          '<rect x="$inset" y="$inset" width="$size" height="$size" '
          'rx="$radius"/>',
      center = inset + size / 2,
      size = size;

  _Frame.circle(this.center, double radius)
    : element = '<circle cx="$center" cy="$center" r="$radius"/>',
      size = radius * 2;

  final String element;
  final double center;
  final double size;
}

/// A part of the glyph in the viewBox, drawn from [lattice] coordinates.
sealed class _Shape {
  const _Shape(this.lattice);

  final _Affine lattice;

  String get pathData;

  math.Rectangle<double> get bounds;
}

final class _Bar extends _Shape {
  _Bar(
    math.Point<double> from,
    math.Point<double> to,
    double radius,
    super.lattice,
  ) : from = lattice.apply(from),
      to = lattice.apply(to),
      radius = radius * lattice.scale;

  final math.Point<double> from;
  final math.Point<double> to;
  final double radius;

  @override
  String get pathData {
    final length = from.distanceTo(to);
    final nx = (to.y - from.y) / length * radius;
    final ny = -(to.x - from.x) / length * radius;
    String p(double x, double y) => '${_fixed(x, 2)},${_fixed(y, 2)}';
    final r = _fixed(radius, 2);
    return 'M${p(from.x + nx, from.y + ny)}L${p(to.x + nx, to.y + ny)}'
        'A$r,$r 0,0 1,${p(to.x - nx, to.y - ny)}'
        'L${p(from.x - nx, from.y - ny)}'
        'A$r,$r 0,0 1,${p(from.x + nx, from.y + ny)}Z';
  }

  @override
  math.Rectangle<double> get bounds => math.Rectangle.fromPoints(
    math.Point(
      math.min(from.x, to.x) - radius,
      math.min(from.y, to.y) - radius,
    ),
    math.Point(
      math.max(from.x, to.x) + radius,
      math.max(from.y, to.y) + radius,
    ),
  );
}

final class _Dot extends _Shape {
  _Dot(math.Point<double> center, double radius, super.lattice)
    : center = lattice.apply(center),
      radius = radius * lattice.scale;

  final math.Point<double> center;
  final double radius;

  @override
  String get pathData {
    String p(double x) => '${_fixed(x, 2)},${_fixed(center.y, 2)}';
    final r = _fixed(radius, 2);
    return 'M${p(center.x - radius)}A$r,$r 0,1 1,${p(center.x + radius)}'
        'A$r,$r 0,1 1,${p(center.x - radius)}Z';
  }

  @override
  math.Rectangle<double> get bounds => math.Rectangle(
    center.x - radius,
    center.y - radius,
    2 * radius,
    2 * radius,
  );
}

/// What one element of `#body` paints: its shapes and their gradient, both
/// in the viewBox.
typedef _Part = ({List<_Shape> shapes, _SvgGradient gradient});

Map<String, String> _inherit(Map<String, String> style, XmlElement element) {
  if (element.getAttribute('style') != null) {
    throw StateError('<${element.name}> paints through CSS');
  }
  return {
    ...style,
    for (final name in const [
      'fill',
      'stroke',
      'stroke-width',
      'stroke-linecap',
    ])
      name: ?element.getAttribute(name) ?? style[name],
  };
}

/// [svg] without comments or the whitespace between elements, and with each
/// element's attributes in name order: one drawing gives one tree whatever
/// the formatting of its file.
XmlElement _canonical(XmlElement svg) {
  void visit(XmlElement element) {
    element.children.removeWhere(
      (node) =>
          node is XmlComment ||
          node is XmlProcessing ||
          (node is XmlText && node.value.trim().isEmpty),
    );
    final attributes = [
      for (final attribute in element.attributes)
        XmlAttribute(attribute.name, attribute.value),
    ]..sort((a, b) => a.name.qualified.compareTo(b.name.qualified));
    element.attributes
      ..clear()
      ..addAll(attributes);
    element.childElements.forEach(visit);
  }

  final copy = svg.copy();
  visit(copy);
  return copy;
}

// app.svg draws in its square viewBox. The generator renders its layers by id:
// `#base` is the plate, `#plate-fill` its colors over the whole square, `#halo`
// the glyph's glow and shadow, `#body` the glyph's own colors and `#art` all of
// the glyph. Everything else it reads from the elements those layers reference.
final class _AppIcon {
  _AppIcon._(this._svg, this.size, this._ids);

  factory _AppIcon.parse(String source) =>
      _AppIcon._of(_canonical(XmlDocument.parse(source).rootElement));

  factory _AppIcon._of(XmlElement svg) {
    final viewBox = [
      for (final value in (svg.getAttribute('viewBox') ?? '').trim().split(
        RegExp(r'[\s,]+'),
      ))
        double.tryParse(value),
    ];
    if (svg.name.local == 'svg') {
      if (viewBox case [
        0.0,
        0.0,
        final double width,
        final double height,
      ] when width == height) {
        return _AppIcon._(svg, width, {
          for (final element in svg.descendantElements)
            ?element.getAttribute('id'): element,
        });
      }
    }
    throw StateError('app.svg must draw in a square viewBox from the origin');
  }

  final XmlElement _svg;
  final double size;
  final Map<String, XmlElement> _ids;

  XmlElement _node(String id) =>
      _ids[id] ?? (throw StateError('app.svg has no #$id'));

  XmlElement _referenced(String? reference) =>
      _node(_id(reference) ?? (throw StateError('$reference names nothing')));

  String get defs => _svg.childElements
      .singleWhere((element) => element.name.local == 'defs')
      .childElements
      .map((element) => element.toXmlString())
      .join();

  /// `#body`'s parts in paint order; the first is the glyph's base color.
  late final List<_Part> parts = [
    for (final part in _paint(_node('body'), _Affine.identity, const {}))
      (
        shapes: part.shapes,
        gradient:
            part.gradient ??
            (throw StateError('#body paints a part without a gradient')),
      ),
  ];

  List<({List<_Shape> shapes, _SvgGradient? gradient})> _paint(
    XmlElement node,
    _Affine outer,
    Map<String, String> style,
  ) {
    final paint = _inherit(style, node);
    final affine = outer.then(_Affine.parse(node.getAttribute('transform')));
    _SvgGradient? gradient(String? reference) =>
        reference != null && reference.trimLeft().startsWith('url(')
        ? _SvgGradient.parse(_referenced(reference)).mapped(affine)
        : null;
    return switch (node.name.local) {
      'use' => _paint(_referenced(_href(node)), affine, paint),
      'g' when node.getAttribute('mask') != null => [
        if (node.childElements.any((child) => child.name.local != 'rect'))
          throw StateError('#${node.getAttribute('id')} masks more than a fill')
        else
          (
            shapes: _shapes(
              _referenced(node.getAttribute('mask')),
              affine,
              const {},
            ),
            gradient: gradient(paint['fill']),
          ),
      ],
      'g' => [
        for (final child in node.childElements) ..._paint(child, affine, paint),
      ],
      'line' || 'circle' => [
        (
          shapes: _shapes(node, outer, style),
          gradient: gradient(
            paint[node.name.local == 'line' ? 'stroke' : 'fill'],
          ),
        ),
      ],
      _ => throw StateError('the glyph draws a <${node.name}>'),
    };
  }

  List<_Shape> _shapes(
    XmlElement node,
    _Affine outer,
    Map<String, String> style,
  ) {
    final paint = _inherit(style, node);
    final affine = outer.then(_Affine.parse(node.getAttribute('transform')));
    double number(String name) => _double(node, name);
    return switch (node.name.local) {
      'mask' || 'g' => [
        for (final child in node.childElements)
          ..._shapes(child, affine, paint),
      ],
      'line' when paint['stroke-linecap'] == 'round' => [
        _Bar(
          math.Point(number('x1'), number('y1')),
          math.Point(number('x2'), number('y2')),
          double.parse(paint['stroke-width']!) / 2,
          affine,
        ),
      ],
      'circle' => [
        _Dot(math.Point(number('cx'), number('cy')), number('r'), affine),
      ],
      _ => throw StateError('the glyph draws a <${node.name}> it cannot map'),
    };
  }

  /// The one visible light `#art` lays over the glyph through a mask that
  /// takes a blurred copy of the glyph away.
  ({List<_Shape> shapes, double blur, double opacity, String color})
  get innerLight {
    final lights = [
      for (final child in _node('art').childElements)
        if (child.getAttribute('mask') != null &&
            double.parse(child.getAttribute('opacity') ?? '1') > 0)
          child,
    ];
    if (lights.length != 1) {
      throw StateError('#art no longer lays one light over the glyph');
    }
    final light = lights.single;
    final mask = _referenced(light.getAttribute('mask')).childElements;
    final blurred = mask.singleWhere(
      (child) => child.getAttribute('filter') != null,
    );
    final blur = _referenced(blurred.getAttribute('filter')).childElements
        .singleWhere((child) => child.name.local == 'feGaussianBlur');
    return (
      shapes: [
        for (final part in _paint(
          mask.firstWhere((child) => child.getAttribute('filter') == null),
          _Affine.identity,
          const {},
        ))
          ...part.shapes,
      ],
      blur:
          _double(blur, 'stdDeviation') *
          _Affine.parse(blurred.getAttribute('transform')).scale,
      opacity: _double(light, 'opacity'),
      color: _color(light.getAttribute('fill')),
    );
  }

  Iterable<XmlElement> get _plateLayers => _node('plate-fill').childElements;

  List<({math.Rectangle<double> rect, _SvgGradient gradient})> get plate => [
    for (final rect in _plateLayers)
      (
        rect: math.Rectangle(
          double.parse(rect.getAttribute('x') ?? '0'),
          double.parse(rect.getAttribute('y') ?? '0'),
          _double(rect, 'width'),
          _double(rect, 'height'),
        ),
        gradient: _SvgGradient.parse(_referenced(rect.getAttribute('fill'))),
      ),
  ];

  _AppIcon get darkPlate {
    final dark = _AppIcon._of(_svg.copy());
    for (final rect in dark._plateLayers) {
      final gradient = dark._referenced(rect.getAttribute('fill'));
      final id = gradient.getAttribute('id')!;
      final stops = gradient.findElements('stop').toList();
      final design = _darkPlate[id];
      if (design == null || design.length != stops.length) {
        throw StateError(
          '#$id has no dark design for its ${stops.length} stops',
        );
      }
      for (final (index, (color, opacity)) in design.indexed) {
        stops[index].setAttribute('stop-color', color);
        if (opacity != null) stops[index].setAttribute('stop-opacity', opacity);
      }
    }
    return dark;
  }

  _AppIcon get darkArt {
    final svg = _svg.copy();
    for (final MapEntry(key: id, value: attributes) in _darkLights.entries) {
      final drawn = [
        for (final element in svg.descendantElements)
          if (_id(element.getAttribute('filter')) == id ||
              _id(element.getAttribute('mask')) == id)
            element,
      ];
      if (drawn.length != 1) {
        throw StateError('app.svg no longer draws one light through #$id');
      }
      attributes.forEach(drawn.single.setAttribute);
    }
    return _AppIcon._of(svg);
  }

  /// The glyph's base color, mapped back to the lattice its shapes are drawn on.
  _SvgGradient get runningGradient {
    final base = parts.first;
    final lattice = base.shapes.first.lattice;
    if (base.shapes.any((shape) => shape.lattice != lattice)) {
      throw StateError("the glyph's base shapes do not share one lattice");
    }
    return base.gradient.mapped(lattice.inverse);
  }

  math.Rectangle<double> get _glyphBounds => [
    for (final part in parts)
      for (final shape in part.shapes) shape.bounds,
  ].reduce((a, b) => a.boundingBox(b));

  double get glyphHeight => _glyphBounds.height;

  math.Point<double> get glyphCenter {
    final bounds = _glyphBounds;
    return math.Point(
      bounds.left + bounds.width / 2,
      bounds.top + bounds.height / 2,
    );
  }

  math.Rectangle<double> get _plateBounds {
    final d = _node('base').getAttribute('d')!;
    if (RegExp('[^MLCZ0-9. -]').hasMatch(d)) {
      throw StateError('#base must be drawn with absolute M, L, C and Z');
    }
    final values = [
      for (final value in RegExp(r'-?[\d.]+').allMatches(d))
        double.parse(value[0]!),
    ];
    final xs = [for (var i = 0; i < values.length; i += 2) values[i]];
    final ys = [for (var i = 1; i < values.length; i += 2) values[i]];
    return math.Rectangle.fromPoints(
      math.Point(xs.reduce(math.min), ys.reduce(math.min)),
      math.Point(xs.reduce(math.max), ys.reduce(math.max)),
    );
  }

  String get _namespaces => [
    'xmlns="http://www.w3.org/2000/svg"',
    'xmlns:xlink="$_xlink"',
    for (final attribute in _svg.attributes)
      if (attribute.name.prefix == 'xmlns' && attribute.name.local != 'xlink')
        attribute.toXmlString(),
  ].join(' ');

  String document(num width, num height, String body) =>
      '<svg $_namespaces '
      'width="$width" height="$height" viewBox="0 0 $width $height">'
      '<defs>$defs</defs>$body</svg>';

  String plateDocument(int pixels) {
    final span = _fixed(size, 4);
    return '<svg $_namespaces '
        'width="$pixels" height="$pixels" viewBox="0 0 $span $span">'
        '<defs>$defs</defs><use xlink:href="#plate-fill"/></svg>';
  }

  /// Launcher masks cut at the 66 dp safe circle, so the glow fades out
  /// before it rather than ending in an edge.
  String haloDocument(int pixels) {
    final center = glyphCenter;
    final unitsPerDp = glyphHeight / _phoneGlyphDp;
    final x = center.x - size / 2;
    final y = center.y - size / 2;
    final span = _fixed(size, 4);
    return '<svg $_namespaces '
        'width="$pixels" height="$pixels" '
        'viewBox="$x $y $span $span">'
        '<defs>$defs'
        '<radialGradient id="safe" cx="${center.x}" cy="${center.y}" '
        'r="${_safeRadiusDp * unitsPerDp}" gradientUnits="userSpaceOnUse">'
        '<stop offset="${_glowFadeDp / _safeRadiusDp}" stop-color="#fff"/>'
        '<stop offset="1" stop-color="#fff" stop-opacity="0"/>'
        '</radialGradient>'
        '<mask id="safe-circle" maskUnits="userSpaceOnUse" '
        'x="$x" y="$y" width="$span" height="$span">'
        '<rect x="$x" y="$y" width="$span" height="$span" fill="url(#safe)"/>'
        '</mask></defs>'
        '<use xlink:href="#halo" mask="url(#safe-circle)"/></svg>';
  }

  String art(double height, double centerX, double centerY) =>
      _placed('art', height, centerX, centerY);

  String bare(double size) =>
      _placed('body', size * _bareGlyphHeightShare, size / 2, size / 2);

  String _placed(String id, double height, double centerX, double centerY) {
    final k = height / glyphHeight;
    final center = glyphCenter;
    return '<use xlink:href="#$id" transform="matrix($k 0 0 $k '
        '${centerX - k * center.x} ${centerY - k * center.y})"/>';
  }

  /// [id] drawn so `#base` spans the whole [pixels] px square.
  String layer(String id, double pixels) {
    final base = _plateBounds;
    final k = pixels / base.width;
    return '<use xlink:href="#$id" '
        'transform="matrix($k 0 0 $k ${-base.left * k} ${-base.top * k})"/>';
  }

  String plateFill(double left, double top, double pixels) {
    final k = pixels / size;
    return '<use xlink:href="#plate-fill" '
        'transform="matrix($k 0 0 $k $left $top)"/>';
  }

  /// An adaptive icon as a pre-O launcher draws it: the visible 72 dp of the
  /// 108 dp layers fill [frame], which casts [shadow].
  String framed(_Frame frame, _Shadow shadow) {
    final dp = frame.size / _adaptiveVisibleDp;
    final plate = _adaptiveDp * dp;
    return '<clipPath id="frame">${frame.element}</clipPath>'
        '<filter id="drop" x="-20%" y="-20%" width="140%" height="140%">'
        '<feGaussianBlur stdDeviation="${shadow.blur}"/></filter>'
        '<g fill="#000" opacity="${shadow.opacity}" '
        'transform="translate(0 ${shadow.dy})" filter="url(#drop)">'
        '${frame.element}</g>'
        '<g clip-path="url(#frame)">'
        '${plateFill(frame.center - plate / 2, frame.center - plate / 2, plate)}'
        '${art(_phoneGlyphDp * dp, frame.center, frame.center)}</g>';
  }

  String fullBleed(double size, double glyph) =>
      '${plateFill(0, 0, size)}${art(glyph, size / 2, size / 2)}';
}

final class _Output {
  _Output(this.temp);

  final Directory temp;
  int _sequence = 0;

  Future<Uint8List> render(String svg) async {
    final input = File('${temp.path}/${_sequence++}.svg')
      ..writeAsStringSync(svg);
    final output = File('${input.path}.png');
    final result = await Process.run('rsvg-convert', [
      '-o',
      output.path,
      input.path,
    ]);
    if (result.exitCode != 0) {
      stderr.writeln(result.stderr);
      exit(result.exitCode);
    }
    return output.readAsBytesSync();
  }

  Future<void> webp(File file, String svg) async {
    final png = File('${temp.path}/${_sequence++}.png')
      ..writeAsBytesSync(await render(svg));
    final result = await Process.run('cwebp', [
      '-quiet',
      '-lossless',
      '-exact',
      '-z',
      '9',
      png.path,
      '-o',
      file.path,
    ]);
    if (result.exitCode != 0) {
      stderr.writeln(result.stderr);
      exit(result.exitCode);
    }
  }
}
