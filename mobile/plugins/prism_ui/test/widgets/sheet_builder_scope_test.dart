import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/test_app.dart';

typedef _Open =
    Future<void> Function(BuildContext context, WidgetBuilder builder);

Future<SheetType?> _typeSeenBy(
  WidgetTester tester,
  _Open open, {
  required bool isMobile,
}) async {
  SheetType? seen;
  late BuildContext opener;
  await tester.pumpWidget(
    HostApp(
      builder: (_, child) => ViewScope(
        size: isMobile ? const Size(400, 800) : const Size(1400, 1000),
        isMobile: isMobile,
        child: child!,
      ),
      home: Builder(
        builder: (context) {
          opener = context;
          return const Text('opener');
        },
      ),
    ),
  );
  unawaited(
    open(opener, (context) {
      seen = SheetProvider.of(context)?.type;
      return const Text('opened');
    }),
  );
  await tester.pumpAndSettle();
  expect(find.text('opened'), findsOneWidget);
  return seen;
}

void main() {
  final cases = <String, (_Open, {SheetType mobile, SheetType desktop})>{
    'showSheet': (
      (context, builder) => showSheet<void>(context: context, builder: builder),
      mobile: SheetType.bottomSheet,
      desktop: SheetType.sideSheet,
    ),
    'showFormSheet': (
      (context, builder) =>
          showFormSheet<void>(context: context, builder: builder),
      mobile: SheetType.bottomSheet,
      desktop: SheetType.formSheet,
    ),
    'showExtend': (
      (context, builder) => showExtend<void>(context, builder: builder),
      mobile: SheetType.page,
      desktop: SheetType.sideSheet,
    ),
    'showSnapSheet': (
      (context, builder) => showSnapSheet<void>(
        context,
        builder: (context, _) => builder(context),
      ),
      mobile: SheetType.bottomSheet,
      desktop: SheetType.sideSheet,
    ),
    'showNestedSheet': (
      (context, builder) => showNestedSheet<void>(context, builder: builder),
      mobile: SheetType.bottomSheet,
      desktop: SheetType.sideSheet,
    ),
    'showNestedExtend': (
      (context, builder) => showNestedExtend<void>(context, builder: builder),
      mobile: SheetType.page,
      desktop: SheetType.sideSheet,
    ),
  };

  for (final MapEntry(key: name, value: (open, :mobile, :desktop))
      in cases.entries) {
    testWidgets('$name builds its content inside the sheet it opens', (
      tester,
    ) async {
      expect(await _typeSeenBy(tester, open, isMobile: true), mobile);
      await tester.pumpWidget(const SizedBox());
      expect(await _typeSeenBy(tester, open, isMobile: false), desktop);
    });
  }

  testWidgets('a page pushed over a sheet leaves the sheet\'s own pages '
      'alone and takes the route of the layout', (tester) async {
    for (final isMobile in [true, false]) {
      late BuildContext inSheet;
      late BuildContext opener;
      await tester.pumpWidget(
        HostApp(
          builder: (_, child) => ViewScope(
            size: isMobile ? const Size(400, 800) : const Size(1400, 1000),
            isMobile: isMobile,
            child: child!,
          ),
          home: Builder(
            builder: (context) {
              opener = context;
              return const Text('opener');
            },
          ),
        ),
      );
      unawaited(
        showNestedSheet<void>(
          opener,
          builder: (context) {
            inSheet = context;
            return const Text('first');
          },
        ),
      );
      await tester.pumpAndSettle();
      expect(isSheetPage(inSheet), isTrue);

      unawaited(BaseNavigator.pushOverSheet<void>(inSheet, const Text('over')));
      await tester.pumpAndSettle();
      final over = tester.element(find.text('over'));
      expect(isSheetPage(over), isFalse);
      expect(
        ModalRoute.of(over),
        isMobile ? isA<CardPageRoute<void>>() : isA<FadePageRoute<void>>(),
      );
      await tester.pumpWidget(const SizedBox());
    }
  });
}
