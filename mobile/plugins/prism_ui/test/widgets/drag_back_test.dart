import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';
import '../helpers/host_scaffold.dart';
import '../helpers/test_app.dart';

Future<void> _dragRight(WidgetTester tester, Finder finder, double dx) {
  return tester.timedDrag(finder, Offset(dx, 0), const Duration(seconds: 1));
}

Future<void> _pumpOpener(
  WidgetTester tester,
  void Function(BuildContext context) open,
) async {
  await tester.pumpWidget(
    HostApp(
      home: HostScaffold(
        body: Builder(
          builder: (context) => TextButton(
            onPressed: () => open(context),
            child: const Text('open'),
          ),
        ),
      ),
    ),
  );
  await tester.tap(find.text('open'));
  await tester.pumpAndSettle();
}

Future<Color> _pixelAt(WidgetTester tester, Offset point) async {
  final size = tester.view.physicalSize;
  final pixel = point * tester.view.devicePixelRatio;
  final layer = tester.binding.renderViews.first.debugLayer! as OffsetLayer;
  final bytes = await tester.runAsync(() async {
    final image = await layer.toImage(Offset.zero & size);
    return image.toByteData();
  });
  final offset = (pixel.dy.floor() * size.width.toInt() + pixel.dx.floor()) * 4;
  final [r, g, b, a] = bytes!.buffer.asUint8List(offset, 4);
  return Color.fromARGB(a, r, g, b);
}

typedef _Replaceable = ({NavigatorState navigator, ModalRoute<void> route});

Future<_Replaceable> _pushOverHome(
  WidgetTester tester,
  ModalRoute<void> route,
) async {
  final navigatorKey = GlobalKey<NavigatorState>();
  await tester.pumpWidget(
    HostApp(
      navigatorKey: navigatorKey,
      home: const HostScaffold(body: Text('home')),
    ),
  );
  navigatorKey.currentState!.push(route);
  await tester.pumpAndSettle();
  return (navigator: navigatorKey.currentState!, route: route);
}

Widget _dragged(BuildContext _) =>
    const SizedBox(height: 400, child: Center(child: Text('dragged')));

Widget _draggedPage(BuildContext context) =>
    HostScaffold(body: _dragged(context));

final _replaceable =
    <String, Future<_Replaceable> Function(WidgetTester tester)>{
      'a card page': (tester) =>
          _pushOverHome(tester, CardPageRoute<void>(builder: _draggedPage)),
      'a fade page': (tester) =>
          _pushOverHome(tester, FadePageRoute<void>(builder: _draggedPage)),
      'a side sheet': (tester) =>
          _pushOverHome(tester, ModalSideSheetRoute<void>(builder: _dragged)),
      'a paged sheet page': (tester) async {
        final navigatorKey = GlobalKey<NavigatorState>();
        final route = PagedSheetRoute<void>(builder: _dragged);
        await tester.pumpWidget(
          HostApp(
            home: SheetProvider(
              type: SheetType.bottomSheet,
              child: Align(
                alignment: Alignment.bottomCenter,
                child: PagedSheet(
                  child: Navigator(
                    key: navigatorKey,
                    onGenerateInitialRoutes: (_, _) => [
                      PagedSheetRoute<void>(builder: _dragged),
                    ],
                  ),
                ),
              ),
            ),
          ),
        );
        navigatorKey.currentState!.push(route);
        await tester.pumpAndSettle();
        return (navigator: navigatorKey.currentState!, route: route);
      },
      'a zooming container': (tester) async {
        await tester.pumpWidget(
          HostApp(
            home: HostScaffold(
              body: Center(
                child: SizedBox(
                  width: 160,
                  height: 80,
                  child: OpenContainer<void>(
                    transition: OpenContainerTransition.zoom,
                    closedBuilder: (_, open) =>
                        TextButton(onPressed: open, child: const Text('tile')),
                    openBuilder: (context, _) => _draggedPage(context),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.tap(find.text('tile'));
        await tester.pumpAndSettle();
        final context = tester.element(find.text('dragged'));
        return (
          navigator: Navigator.of(context),
          route: ModalRoute.of(context)! as ModalRoute<void>,
        );
      },
    };

// Outlasts the spring back, which keeps the replaced route in the navigator.
void _replaceSlowly(NavigatorState navigator) {
  navigator.pushReplacement(
    PageRouteBuilder<void>(
      transitionDuration: const Duration(seconds: 30),
      pageBuilder: (_, _, _) => const SizedBox(),
    ),
  );
}

Future<void> _expectReplacedStays(
  WidgetTester tester,
  _Replaceable page,
  Offset rest, {
  required AnimationStatus status,
}) async {
  final (:navigator, :route) = page;
  for (var frame = 0; frame < 120; frame++) {
    await tester.pump(const Duration(milliseconds: 16));
    expect(tester.takeException(), isNull);
    expect(route.animation!.status.isForwardOrCompleted, isTrue);
  }
  expect(route.isActive, isFalse);
  expect(route.animation!.status, status);
  expect(
    tester.getCenter(find.text('dragged', skipOffstage: false).last),
    offsetMoreOrLessEquals(rest, epsilon: 0.5),
  );
  expect(navigator.userGestureInProgress, isFalse);

  navigator.pop();
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

void main() {
  for (final MapEntry(key: name, value: open) in _replaceable.entries) {
    // A zoom drags apart from its controller, and gives it back only to a
    // route that is still current.
    final replacedStatus = name == 'a zooming container'
        ? AnimationStatus.forward
        : AnimationStatus.completed;

    testWidgets('$name replaced while it springs back does not pop out', (
      tester,
    ) async {
      final page = await open(tester);
      final rest = tester.getCenter(find.text('dragged').last);
      await _dragRight(tester, find.text('dragged').last, 60);
      await tester.pump(const Duration(milliseconds: 16));
      expect(page.navigator.userGestureInProgress, isTrue);

      _replaceSlowly(page.navigator);

      await _expectReplacedStays(tester, page, rest, status: replacedStatus);
    });

    testWidgets('$name replaced while held past rest does not pop out', (
      tester,
    ) async {
      final page = await open(tester);
      final rest = tester.getCenter(find.text('dragged').last);
      final gesture = await tester.startGesture(rest);
      await gesture.moveBy(const Offset(31, 0));
      await gesture.moveBy(const Offset(-200, 0));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(page.navigator.userGestureInProgress, isTrue);

      _replaceSlowly(page.navigator);

      await _expectReplacedStays(tester, page, rest, status: replacedStatus);
      await gesture.up();
    });

    testWidgets('$name popped while it springs back still leaves', (
      tester,
    ) async {
      final page = await open(tester);
      await _dragRight(tester, find.text('dragged').last, 60);
      await tester.pump(const Duration(milliseconds: 16));

      page.navigator.pop();
      await tester.pumpAndSettle();

      expect(tester.takeException(), isNull);
      expect(page.route.isActive, isFalse);
      expect(page.route.navigator, isNull);
      expect(page.navigator.userGestureInProgress, isFalse);
    });
  }

  testWidgets('a pop that finishes at once is not sprung back over', (
    tester,
  ) async {
    final route = CardPageRoute<void>(builder: _draggedPage);
    final (:navigator, route: _) = await _pushOverHome(tester, route);
    final gesture = await tester.startGesture(const Offset(10, 300));
    await gesture.moveBy(const Offset(31, 0));
    await gesture.moveBy(const Offset(1100, 0));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 600));
    for (var i = 1; i <= 5; i++) {
      await gesture.moveBy(
        const Offset(-40, 0),
        timeStamp: Duration(milliseconds: 8 * i),
      );
    }
    await gesture.up(timeStamp: const Duration(milliseconds: 48));
    expect(navigator.userGestureInProgress, isTrue);

    navigator.pop();

    expect(route.animation!.status, AnimationStatus.dismissed);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(navigator.userGestureInProgress, isFalse);
  });

  group('controls that take a horizontal drag', () {
    var sliderValue = 0.5;

    Widget page() {
      return HostScaffold(
        body: Column(
          children: [
            const SizedBox(height: 200, child: Center(child: Text('blank'))),
            SizedBox(
              height: 80,
              child: ListView(
                scrollDirection: Axis.horizontal,
                children: [
                  for (var i = 0; i < 20; i++)
                    SizedBox(width: 120, child: Text('chip $i')),
                ],
              ),
            ),
            StatefulBuilder(
              builder: (context, setState) => Slider(
                value: sliderValue,
                onChanged: (value) => setState(() => sliderValue = value),
              ),
            ),
          ],
        ),
      );
    }

    Future<void> openPage(WidgetTester tester) {
      sliderValue = 0.5;
      return _pumpOpener(
        tester,
        (context) => Navigator.of(
          context,
        ).push(CardPageRoute<void>(builder: (_) => page())),
      );
    }

    testWidgets('absorb the drag, even at the scroll start', (tester) async {
      await openPage(tester);

      await _dragRight(tester, find.text('chip 0'), 500);
      await tester.pumpAndSettle();
      expect(find.text('blank'), findsOneWidget);

      await _dragRight(tester, find.byType(Slider), 300);
      await tester.pumpAndSettle();
      expect(find.text('blank'), findsOneWidget);
      expect(sliderValue, greaterThan(0.5));
    });

    testWidgets('leave the blank area free to drag back', (tester) async {
      await openPage(tester);

      await _dragRight(tester, find.text('blank'), 600);
      await tester.pumpAndSettle();

      expect(find.text('blank'), findsNothing);
      expect(find.text('open'), findsOneWidget);
    });
  });

  testWidgets(
    'a slow mouse drag across a text field selects instead of dragging back',
    (tester) async {
      final controller = TextEditingController(text: 'select these words');
      addTearDown(controller.dispose);
      await _pumpOpener(
        tester,
        (context) => Navigator.of(context).push(
          FadePageRoute<void>(
            builder: (_) => HostScaffold(
              body: Column(
                children: [
                  const SizedBox(
                    height: 200,
                    child: Center(child: Text('blank')),
                  ),
                  SizedBox(
                    width: 300,
                    child: TextField(controller: controller),
                  ),
                ],
              ),
            ),
          ),
        ),
      );

      final gesture = await tester.startGesture(
        tester.getCenter(find.byType(EditableText)),
        kind: PointerDeviceKind.mouse,
      );
      for (var i = 0; i < 40; i++) {
        await gesture.moveBy(const Offset(1.5, 0));
        await tester.pump();
      }
      await gesture.up();
      await tester.pumpAndSettle();

      expect(controller.selection.isCollapsed, isFalse);

      await tester.dragFrom(
        tester.getCenter(find.text('blank')),
        const Offset(600, 0),
        kind: PointerDeviceKind.mouse,
      );
      await tester.pumpAndSettle();
      expect(find.text('blank'), findsNothing);
      expect(find.text('open'), findsOneWidget);
    },
    variant: TargetPlatformVariant.desktop(),
  );

  testWidgets('an open container drags back to its closed tile', (
    tester,
  ) async {
    await tester.pumpWidget(
      HostApp(
        home: HostScaffold(
          body: Center(
            child: SizedBox(
              width: 160,
              height: 80,
              child: OpenContainer<void>(
                closedBuilder: (_, open) =>
                    TextButton(onPressed: open, child: const Text('tile')),
                openBuilder: (_, _) =>
                    const HostScaffold(body: Center(child: Text('opened'))),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('tile'));
    await tester.pumpAndSettle();

    await _dragRight(tester, find.text('opened'), 600);
    await tester.pumpAndSettle();

    expect(find.text('opened'), findsNothing);
    expect(find.text('tile'), findsOneWidget);
    expect(tester.takeException(), isNull);

    await tester.tap(find.text('tile'));
    await tester.pumpAndSettle();
    await _dragRight(tester, find.text('opened'), 600);
    for (var i = 0; i < 10; i++) {
      await tester.pump(const Duration(milliseconds: 30));
      expect(find.text('tile'), findsOneWidget);
    }
    await tester.pumpAndSettle();
    expect(find.text('opened'), findsNothing);
  });

  testWidgets('a modal side sheet drags off to close', (tester) async {
    await _pumpOpener(
      tester,
      (context) => showModalSideSheet<void>(
        context: context,
        builder: (_) =>
            const SizedBox.expand(child: Center(child: Text('side'))),
      ),
    );

    await _dragRight(tester, find.text('side'), 60);
    await tester.pumpAndSettle();
    expect(find.text('side'), findsOneWidget);

    await _dragRight(tester, find.text('side'), 220);
    await tester.pumpAndSettle();
    expect(find.text('side'), findsNothing);
  });

  testWidgets('a paged sheet drags back one page, even past its edge', (
    tester,
  ) async {
    await tester.pumpWidget(
      HostApp(
        home: SheetProvider(
          type: SheetType.bottomSheet,
          child: Align(
            alignment: Alignment.bottomCenter,
            child: PagedSheet(
              child: Navigator(
                onGenerateInitialRoutes: (_, _) => [
                  PagedSheetRoute<void>(
                    builder: (context) => SizedBox(
                      height: 300,
                      child: TextButton(
                        onPressed: () => Navigator.of(context).push(
                          PagedSheetRoute<void>(
                            builder: (_) => const SizedBox(
                              height: 400,
                              child: Center(child: Text('second')),
                            ),
                          ),
                        ),
                        child: const Text('first'),
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('first'));
    await tester.pumpAndSettle();

    await _dragRight(tester, find.text('second'), 1200);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(find.text('second'), findsNothing);
    expect(find.text('first'), findsOneWidget);

    await _dragRight(tester, find.text('first'), 600);
    await tester.pumpAndSettle();
    expect(find.text('first'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a paged sheet takes no drag back while the last one settles', (
    tester,
  ) async {
    final navigatorKey = GlobalKey<NavigatorState>();
    PagedSheetRoute<void> page(String label, double height) =>
        PagedSheetRoute<void>(
          builder: (_) => SizedBox(
            height: height,
            child: Center(child: Text(label)),
          ),
        );
    await tester.pumpWidget(
      HostApp(
        home: SheetProvider(
          type: SheetType.bottomSheet,
          child: Align(
            alignment: Alignment.bottomCenter,
            child: PagedSheet(
              child: Navigator(
                key: navigatorKey,
                onGenerateInitialRoutes: (_, _) => [page('first', 200)],
              ),
            ),
          ),
        ),
      ),
    );
    navigatorKey.currentState!.push(page('second', 300));
    await tester.pumpAndSettle();
    navigatorKey.currentState!.push(page('third', 400));
    await tester.pumpAndSettle();

    await tester.fling(find.text('third'), const Offset(300, 0), 2000);
    await tester.pump();
    await tester.flingFrom(
      tester.getCenter(find.text('second')),
      const Offset(300, 0),
      2000,
    );
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    expect(find.text('second'), findsOneWidget);
    expect(tester.getSize(find.byType(PagedSheet)).height, 300);
  });

  group('a cancelled drag back leaves the page alone', () {
    var builds = 0;
    final page = Builder(
      builder: (context) {
        builds++;
        return SizedBox(
          height: 400,
          child: Center(child: Text('page ${Theme.of(context).brightness}')),
        );
      },
    );

    Future<void> dragAndCancel(WidgetTester tester) async {
      builds = 0;
      final gesture = await tester.startGesture(
        tester.getCenter(find.textContaining('page')),
      );
      for (var i = 0; i < 5; i++) {
        await gesture.moveBy(const Offset(20, 0));
        await tester.pump(const Duration(milliseconds: 16));
      }
      await gesture.moveBy(const Offset(-100, 0));
      await gesture.up();
      await tester.pumpAndSettle();
      expect(find.textContaining('page'), findsOneWidget);
      expect(builds, 0);
    }

    testWidgets('on a pushed page', (tester) async {
      await _pumpOpener(tester, (context) {
        Navigator.of(context).push(CardPageRoute<void>(builder: (_) => page));
      });
      await dragAndCancel(tester);
    });

    testWidgets('on an open container', (tester) async {
      await tester.pumpWidget(
        HostApp(
          home: HostScaffold(
            body: Center(
              child: SizedBox(
                width: 160,
                height: 80,
                child: OpenContainer<void>(
                  closedBuilder: (_, open) =>
                      TextButton(onPressed: open, child: const Text('tile')),
                  openBuilder: (_, _) => page,
                ),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('tile'));
      await tester.pumpAndSettle();
      await dragAndCancel(tester);
    });

    testWidgets('on a paged sheet', (tester) async {
      await tester.pumpWidget(
        HostApp(
          home: SheetProvider(
            type: SheetType.bottomSheet,
            child: Align(
              alignment: Alignment.bottomCenter,
              child: PagedSheet(
                child: Navigator(
                  onGenerateInitialRoutes: (_, _) => [
                    PagedSheetRoute<void>(
                      builder: (context) => SizedBox(
                        height: 300,
                        child: TextButton(
                          onPressed: () => Navigator.of(
                            context,
                          ).push(PagedSheetRoute<void>(builder: (_) => page)),
                          child: const Text('first'),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('first'));
      await tester.pumpAndSettle();
      await dragAndCancel(tester);
    });
  });

  group('a focused field on a page', () {
    late FocusNode focus;

    setUp(() => focus = FocusNode());
    tearDown(() => focus.dispose());

    Future<void> openPage(WidgetTester tester) async {
      await _pumpOpener(
        tester,
        (context) => Navigator.of(context).push(
          CardPageRoute<void>(
            builder: (_) => HostScaffold(
              body: Column(
                children: [
                  const SizedBox(height: 200, child: Text('page')),
                  TextField(focusNode: focus),
                  TextButton(onPressed: () {}, child: const Text('button')),
                ],
              ),
            ),
          ),
        ),
      );
      focus.requestFocus();
      await tester.pump();
      expect(focus.hasFocus, isTrue);
    }

    testWidgets('keeps focus while a press slides toward the leading end', (
      tester,
    ) async {
      await openPage(tester);
      final navigator = tester.state<NavigatorState>(find.byType(Navigator));

      final gesture = await tester.startGesture(
        tester.getCenter(find.text('button')),
      );
      for (var i = 0; i < 10; i++) {
        await gesture.moveBy(const Offset(-12, 0));
        await tester.pump(const Duration(milliseconds: 16));
        expect(navigator.userGestureInProgress, isFalse);
      }
      await gesture.up();
      await tester.pumpAndSettle();

      expect(focus.hasFocus, isTrue);
      expect(find.text('page'), findsOneWidget);
    });

    testWidgets('takes focus back once a drag back settles on the page', (
      tester,
    ) async {
      await openPage(tester);

      await _dragRight(tester, find.text('button'), 100);
      await tester.pumpAndSettle();

      expect(find.text('page'), findsOneWidget);
      expect(focus.hasFocus, isTrue);
    });
  });

  group('the page under a drag back', () {
    Future<double> labelContrast(WidgetTester tester) async {
      final label = tester.getRect(find.text('below'));
      final text = await _pixelAt(tester, label.center);
      final blank = await _pixelAt(
        tester,
        label.centerRight + const Offset(20, 0),
      );
      return (text.r - blank.r).abs() +
          (text.g - blank.g).abs() +
          (text.b - blank.b).abs();
    }

    Future<void> dragBack(WidgetTester tester) async {
      final gesture = await tester.startGesture(
        tester.getCenter(find.text('top')),
      );
      await gesture.moveBy(const Offset(40, 0));
      await gesture.moveBy(const Offset(300, 0));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      final faint = await labelContrast(tester);
      final trailing = tester.getTopLeft(find.text('below')).dx;

      await gesture.moveBy(const Offset(200, 0));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(faint, greaterThan(0));
      expect(await labelContrast(tester), greaterThan(faint));

      await gesture.up();
      await tester.pumpAndSettle();
      expect(find.text('top'), findsNothing);
      expect(tester.getTopLeft(find.text('below')).dx, greaterThan(trailing));
    }

    Widget opener(BuildContext context, Route<void> Function() top) {
      return Align(
        alignment: Alignment.centerLeft,
        child: Padding(
          padding: const EdgeInsets.only(left: 200),
          child: TextButton(
            onPressed: () => Navigator.of(context).push(top()),
            child: const Text('below'),
          ),
        ),
      );
    }

    testWidgets('brightens and trails the finger as it is uncovered', (
      tester,
    ) async {
      await _pumpOpener(
        tester,
        (context) => Navigator.of(context).push(
          CardPageRoute<void>(
            builder: (context) => HostScaffold(
              body: opener(
                context,
                () => CardPageRoute<void>(
                  builder: (_) =>
                      const HostScaffold(body: Center(child: Text('top'))),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('below'));
      await tester.pumpAndSettle();

      await dragBack(tester);
    });

    testWidgets('of a paged sheet brightens and trails the finger', (
      tester,
    ) async {
      await tester.pumpWidget(
        HostApp(
          home: SheetProvider(
            type: SheetType.bottomSheet,
            child: Align(
              alignment: Alignment.bottomCenter,
              child: PagedSheet(
                child: Navigator(
                  onGenerateInitialRoutes: (_, _) => [
                    PagedSheetRoute<void>(
                      builder: (context) => SizedBox(
                        height: 400,
                        child: Center(
                          child: opener(
                            context,
                            () => PagedSheetRoute<void>(
                              builder: (_) => const SizedBox(
                                height: 400,
                                child: Center(child: Text('top')),
                              ),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('below'));
      await tester.pumpAndSettle();

      await dragBack(tester);
    });
  });

  testWidgets('a pushed page trails the finger and catches up with it', (
    tester,
  ) async {
    await _pumpOpener(
      tester,
      (context) => Navigator.of(context).push(
        CardPageRoute<void>(
          builder: (_) => const HostScaffold(
            body: Align(alignment: Alignment.topLeft, child: Text('top')),
          ),
        ),
      ),
    );

    final gesture = await tester.startGesture(const Offset(400, 300));
    await gesture.moveBy(const Offset(31, 0));
    await gesture.moveBy(const Offset(200, 0));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 16));
    expect(tester.getTopLeft(find.text('top')).dx, inExclusiveRange(0, 199));

    await tester.pump(const Duration(milliseconds: 300));
    expect(
      tester.getTopLeft(find.text('top')).dx,
      moreOrLessEquals(200, epsilon: 0.5),
    );

    await gesture.up();
    await tester.pumpAndSettle();
    expect(find.text('top'), findsOneWidget);
    expect(tester.getTopLeft(find.text('top')).dx, 0);
  });

  testWidgets('a drag toward the leading end stretches the page past rest', (
    tester,
  ) async {
    await _pumpOpener(
      tester,
      (context) => Navigator.of(context).push(
        CardPageRoute<void>(
          builder: (_) => const HostScaffold(
            body: Align(alignment: Alignment.topLeft, child: Text('top')),
          ),
        ),
      ),
    );
    final width = tester.getSize(find.byType(HostScaffold).last).width;

    final gesture = await tester.startGesture(const Offset(400, 300));
    await gesture.moveBy(const Offset(31, 0));
    await gesture.moveBy(const Offset(-200, 0));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    final reach = width / 2;
    final stretched = -(1 - 1 / (0.55 * 200 / reach + 1)) * reach;
    expect(
      tester.getTopLeft(find.text('top')).dx,
      moreOrLessEquals(stretched, epsilon: 0.5),
    );

    await gesture.up();
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(find.text('top')).dx, 0);
    expect(find.text('open'), findsNothing);
  });

  testWidgets('a flick that pops hands the page below back once the page '
      'is off the screen', (tester) async {
    await _pumpOpener(
      tester,
      (context) => Navigator.of(context).push(
        CardPageRoute<void>(
          builder: (_) => const HostScaffold(
            body: Align(alignment: Alignment.topLeft, child: Text('top')),
          ),
        ),
      ),
    );

    final gesture = await tester.startGesture(const Offset(400, 300));
    await gesture.moveBy(const Offset(31, 0));
    await tester.pump(const Duration(milliseconds: 16));
    for (var i = 1; i <= 10; i++) {
      await gesture.moveBy(
        const Offset(32, 0),
        timeStamp: Duration(milliseconds: 16 * i),
      );
      await tester.pump(const Duration(milliseconds: 16));
    }
    await gesture.up(timeStamp: const Duration(milliseconds: 176));
    // The release spring overshoots past the edge, which takes about 30
    // frames more to die out.
    for (var frame = 0; frame < 20; frame++) {
      await tester.pump(const Duration(milliseconds: 16));
    }

    expect(find.text('top', skipOffstage: false), findsNothing);
    expect(find.text('open').hitTestable(), findsOneWidget);
  });

  testWidgets('a flick from past rest pops without a jump', (tester) async {
    await _pumpOpener(
      tester,
      (context) => Navigator.of(context).push(
        CardPageRoute<void>(
          builder: (_) => const HostScaffold(
            body: Align(alignment: Alignment.topLeft, child: Text('top')),
          ),
        ),
      ),
    );

    final gesture = await tester.startGesture(const Offset(400, 300));
    await gesture.moveBy(const Offset(31, 0));
    await gesture.moveBy(const Offset(-200, 0));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));
    for (var i = 1; i <= 5; i++) {
      await gesture.moveBy(
        const Offset(20, 0),
        timeStamp: Duration(milliseconds: 8 * i),
      );
    }
    await tester.pump();
    final released = tester.getTopLeft(find.text('top')).dx;
    expect(released, lessThan(0));

    await gesture.up(timeStamp: const Duration(milliseconds: 48));
    var last = released;
    for (var frame = 0; frame < 3; frame++) {
      await tester.pump(const Duration(milliseconds: 16));
      final page = find.text('top', skipOffstage: false);
      if (page.evaluate().isEmpty) {
        break;
      }
      final dx = tester.getTopLeft(page).dx;
      expect(dx, greaterThan(last));
      last = dx;
    }

    await tester.pumpAndSettle();
    expect(find.text('top'), findsNothing);
    expect(find.text('open'), findsOneWidget);
  });

  testWidgets('a drag back snapshots the top page before it moves', (
    tester,
  ) async {
    late CardPageRoute<void> route;
    await _pumpOpener(tester, (context) {
      route = CardPageRoute<void>(
        builder: (_) => const HostScaffold(
          body: Align(alignment: Alignment.topLeft, child: Text('top')),
        ),
      );
      Navigator.of(context).push(route);
    });

    List<bool> snapshots() => [
      for (final widget in tester.widgetList<SnapshotWidget>(
        find.byType(SnapshotWidget, skipOffstage: false),
      ))
        widget.controller.allowSnapshotting,
    ];

    expect(snapshots(), [false, false]);

    final gesture = await tester.startGesture(const Offset(12, 300));
    await gesture.moveBy(const Offset(31, 0));
    await tester.pump();
    expect(route.isDragBackActive, isTrue);
    expect(route.animation!.value, 1.0);
    expect(snapshots(), [false, true]);

    await gesture.up();
    await tester.pumpAndSettle();
    expect(route.isDragBackActive, isFalse);
    expect(snapshots(), [false, false]);
  });

  for (final direction in TextDirection.values) {
    testWidgets('a covered card route clips its paint to the uncovered strip '
        '(${direction.name})', (tester) async {
      final navKey = GlobalKey<NavigatorState>();
      const size = Size(412, 892);
      tester.view.devicePixelRatio = 2;
      tester.view.physicalSize = size * 2;
      addTearDown(tester.view.reset);

      await tester.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(
            size: size,
            devicePixelRatio: 2,
            displayCornerRadii: BorderRadius.all(Radius.circular(40)),
          ),
          child: HostApp(
            navigatorKey: navKey,
            builder: (_, child) =>
                Directionality(textDirection: direction, child: child!),
            home: const HostScaffold(body: Text('home')),
          ),
        ),
      );
      navKey.currentState!.push(
        CardPageRoute<void>(
          builder: (_) => const HostScaffold(body: Text('top')),
        ),
      );
      await tester.pumpAndSettle();

      List<ClipRectLayer> narrowClips() {
        final found = <ClipRectLayer>[];
        void walk(Layer? layer) {
          if (layer == null) {
            return;
          }
          if (layer is ClipRectLayer &&
              layer.clipBehavior == Clip.hardEdge &&
              layer.clipRect != null &&
              layer.clipRect!.height == size.height &&
              layer.clipRect!.width < size.width) {
            found.add(layer);
          }
          if (layer is ContainerLayer) {
            for (
              var child = layer.firstChild;
              child != null;
              child = child.nextSibling
            ) {
              walk(child);
            }
          }
        }

        walk(tester.binding.renderViews.first.debugLayer);
        return found;
      }

      int rsuperClips() {
        var count = 0;
        void walk(Layer? layer) {
          if (layer == null) {
            return;
          }
          if (layer is ClipRSuperellipseLayer) {
            count++;
          }
          if (layer is ContainerLayer) {
            for (
              var child = layer.firstChild;
              child != null;
              child = child.nextSibling
            ) {
              walk(child);
            }
          }
        }

        walk(tester.binding.renderViews.first.debugLayer);
        return count;
      }

      final sign = direction == TextDirection.ltr ? 1.0 : -1.0;
      final startX = direction == TextDirection.ltr ? 12.0 : size.width - 12.0;
      final gesture = await tester.startGesture(Offset(startX, 300));
      await gesture.moveBy(Offset(31 * sign, 0));
      await tester.pump();
      await gesture.moveBy(Offset(20 * sign, 0));
      await tester.pump(const Duration(milliseconds: 16));

      final clips = narrowClips();
      expect(clips, hasLength(1));
      final rect = clips.single.clipRect!;
      expect(rect.width, lessThan(size.width * 0.4));
      if (direction == TextDirection.ltr) {
        expect(rect.left, 0);
      } else {
        expect(rect.right, size.width);
      }
      expect(rsuperClips(), 1);

      await gesture.up();
      await tester.pumpAndSettle();
      expect(narrowClips(), isEmpty);
    });

    testWidgets('a covered card route stays unclipped during leading overdrag '
        '(${direction.name})', (tester) async {
      final navKey = GlobalKey<NavigatorState>();
      const size = Size(412, 892);
      tester.view.devicePixelRatio = 2;
      tester.view.physicalSize = size * 2;
      addTearDown(tester.view.reset);

      await tester.pumpWidget(
        MediaQuery(
          data: const MediaQueryData(
            size: size,
            devicePixelRatio: 2,
            displayCornerRadii: BorderRadius.all(Radius.circular(40)),
          ),
          child: HostApp(
            navigatorKey: navKey,
            builder: (_, child) => ColoredBox(
              color: const Color(0xFFFF00FF),
              child: Directionality(textDirection: direction, child: child!),
            ),
            home: const HostScaffold(body: Text('home')),
          ),
        ),
      );
      navKey.currentState!.push(
        CardPageRoute<void>(
          builder: (_) => const HostScaffold(body: Text('top')),
        ),
      );
      await tester.pumpAndSettle();

      final backdrop = ColorScheme.of(
        tester.element(find.text('top')),
      ).surfaceContainerLowest;
      final expected = Color.alphaBlend(
        const Color.from(alpha: 0.1, red: 0, green: 0, blue: 0),
        backdrop,
      );

      final sign = direction == TextDirection.ltr ? 1.0 : -1.0;
      final gesture = await tester.startGesture(Offset(size.width / 2, 300));
      await gesture.moveBy(Offset(31 * sign, 0));
      await gesture.moveBy(Offset(-100 * sign, 0));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));

      final sample = await _pixelAt(
        tester,
        Offset(
          direction == TextDirection.ltr ? size.width - 10 : 10,
          size.height / 2,
        ),
      );
      expect((sample.r - expected.r).abs(), lessThan(2 / 255));
      expect((sample.g - expected.g).abs(), lessThan(2 / 255));
      expect((sample.b - expected.b).abs(), lessThan(2 / 255));

      await gesture.up();
      await tester.pumpAndSettle();
    });
  }
}
