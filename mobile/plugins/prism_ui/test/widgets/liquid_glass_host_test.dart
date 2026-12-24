import 'dart:async';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:prism_ui/lens_content.dart';
import 'package:prism_ui/prism_ui.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/test_app.dart';

const _red = Color(0xFFFF0000);
const _green = Color(0xFF00FF00);
const _blue = Color(0xFF0000FF);
const _clear = LiquidGlassStyle(tint: Colors.transparent, blur: 0);

typedef _Pane = ({
  Rect pane,
  Rect slot,
  Rect place,
  double scale,
  int level,
  ui.Image atlas,
});

Widget _app(
  Widget child, {
  bool enabled = true,
  LiquidGlassQuality quality = LiquidGlassQuality.ultra,
}) => HostApp(
  home: LiquidGlassScope(
    enabled: true,
    quality: quality,
    child: LiquidGlassHost(enabled: enabled, child: child),
  ),
);

Widget _pane(Rect rect, {LiquidGlassStyle style = _clear, Widget? child}) =>
    Positioned.fromRect(
      rect: rect,
      child: LiquidGlass(style: style, child: child),
    );

LiquidGlassCapture _capture() => LiquidGlassDebug.lastCapture!;

class _HeldPane extends LeafRenderObjectWidget {
  const _HeldPane(
    this.rect,
    this.hold, {
    this.style = _clear,
    this.steadyFrost = false,
  });

  final Rect rect;
  final Rect hold;
  final LiquidGlassStyle style;
  final bool steadyFrost;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      _RenderHeldPane(rect, hold, style, steadyFrost);

  @override
  void updateRenderObject(BuildContext context, _RenderHeldPane renderObject) {
    renderObject
      ..rect = rect
      ..hold = hold
      ..style = style
      ..steadyFrost = steadyFrost
      ..markNeedsPaint();
  }
}

class _RenderHeldPane extends RenderBox {
  _RenderHeldPane(this.rect, this.hold, this.style, this.steadyFrost);

  Rect rect;
  Rect hold;
  LiquidGlassStyle style;
  bool steadyFrost;
  late final _pane = LiquidGlassPane(markNeedsPaint);

  @override
  bool get sizedByParent => true;

  @override
  bool get alwaysNeedsCompositing => true;

  @override
  Size computeDryLayout(BoxConstraints constraints) => constraints.biggest;

  @override
  void dispose() {
    _pane.dispose();
    super.dispose();
  }

  @override
  void paint(PaintingContext context, Offset offset) {
    _pane.paint(
      context,
      rect.shift(offset),
      shape: LiquidGlassCorners.circular(0),
      style: style,
      hold: hold.shift(offset),
      steadyFrost: steadyFrost,
    );
  }
}

List<Widget> _stripes() => [
  const Positioned.fill(child: ColoredBox(color: Colors.white)),
  for (var stripe = 0; stripe < 56; stripe++)
    Positioned(
      left: stripe * 14.3,
      top: stripe.isEven ? 0 : 40,
      width: 5 + stripe % 4 * 2.5,
      bottom: 0,
      child: ColoredBox(color: [_red, _green, _blue][stripe % 3]),
    ),
  for (var stripe = 0; stripe < 40; stripe++)
    Positioned(
      left: 0,
      top: stripe * 15.7,
      right: stripe.isEven ? 0 : 90,
      height: 4,
      child: const ColoredBox(color: Color(0xB3000000)),
    ),
];

// The first panes of a run ask for the shaders, which come after their frame.
Future<void> _shadersLoaded(WidgetTester tester) => tester.pump();

int _furthest(List<int> one, List<int> other) {
  expect(one.length, other.length);
  var furthest = 0;
  for (var index = 0; index < one.length; index++) {
    final apart = (one[index] - other[index]).abs();
    if (apart > furthest) {
      furthest = apart;
    }
  }
  return furthest;
}

/// The frame as the view shows it, a channel at a time.
Future<List<int>> _frame(WidgetTester tester) async {
  final layer = tester.binding.renderViews.first.debugLayer! as OffsetLayer;
  final image = (await tester.runAsync(
    () => layer.toImage(Offset.zero & tester.view.physicalSize),
  ))!;
  final bytes = (await tester.runAsync(image.toByteData))!;
  image.dispose();
  return bytes.buffer.asUint8List();
}

Future<Color> _behind(WidgetTester tester, _Pane pane, Offset point) async {
  final texel = pane.place.topLeft + (point - pane.slot.topLeft) * pane.scale;
  final bytes = (await tester.runAsync(pane.atlas.toByteData))!;
  final offset = (texel.dy.floor() * pane.atlas.width + texel.dx.floor()) * 4;
  return Color.fromARGB(
    bytes.getUint8(offset + 3),
    bytes.getUint8(offset),
    bytes.getUint8(offset + 1),
    bytes.getUint8(offset + 2),
  );
}

void main() {
  setUp(() => LiquidGlassDebug.lastCapture = null);

  testWidgets('a pane reads what lies behind it and not what it holds', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: _red)),
            _pane(
              const Rect.fromLTWH(100, 100, 200, 100),
              child: const ColoredBox(color: _blue),
            ),
          ],
        ),
      ),
    );

    final pane = _capture().panes.single;
    expect(pane.pane, const Rect.fromLTWH(100, 100, 200, 100));
    expect(pane.level, 0);
    expect(await _behind(tester, pane, const Offset(200, 150)), _red);
  });

  testWidgets('a host within a snapshot takes the panes the snapshot holds', (
    tester,
  ) async {
    final controller = SnapshotController(allowSnapshotting: true);
    addTearDown(controller.dispose);
    Widget scene({required bool inner}) => _app(
      SnapshotWidget(
        controller: controller,
        mode: SnapshotMode.permissive,
        child: LiquidGlassHost(
          enabled: inner,
          child: Stack(
            children: [
              const Positioned.fill(child: ColoredBox(color: _red)),
              _pane(const Rect.fromLTWH(100, 100, 200, 100)),
            ],
          ),
        ),
      ),
    );

    await tester.pumpWidget(scene(inner: false));
    expect(LiquidGlassDebug.heldCaptures, 0);

    controller.clear();
    await tester.pumpWidget(scene(inner: true));
    expect(LiquidGlassDebug.heldCaptures, 1);
  });

  testWidgets('a host within another leaves its panes to the outer one', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(
        LiquidGlassHost(
          enabled: true,
          child: Stack(
            children: [
              const Positioned.fill(child: ColoredBox(color: _red)),
              _pane(const Rect.fromLTWH(100, 100, 200, 100)),
            ],
          ),
        ),
      ),
    );

    final before = LiquidGlassDebug.captures;
    tester.binding.scheduleFrame();
    await tester.pump();
    expect(LiquidGlassDebug.captures - before, 1);
    expect(_capture().panes, hasLength(1));
  });

  testWidgets('a frame that leaves the backdrop as it was keeps the capture', (
    tester,
  ) async {
    Widget scene(Color behind) => _app(
      Stack(
        children: [
          Positioned.fill(child: ColoredBox(color: behind)),
          _pane(const Rect.fromLTWH(100, 100, 200, 100)),
        ],
      ),
    );

    await tester.pumpWidget(scene(_red));
    final first = _capture().panes.single.atlas;
    expect(_capture().snapshots, 1);

    tester.binding.scheduleFrame();
    await tester.pump();
    expect(_capture().snapshots, 0);
    expect(_capture().panes.single.atlas, same(first));

    await tester.pumpWidget(scene(_green));
    expect(_capture().snapshots, 1);
    final pane = _capture().panes.single;
    expect(await _behind(tester, pane, const Offset(200, 150)), _green);
  });

  testWidgets('a pane moving within its hold keeps one capture', (
    tester,
  ) async {
    const hold = Rect.fromLTWH(50, 50, 400, 300);
    Widget scene(Rect rect) => _app(
      Stack(
        children: [
          const Positioned.fill(
            child: RepaintBoundary(child: ColoredBox(color: _red)),
          ),
          Positioned.fill(child: _HeldPane(rect, hold)),
        ],
      ),
    );

    await tester.pumpWidget(scene(const Rect.fromLTWH(100, 100, 50, 50)));
    expect(_capture().snapshots, 1);
    final first = _capture().panes.single;
    expect(first.slot.contains(hold.bottomRight - const Offset(1, 1)), isTrue);

    await tester.pumpWidget(scene(const Rect.fromLTWH(200, 150, 200, 150)));
    expect(_capture().snapshots, 0);
    expect(_capture().panes.single.slot, first.slot);
    expect(_capture().panes.single.atlas, same(first.atlas));

    await tester.pumpWidget(scene(const Rect.fromLTWH(500, 500, 50, 50)));
    expect(_capture().snapshots, 1);
  });

  testWidgets('a steady pane shrinking within its hold keeps one capture', (
    tester,
  ) async {
    const rect = Rect.fromLTWH(100, 100, 200, 100);
    const frost = LiquidGlassStyle(tint: Colors.transparent, blur: 12);
    Widget scene(double scale) => _app(
      Stack(
        children: [
          const Positioned.fill(
            child: RepaintBoundary(child: ColoredBox(color: _red)),
          ),
          Positioned.fill(
            child: Transform.scale(
              scale: scale,
              alignment: Alignment.topLeft,
              origin: rect.center,
              child: const _HeldPane(
                rect,
                rect,
                style: frost,
                steadyFrost: true,
              ),
            ),
          ),
        ],
      ),
    );

    await tester.pumpWidget(scene(1.2));
    expect(_capture().snapshots, 1);
    final first = _capture().panes.single;

    for (final scale in [1.1, 1.0]) {
      await tester.pumpWidget(scene(scale));
      expect(_capture().snapshots, 0);
      expect(_capture().panes.single.atlas, same(first.atlas));
    }
  });

  testWidgets('a pane reads past a veil, which fades without a capture', (
    tester,
  ) async {
    Widget scene(Color veil) => _app(
      Stack(
        children: [
          const Positioned.fill(
            child: RepaintBoundary(child: ColoredBox(color: _red)),
          ),
          Positioned.fill(
            child: LiquidGlassVeil(color: AlwaysStoppedAnimation(veil)),
          ),
          _pane(const Rect.fromLTWH(100, 100, 200, 100)),
        ],
      ),
    );

    await tester.pumpWidget(scene(const Color(0x40000000)));
    final first = _capture().panes.single;
    expect(await _behind(tester, first, const Offset(200, 150)), _red);

    await tester.pumpWidget(scene(const Color(0x80000000)));
    expect(_capture().snapshots, 0);
    expect(_capture().panes.single.atlas, same(first.atlas));
  });

  testWidgets('a veil with content drawn over it lies in the capture', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: _red)),
            const Positioned.fill(
              child: LiquidGlassVeil(
                color: AlwaysStoppedAnimation(Color(0x80000000)),
              ),
            ),
            const Positioned(
              left: 100,
              top: 100,
              width: 100,
              height: 100,
              child: ColoredBox(color: _green),
            ),
            _pane(const Rect.fromLTWH(100, 100, 200, 100)),
          ],
        ),
      ),
    );

    final pane = _capture().panes.single;
    expect(await _behind(tester, pane, const Offset(150, 150)), _green);
    final veiled = await _behind(tester, pane, const Offset(250, 150));
    expect(veiled.r, inExclusiveRange(0.4, 0.6));
    expect(veiled.a, 1);
  });

  testWidgets('content moving by part of a capture pixel captures alike', (
    tester,
  ) async {
    Widget scene(double top) => _app(
      Stack(
        children: [
          Positioned(
            left: 120,
            top: top,
            width: 160,
            height: 13,
            child: const RepaintBoundary(child: ColoredBox(color: _red)),
          ),
          _pane(
            const Rect.fromLTWH(100, 100, 200, 40),
            style: const LiquidGlassStyle(tint: Colors.transparent, blur: 8),
          ),
        ],
      ),
    );
    Future<List<int>> slot() async {
      final pane = _capture().panes.single;
      expect(pane.scale, lessThan(1));
      final bytes = (await tester.runAsync(pane.atlas.toByteData))!;
      final place = pane.place;
      return [
        for (var y = place.top.toInt(); y < place.bottom; y++)
          ...bytes.buffer.asUint8List(
            (y * pane.atlas.width + place.left.toInt()) * 4,
            place.width.toInt() * 4,
          ),
      ];
    }

    await tester.pumpWidget(scene(104));
    final still = await slot();
    await tester.pumpWidget(scene(104.5));
    expect(_capture().snapshots, 1);
    expect(await slot(), still);
  });

  testWidgets('a pane over another reads a capture with that one drawn in', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: _red)),
            _pane(
              const Rect.fromLTWH(100, 100, 200, 100),
              style: const LiquidGlassStyle(tint: _blue, blur: 0),
            ),
            _pane(const Rect.fromLTWH(250, 150, 100, 100)),
            _pane(const Rect.fromLTWH(500, 400, 100, 100)),
          ],
        ),
      ),
    );

    final [lower, upper, apart] = _capture().panes;
    expect([lower.level, upper.level, apart.level], [0, 1, 0]);
    expect(upper.atlas, isNot(same(lower.atlas)));
    expect(apart.atlas, same(lower.atlas));
    final over = await _behind(tester, upper, const Offset(275, 175));
    expect(over.b, greaterThan(over.r));
    expect(await _behind(tester, upper, const Offset(325, 225)), _red);
  });

  testWidgets('panes in one group share a level and read past each other', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(
        LiquidGlassGroup(
          child: Stack(
            children: [
              const Positioned.fill(child: ColoredBox(color: _red)),
              _pane(
                const Rect.fromLTWH(100, 100, 200, 100),
                style: const LiquidGlassStyle(tint: _blue, blur: 0),
              ),
              _pane(const Rect.fromLTWH(250, 150, 100, 100)),
            ],
          ),
        ),
      ),
    );

    final capture = _capture();
    final [lower, upper] = capture.panes;
    expect([lower.level, upper.level], [0, 0]);
    expect(upper.atlas, same(lower.atlas));
    expect(capture.snapshots, 1);
    expect(await _behind(tester, upper, const Offset(275, 175)), _red);
  });

  testWidgets('a pane stays on its level beside one past its frost', (
    tester,
  ) async {
    const frosted = LiquidGlassStyle(tint: Colors.transparent);
    Future<int> levelBeside(double gap) async {
      await tester.pumpWidget(
        _app(
          Stack(
            children: [
              const Positioned.fill(child: ColoredBox(color: _red)),
              _pane(const Rect.fromLTWH(100, 100, 200, 100), style: frosted),
              _pane(Rect.fromLTWH(300 + gap, 100, 100, 100), style: frosted),
            ],
          ),
        ),
      );
      return _capture().panes.last.level;
    }

    expect(await levelBeside(8), 0);
    expect(await levelBeside(4), 1);
  });

  Widget bandsScene(Color changing) => _app(
    Stack(
      children: [
        Positioned(
          left: 0,
          top: 0,
          width: 400,
          height: 300,
          child: RepaintBoundary(child: ColoredBox(color: changing)),
        ),
        const Positioned(
          left: 0,
          top: 300,
          width: 400,
          height: 300,
          child: RepaintBoundary(child: ColoredBox(color: _blue)),
        ),
        _pane(const Rect.fromLTWH(100, 100, 200, 100)),
        _pane(
          const Rect.fromLTWH(100, 420, 200, 100),
          style: const LiquidGlassStyle(tint: Colors.transparent, blur: 12),
        ),
      ],
    ),
  );

  testWidgets('a level redraws only the bands whose backdrop changed', (
    tester,
  ) async {
    LiquidGlassDebug.carryBandsOverride = true;
    addTearDown(() => LiquidGlassDebug.carryBandsOverride = null);

    await tester.pumpWidget(bandsScene(_red));
    expect(_capture().snapshots, 1);
    expect(_capture().keptBands, 0);

    await tester.pumpWidget(bandsScene(_green));
    expect(_capture().snapshots, 1);
    expect(_capture().keptBands, 1);
    final [changed, kept] = _capture().panes;
    expect(await _behind(tester, changed, const Offset(200, 150)), _green);
    expect(await _behind(tester, kept, const Offset(200, 470)), _blue);
  });

  testWidgets(
    'without Impeller a level redraws every band, copying from no capture',
    (tester) async {
      await tester.pumpWidget(bandsScene(_red));
      await tester.pumpWidget(bandsScene(_green));
      expect(_capture().snapshots, 1);
      expect(_capture().keptBands, 0);
      final [changed, kept] = _capture().panes;
      expect(await _behind(tester, changed, const Offset(200, 150)), _green);
      expect(await _behind(tester, kept, const Offset(200, 470)), _blue);
    },
    skip: ui.ImageFilter.isShaderFilterSupported,
  );

  testWidgets('the standard tier frosts a hazed pane through its haze alone', (
    tester,
  ) async {
    const hazed = LiquidGlassStyle(
      tint: Colors.transparent,
      blur: 0,
      haze: 0.72,
      hazeBlur: 15.6,
    );
    Future<double> scaleAt(LiquidGlassQuality quality) async {
      await tester.pumpWidget(
        _app(
          Stack(
            children: [
              const Positioned.fill(child: ColoredBox(color: _red)),
              _pane(const Rect.fromLTWH(100, 100, 200, 100), style: hazed),
            ],
          ),
          quality: quality,
        ),
      );
      return _capture().panes.single.scale;
    }

    expect(
      await scaleAt(LiquidGlassQuality.ultra),
      tester.view.devicePixelRatio,
    );
    expect(await scaleAt(LiquidGlassQuality.standard), lessThan(1));
  });

  testWidgets('a pane under a layer of its own reads only that layer', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: _red)),
            Positioned.fill(
              child: Opacity(
                opacity: 0.5,
                child: Stack(
                  children: [
                    const Positioned(
                      left: 100,
                      top: 100,
                      width: 100,
                      height: 100,
                      child: ColoredBox(color: _green),
                    ),
                    _pane(const Rect.fromLTWH(100, 100, 200, 100)),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );

    final pane = _capture().panes.single;
    expect(await _behind(tester, pane, const Offset(150, 150)), _green);
    expect((await _behind(tester, pane, const Offset(250, 150))).a, 0);
  });

  testWidgets('a pane under a glass fade reads through it', (tester) async {
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: _red)),
            Positioned.fill(
              child: LiquidGlassFade(
                opacity: const AlwaysStoppedAnimation(0.5),
                child: Stack(
                  children: [
                    const Positioned(
                      left: 100,
                      top: 100,
                      width: 100,
                      height: 100,
                      child: ColoredBox(color: _green),
                    ),
                    _pane(const Rect.fromLTWH(100, 100, 200, 100)),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );

    final pane = _capture().panes.single;
    final faded = await _behind(tester, pane, const Offset(150, 150));
    expect(faded.r, inExclusiveRange(0, 1));
    expect(faded.g, inExclusiveRange(0, 1));
    expect(await _behind(tester, pane, const Offset(250, 150)), _red);
  });

  testWidgets('an edit menu reads the page behind it as it fades in', (
    tester,
  ) async {
    final navigator = GlobalKey<NavigatorState>();
    final selection = ValueNotifier(const Rect.fromLTWH(180, 80, 40, 20));
    addTearDown(selection.dispose);
    await tester.pumpWidget(
      HostApp(
        navigatorKey: navigator,
        builder: (context, child) => LiquidGlassScope(
          enabled: true,
          quality: LiquidGlassQuality.standard,
          child: LiquidGlassHost(enabled: true, child: child!),
        ),
        home: const ColoredBox(color: _red, child: SizedBox.expand()),
      ),
    );
    unawaited(
      navigator.currentState!.push(
        EditMenuRoute(
          barrierLabel: 'close',
          selection: selection,
          items: ValueNotifier([
            PopupMenuItem(label: 'Copy', onPressed: () {}),
          ]),
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    final pane = _capture().panes.single;
    expect(await _behind(tester, pane, pane.pane.center), _red);

    await tester.pumpAndSettle();
  });

  for (final quality in LiquidGlassQuality.values) {
    testWidgets('an edit menu keeps one capture when pressed ($quality)', (
      tester,
    ) async {
      final navigator = GlobalKey<NavigatorState>();
      final selection = ValueNotifier(const Rect.fromLTWH(180, 80, 40, 20));
      addTearDown(selection.dispose);
      await tester.pumpWidget(
        HostApp(
          navigatorKey: navigator,
          builder: (context, child) => LiquidGlassScope(
            enabled: true,
            quality: quality,
            child: LiquidGlassHost(enabled: true, child: child!),
          ),
          home: const ColoredBox(color: _red, child: SizedBox.expand()),
        ),
      );
      unawaited(
        navigator.currentState!.push(
          EditMenuRoute(
            barrierLabel: 'close',
            selection: selection,
            items: ValueNotifier([
              PopupMenuItem(label: 'Copy', onPressed: () {}),
            ]),
          ),
        ),
      );
      await tester.pump();
      var snapshots = _capture().snapshots;
      for (var frame = 0; frame < 30; frame++) {
        await tester.pump(const Duration(milliseconds: 16));
        snapshots += _capture().snapshots;
      }
      expect(snapshots, lessThanOrEqualTo(1));

      await tester.pumpAndSettle();
      final press = await tester.startGesture(
        tester.getCenter(find.text('Copy')),
      );
      double lit() =>
          tester.widget<LiquidGlass>(find.byType(LiquidGlass)).glow!.strength;
      expect(lit(), 0);
      snapshots = 0;
      for (var frame = 0; frame < 40; frame++) {
        await tester.pump(const Duration(milliseconds: 16));
        snapshots += _capture().snapshots;
      }
      expect(lit(), closeTo(0.065, 1e-6));
      await press.moveBy(const Offset(200, 200));
      for (var frame = 0; frame < 20; frame++) {
        await tester.pump(const Duration(milliseconds: 16));
        snapshots += _capture().snapshots;
      }
      await press.cancel();
      for (var frame = 0; frame < 40; frame++) {
        await tester.pump(const Duration(milliseconds: 16));
        snapshots += _capture().snapshots;
      }
      expect(snapshots, 0);
      expect(lit(), 0);

      navigator.currentState!.pop();
      await tester.pump();
      snapshots = _capture().snapshots;
      for (var frame = 0; frame < 9; frame++) {
        await tester.pump(const Duration(milliseconds: 16));
        snapshots += _capture().snapshots;
      }
      expect(snapshots, 0);

      await tester.pumpAndSettle();
    });
  }

  testWidgets('a frosted pane reads a capture that holds its blur', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: _red)),
            const Positioned(
              left: 200,
              top: 0,
              right: 0,
              bottom: 0,
              child: ColoredBox(color: _blue),
            ),
            _pane(
              const Rect.fromLTWH(100, 100, 200, 100),
              style: const LiquidGlassStyle(tint: Colors.transparent, blur: 12),
            ),
          ],
        ),
      ),
    );

    final pane = _capture().panes.single;
    expect(pane.scale, lessThan(1));
    final near = await _behind(tester, pane, const Offset(194, 150));
    expect(near.b, inExclusiveRange(0.15, 0.5));
    expect(await _behind(tester, pane, const Offset(120, 150)), _red);
  });

  testWidgets('a pane that skips the rim in its middle draws alike', (
    tester,
  ) async {
    addTearDown(() => LiquidGlassDebug.skipRimOverride = null);
    final colorScheme = ColorScheme.fromSeed(seedColor: _blue);
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            ..._stripes(),
            _pane(
              const Rect.fromLTWH(60, 40, 300, 180),
              style: LiquidGlassStyle.regular(colorScheme),
            ),
            _pane(
              const Rect.fromLTWH(380, 260, 320, 200),
              style: LiquidGlassStyle.menu(colorScheme),
            ),
            _pane(
              const Rect.fromLTWH(60, 300, 280, 120),
              style: LiquidGlassStyle.pill(colorScheme),
            ),
          ],
        ),
      ),
    );
    await _shadersLoaded(tester);

    Future<List<int>> drawn({required bool skipping}) {
      LiquidGlassDebug.skipRimOverride = skipping ? null : false;
      tester.binding.scheduleFrame();
      return tester.pump().then((_) => _frame(tester));
    }

    final throughout = await drawn(skipping: false);
    final skipped = await drawn(skipping: true);

    expect(throughout.toSet().length, greaterThan(64));
    expect(_furthest(throughout, skipped), 0);
  }, skip: !ui.ImageFilter.isShaderFilterSupported);

  testWidgets('colors parted past content drawn alone show the ground, not '
      'black', (tester) async {
    const ink = Color(0xFFC86450);
    const ground = Color(0xFFF0E8E0);
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: ground)),
            Positioned.fill(
              child: LensContent(
                rect: const Rect.fromLTWH(200, 150, 240, 120),
                textDirection: TextDirection.ltr,
                lift: 1,
                style: LiquidGlassStyle.lensContent(
                  ColorScheme.fromSeed(seedColor: _blue),
                ),
                ground: ground,
                child: Stack(
                  children: [
                    for (var bar = 0; bar < 12; bar++)
                      Positioned(
                        left: 190 + bar * 23,
                        top: 150,
                        width: 6,
                        height: 120,
                        child: const ColoredBox(color: ink),
                      ),
                    for (var bar = 0; bar < 5; bar++)
                      Positioned(
                        left: 200,
                        top: 158 + bar * 26,
                        width: 240,
                        height: 5,
                        child: const ColoredBox(color: ink),
                      ),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
    await _shadersLoaded(tester);
    tester.binding.scheduleFrame();
    await tester.pump();

    final frame = await _frame(tester);
    final inks = [ink.r, ink.g, ink.b].map((c) => (c * 255).round()).toList();
    final grounds = [
      ground.r,
      ground.g,
      ground.b,
    ].map((c) => (c * 255).round()).toList();
    var darkest = 0;
    var parted = 0.0;
    for (var pixel = 0; pixel < frame.length; pixel += 4) {
      var least = 1.0;
      var most = 0.0;
      for (var channel = 0; channel < 3; channel++) {
        final value = frame[pixel + channel];
        darkest = math.max(darkest, inks[channel] - value);
        final inked =
            (grounds[channel] - value) / (grounds[channel] - inks[channel]);
        least = math.min(least, inked);
        most = math.max(most, inked);
      }
      parted = math.max(parted, most - least);
    }

    expect(darkest, lessThanOrEqualTo(2), reason: 'darker than the ink');
    expect(parted, greaterThan(0.5), reason: 'the colors still part');
  }, skip: !ui.ImageFilter.isShaderFilterSupported);

  testWidgets('the ground shows nowhere without colors parted, nor over an '
      'opaque backdrop', (tester) async {
    final colorScheme = ColorScheme.fromSeed(seedColor: _blue);
    const rect = Rect.fromLTWH(200, 150, 240, 120);
    Future<List<int>> drawn(Color ground, {required bool alone}) async {
      final style = LiquidGlassStyle.lensContent(
        colorScheme,
      ).copyWith(ground: ground);
      await tester.pumpWidget(
        _app(
          Stack(
            children: [
              ..._stripes(),
              if (alone)
                Positioned.fill(
                  child: LensContent(
                    rect: rect,
                    textDirection: TextDirection.ltr,
                    lift: 1,
                    style: style.copyWith(dispersion: 0),
                    ground: ground,
                    child: Stack(
                      children: [
                        Positioned.fromRect(
                          rect: rect.deflate(20),
                          child: const ColoredBox(color: _red),
                        ),
                      ],
                    ),
                  ),
                )
              else
                _pane(rect, style: style),
            ],
          ),
        ),
      );
      await _shadersLoaded(tester);
      tester.binding.scheduleFrame();
      await tester.pump();
      return _frame(tester);
    }

    const black = Color(0xFF000000);
    const white = Color(0xFFFFFFFF);
    final unparted = await drawn(black, alone: true);
    expect(unparted.toSet().length, greaterThan(64));
    expect(_furthest(unparted, await drawn(white, alone: true)), 0);
    // The three samples' alphas differ in their last float bit here and there.
    final opaque = await drawn(black, alone: false);
    expect(
      _furthest(opaque, await drawn(white, alone: false)),
      lessThanOrEqualTo(1),
    );
  }, skip: !ui.ImageFilter.isShaderFilterSupported);

  test('a pane has a middle only past all its rim reaches', () {
    final colorScheme = ColorScheme.fromSeed(seedColor: _blue);
    final menu = LiquidGlassStyle.menu(colorScheme);
    const card = Rect.fromLTWH(0, 0, 270, 170);

    // Its bevel of 20 dp, then what a corner of 34 dp cuts off a rectangle.
    final inner = liquidGlassInner(card, 34, card.size, menu, shine: true);
    expect(inner.left, closeTo(24.11, 0.01));
    expect(inner.top, closeTo(24.11, 0.01));
    expect(inner.right, closeTo(245.89, 0.01));
    expect(inner.bottom, closeTo(145.89, 0.01));

    const small = Rect.fromLTWH(0, 0, 20, 20);
    expect(
      liquidGlassInner(small, 10, small.size, menu, shine: false),
      Rect.zero,
    );
    expect(
      liquidGlassInner(
        card,
        34,
        card.size,
        LiquidGlassStyle.lens(colorScheme),
        shine: false,
      ),
      Rect.zero,
    );
  });

  testWidgets('a host turned off captures nothing', (tester) async {
    await tester.pumpWidget(
      _app(
        Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: _red)),
            _pane(const Rect.fromLTWH(100, 100, 200, 100)),
          ],
        ),
        enabled: false,
      ),
    );

    expect(LiquidGlassDebug.lastCapture, isNull);
  });

  testWidgets('a pane that leaves the tree lets go of its capture', (
    tester,
  ) async {
    final held = LiquidGlassDebug.heldCaptures;
    Widget scene({required bool offstage, bool enabled = true}) => _app(
      Stack(
        children: [
          const Positioned.fill(child: ColoredBox(color: _red)),
          _pane(const Rect.fromLTWH(100, 100, 200, 100)),
          Positioned.fill(
            child: Offstage(
              offstage: offstage,
              child: Stack(
                children: [_pane(const Rect.fromLTWH(100, 300, 200, 100))],
              ),
            ),
          ),
        ],
      ),
      enabled: enabled,
    );

    await tester.pumpWidget(scene(offstage: false));
    expect(LiquidGlassDebug.heldCaptures, held + 2);

    await tester.pumpWidget(scene(offstage: true));
    expect(_capture().panes, hasLength(1));
    expect(LiquidGlassDebug.heldCaptures, held + 1);

    await tester.pumpWidget(scene(offstage: false));
    expect(LiquidGlassDebug.heldCaptures, held + 2);

    await tester.pumpWidget(scene(offstage: false, enabled: false));
    expect(LiquidGlassDebug.heldCaptures, held);
  });

  testWidgets(
    'a cache-hit frame creates no recorders, recomputes no look and expands no '
    'uniforms',
    (tester) async {
      await tester.pumpWidget(
        _app(
          Stack(
            children: [
              const Positioned.fill(child: ColoredBox(color: _red)),
              _pane(const Rect.fromLTWH(100, 100, 200, 100)),
            ],
          ),
        ),
      );
      expect(_capture().snapshots, 1);

      LiquidGlassDebug.captures = 0;
      LiquidGlassDebug.atlasRecorders = 0;
      LiquidGlassDebug.lookRecomputes = 0;
      LiquidGlassDebug.mappingExpansions = 0;
      LiquidGlassDebug.contrastBakes = 0;

      tester.binding.scheduleFrame();
      await tester.pump();

      expect(LiquidGlassDebug.captures, 1);
      expect(_capture().snapshots, 0);
      expect(LiquidGlassDebug.atlasRecorders, 0);
      expect(LiquidGlassDebug.lookRecomputes, 0);
      expect(LiquidGlassDebug.mappingExpansions, 0);
      expect(LiquidGlassDebug.contrastBakes, 0);
    },
  );

  testWidgets('a backdrop change under a fixed pane reuses its cached look', (
    tester,
  ) async {
    Widget scene(Color color) => _app(
      Stack(
        children: [
          Positioned.fill(child: ColoredBox(color: color)),
          _pane(const Rect.fromLTWH(100, 100, 200, 100)),
        ],
      ),
    );

    await tester.pumpWidget(scene(_red));
    LiquidGlassDebug.captures = 0;
    LiquidGlassDebug.lookRecomputes = 0;

    await tester.pumpWidget(scene(_green));

    expect(_capture().snapshots, 1);
    expect(LiquidGlassDebug.lookRecomputes, 0);
    expect(
      await _behind(tester, _capture().panes.single, const Offset(200, 150)),
      _green,
    );
  });

  testWidgets('a partial-hit multi-band carry skips recorders for kept bands', (
    tester,
  ) async {
    LiquidGlassDebug.carryBandsOverride = true;
    addTearDown(() => LiquidGlassDebug.carryBandsOverride = null);

    await tester.pumpWidget(bandsScene(_red));
    LiquidGlassDebug.atlasRecorders = 0;

    await tester.pumpWidget(bandsScene(_green));

    expect(_capture().keptBands, 1);
    expect(LiquidGlassDebug.atlasRecorders, 2);
  });

  testWidgets(
    'contrast pre-bake skips static hits, skips zero-contrast panes, and separates opposite backdrops',
    (tester) async {
      const style = LiquidGlassStyle(
        tint: Color(0x66000000),
        blur: 0,
        contrast: -0.6,
      );
      const noContrast = LiquidGlassStyle(tint: Color(0x66000000), blur: 0);
      Widget splitScene({required LiquidGlassStyle paneStyle}) => _app(
        Stack(
          children: [
            const Positioned(
              left: 0,
              top: 0,
              width: 400,
              height: 600,
              child: ColoredBox(color: Color(0xFF202020)),
            ),
            const Positioned(
              left: 400,
              top: 0,
              width: 400,
              height: 600,
              child: ColoredBox(color: Colors.white),
            ),
            _pane(const Rect.fromLTWH(60, 100, 200, 100), style: paneStyle),
            _pane(const Rect.fromLTWH(460, 100, 200, 100), style: paneStyle),
          ],
        ),
      );

      await tester.pumpWidget(splitScene(paneStyle: style));
      await _shadersLoaded(tester);
      await tester.pump();

      LiquidGlassDebug.contrastBakes = 0;
      tester.binding.scheduleFrame();
      await tester.pump();
      expect(LiquidGlassDebug.contrastBakes, 0);

      final withContrast = await _frame(tester);

      LiquidGlassDebug.contrastBakes = 0;
      await tester.pumpWidget(splitScene(paneStyle: noContrast));
      await tester.pump();
      expect(LiquidGlassDebug.contrastBakes, 0);

      final withoutContrast = await _frame(tester);
      final width = tester.view.physicalSize.width.toInt();
      final dpr = tester.view.devicePixelRatio;
      int redAt(List<int> px, int xDp, int yDp) =>
          px[((yDp * dpr).round() * width + (xDp * dpr).round()) * 4];
      // Left pane over dark backdrop has no clash; right pane over white reads its own texel and darkens.
      expect(
        (redAt(withContrast, 160, 150) - redAt(withoutContrast, 160, 150))
            .abs(),
        lessThanOrEqualTo(1),
      );
      expect(
        redAt(withoutContrast, 560, 150) - redAt(withContrast, 560, 150),
        greaterThan(35),
      );
    },
    skip: !ui.ImageFilter.isShaderFilterSupported,
  );

  testWidgets('moving a pane within its held atlas re-bakes its contrast texel', (
    tester,
  ) async {
    const style = LiquidGlassStyle(
      tint: Color(0x66000000),
      blur: 0,
      contrast: -0.6,
    );
    const backdrop = RepaintBoundary(
      child: Stack(
        children: [
          Positioned(
            left: 0,
            top: 0,
            width: 400,
            height: 600,
            child: ColoredBox(color: Colors.black),
          ),
          Positioned(
            left: 400,
            top: 0,
            width: 400,
            height: 600,
            child: ColoredBox(color: Colors.white),
          ),
        ],
      ),
    );
    Widget scene(double left) => _app(
      Stack(
        children: [
          backdrop,
          _HeldPane(
            Rect.fromLTWH(left, 100, 200, 100),
            const Rect.fromLTWH(0, 0, 800, 300),
            style: style,
          ),
        ],
      ),
    );

    await tester.pumpWidget(scene(60));
    await _shadersLoaded(tester);
    await tester.pump();

    LiquidGlassDebug.contrastBakes = 0;
    await tester.pumpWidget(scene(460));
    await tester.pump();

    expect(_capture().snapshots, 0);
    expect(LiquidGlassDebug.contrastBakes, 1);

    final pixels = await _frame(tester);
    final width = tester.view.physicalSize.width.toInt();
    final dpr = tester.view.devicePixelRatio;
    final r = pixels[((150 * dpr).round() * width + (560 * dpr).round()) * 4];
    // Over white, re-baked contrast thickens the dark tint well below base 0x66 (~153).
    expect(r, lessThan(115));
  }, skip: !ui.ImageFilter.isShaderFilterSupported);

  testWidgets('an active touch glow still brightens a glass pane', (
    tester,
  ) async {
    const style = LiquidGlassStyle(tint: Color(0x44000000), blur: 0);
    Widget scene(LiquidGlassGlow glow) => _app(
      Stack(
        children: [
          const Positioned.fill(child: ColoredBox(color: Color(0xFF404040))),
          Positioned.fromRect(
            rect: const Rect.fromLTWH(100, 100, 200, 100),
            child: LiquidGlass(style: style, glow: glow),
          ),
        ],
      ),
    );

    await tester.pumpWidget(scene(LiquidGlassGlow.none));
    await _shadersLoaded(tester);
    await tester.pump();
    final off = await _frame(tester);

    await tester.pumpWidget(
      scene(
        const LiquidGlassGlow(
          center: Offset(100, 50),
          strength: 0.4,
          reach: 60,
        ),
      ),
    );
    await tester.pump();
    final on = await _frame(tester);

    final width = tester.view.physicalSize.width.toInt();
    final dpr = tester.view.devicePixelRatio;
    final idx = ((150 * dpr).round() * width + (200 * dpr).round()) * 4;
    expect(on[idx] - off[idx], greaterThan(40));
  }, skip: !ui.ImageFilter.isShaderFilterSupported);
}
