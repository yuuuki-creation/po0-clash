import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/test_app.dart';
import '../helpers/host_scaffold.dart';

class _Bleed extends StatelessWidget implements ListLeadingSpace {
  const _Bleed({super.key});

  @override
  ListLeadingFit leadingFitIn(BuildContext context) =>
      const ListLeadingFit.ink(4);

  @override
  Widget build(BuildContext context) => const SizedBox.square(dimension: 40);
}

void main() {
  Rect rowRect(WidgetTester tester, String title) =>
      tester.getRect(find.widgetWithText(DecorationListItem, title));

  testWidgets('a section without a title keeps the space a title stands in', (
    tester,
  ) async {
    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: ListView(
            padding: EdgeInsets.zero,
            children: [
              generateSection(
                items: [const DecorationListItem(title: Text('first'))],
                footer: 'note',
              ),
              generateSection(
                items: [const DecorationListItem(title: Text('second'))],
              ),
              generateSection(
                items: [const DecorationListItem(title: Text('third'))],
              ),
            ],
          ),
        ),
      ),
    );

    final context = tester.element(find.byType(ListView));
    final gap = listHeaderPaddingOf(context).top;
    expect(rowRect(tester, 'first').top, gap);
    expect(
      rowRect(tester, 'second').top,
      tester.getRect(find.byType(ListFooter)).bottom + gap,
    );
    expect(
      rowRect(tester, 'third').top,
      rowRect(tester, 'second').bottom + gap,
    );
  });

  Future<void> pumpSections(WidgetTester tester, List<Widget> children) =>
      tester.pumpWidget(
        TestApp(
          child: HostScaffold(body: SectionsView(children: children)),
        ),
      );

  Widget section(String row, {String? title}) => generateSection(
    title: title,
    items: [DecorationListItem(title: Text(row))],
  );

  testWidgets('a page starts at its first title or its untitled card', (
    tester,
  ) async {
    await pumpSections(tester, [section('titled', title: 'title')]);
    final context = tester.element(find.byType(ListView));
    final top = context.contentTopPadding;
    expect(tester.getRect(find.text('title')).top, top);

    await pumpSections(tester, [section('bare')]);

    expect(rowRect(tester, 'bare').top, top);
  });

  testWidgets('a nested column only drops its opening gap', (tester) async {
    await pumpSections(tester, [
      SectionColumn(children: [section('first'), section('second')]),
      section('third'),
    ]);
    final context = tester.element(find.byType(ListView));
    final gap = listHeaderPaddingOf(context).top;

    expect(rowRect(tester, 'first').top, context.contentTopPadding);
    expect(
      rowRect(tester, 'second').top,
      rowRect(tester, 'first').bottom + gap,
    );
    expect(
      rowRect(tester, 'third').top,
      rowRect(tester, 'second').bottom + gap,
    );
  });

  testWidgets('a banner sits directly above the opening section', (
    tester,
  ) async {
    const banner = SizedBox(height: 32);
    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: SectionsView(banner: banner, children: [section('box')]),
        ),
      ),
    );
    final top = tester.element(find.byWidget(banner)).contentTopPadding;
    expect(tester.getTopLeft(find.byWidget(banner)).dy, top);
    expect(rowRect(tester, 'box').top, top + 32);

    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: CustomScrollView(
            slivers: [
              SliverSections(
                banner: banner,
                slivers: [
                  SliverToBoxAdapter(child: section('first')),
                  SliverList.list(children: [section('next')]),
                ],
              ),
            ],
          ),
        ),
      ),
    );
    expect(rowRect(tester, 'first').top, top + 32);
    final gap = listHeaderPaddingOf(tester.element(find.byWidget(banner))).top;
    expect(rowRect(tester, 'next').top, rowRect(tester, 'first').bottom + gap);
  });

  testWidgets('sections among slivers land where a page of them does', (
    tester,
  ) async {
    await pumpSections(tester, [section('box')]);
    final box = rowRect(tester, 'box').top;

    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: CustomScrollView(
            slivers: [
              SliverSections(
                slivers: [SliverToBoxAdapter(child: section('sliver'))],
              ),
            ],
          ),
        ),
      ),
    );

    expect(rowRect(tester, 'sliver').top, box);
  });

  testWidgets('a group under its caller\'s header keeps no space of its own', (
    tester,
  ) async {
    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: Column(
            children: [
              generateGroup([const DecorationListItem(title: Text('row'))]),
            ],
          ),
        ),
      ),
    );

    expect(rowRect(tester, 'row').top, 0);
  });

  testWidgets('a grouped list item keeps the padding and alignment it is '
      'given, as one standing alone does', (tester) async {
    Widget item(String name) => ListItem(
      leading: SizedBox(key: ValueKey('$name leading'), width: 24, height: 10),
      title: Text('$name title'),
      subtitle: const Text('one\ntwo\nthree'),
      minVerticalPadding: 30,
      alignment: ListRowAlignment.top,
    );
    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: Column(
            children: [
              item('alone'),
              generateGroup([item('grouped')]),
            ],
          ),
        ),
      ),
    );

    Offset inRow(String name, Finder part) =>
        tester.getTopLeft(part) -
        tester.getTopLeft(
          find.ancestor(of: part, matching: find.byType(ListItem<dynamic>)),
        );
    for (final part in ['leading', 'title']) {
      Finder of(String name) => part == 'leading'
          ? find.byKey(ValueKey('$name leading'))
          : find.text('$name title');
      expect(inRow('grouped', of('grouped')), inRow('alone', of('alone')));
    }
  });

  testWidgets(
    'a glyph, a dot and a hung-out leading start on the inset, the title '
    'stands a gap past what each shows, and the trailing text ends at the '
    'margin',
    (tester) async {
      tester.view.physicalSize = const Size(420, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final boundary = GlobalKey();
      const dot = ValueKey('dot');
      const bleed = ValueKey('bleed');
      const glyph = ValueKey('glyph');
      const label = ValueKey('label');
      const check = ValueKey('check');
      await tester.pumpWidget(
        TestApp(
          child: HostScaffold(
            body: RepaintBoundary(
              key: boundary,
              child: SizedBox(
                width: 420,
                child: generateGroup([
                  const ListItem(
                    leading: GlyphIcon(AppGlyphs.logs, key: glyph),
                    title: Text('glyph'),
                    trailing: Text('end'),
                  ),
                  const ListItem(
                    leading: SizedBox.square(key: dot, dimension: 8),
                    title: Text('dot'),
                    trailing: Text('end'),
                  ),
                  const ListItem(
                    leading: _Bleed(key: bleed),
                    title: Text('bleed'),
                    trailing: Text('end'),
                  ),
                  const ListItem(
                    leading: LabelWell(key: label, label: 'GET'),
                    title: Text('label'),
                    trailing: Text('end'),
                  ),
                  const ListItem(
                    leading: SelectionCheck(key: check),
                    title: Text('check'),
                    trailing: Text('end'),
                  ),
                ]),
              ),
            ),
          ),
        ),
      );

      final inset = tester
          .element(find.byType(ListItem<dynamic>).first)
          .listInsets;
      expect(tester.getTopLeft(find.byKey(dot)).dx, inset.leading);
      expect(tester.getTopLeft(find.byKey(bleed)).dx, inset.leading - 4);
      double gap(Finder leading, String title, double bare) =>
          tester.getTopLeft(find.text(title)).dx -
          (tester.getTopRight(leading).dx - bare);
      final glyphBare = 2.25 * tester.getSize(find.byKey(glyph)).width / 24;
      expect(gap(find.byKey(glyph), 'glyph', glyphBare), closeTo(14, 0.001));
      expect(gap(find.byKey(dot), 'dot', 0), 16);
      expect(gap(find.byKey(bleed), 'bleed', 4), 16);
      for (final end
          in tester
              .widgetList<Text>(find.text('end'))
              .map((text) => tester.getTopRight(find.byWidget(text)).dx)) {
        expect(end, 420 - inset.trailing);
      }

      final box = tester.getRect(find.byKey(glyph));
      final image = await tester.runAsync(
        () =>
            (boundary.currentContext!.findRenderObject()!
                    as RenderRepaintBoundary)
                .toImage(),
      );
      final bytes = (await tester.runAsync(image!.toByteData))!;
      int channel(int x, int y, int c) =>
          bytes.getUint8((y * image.width + x) * 4 + c);
      final top = box.top.round();
      final bottom = box.bottom.round();
      final bare = [
        for (var c = 0; c < 3; c++) channel(box.left.round(), top, c),
      ];
      int? inkLeft;
      for (
        var x = box.left.round();
        x < box.right.round() && inkLeft == null;
        x++
      ) {
        for (var y = top; y < bottom && inkLeft == null; y++) {
          for (var c = 0; c < 3; c++) {
            if ((channel(x, y, c) - bare[c]).abs() > 60) {
              inkLeft = x;
              break;
            }
          }
        }
      }
      image.dispose();
      expect(inkLeft, isNotNull);
      expect(
        inkLeft!.toDouble(),
        closeTo(inset.leading, 1),
        reason:
            'a line glyph\'s ink starts on the inset the text of the rows '
            'below it keeps its end to',
      );
    },
  );
}
