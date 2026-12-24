import 'dart:math' as math;

import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/host_scaffold.dart';
import '../helpers/test_app.dart';

const _unbroken =
    'script_with_a_very_long_name_and_no_spaces_at_all_'
    'that_goes_on_and_on_well_past_any_row_width.js';
const _rowInsets = 32.0;
const _titleGap = 16.0;
const _mixed =
    '订阅扩展脚本 Auto Select 规则重写 for streaming and 海外节点 v2 '
    '用于覆写分流规则 rewriting the DNS policy for every region';

void main() {
  Future<void> pumpRow(
    WidgetTester tester, {
    required double width,
    String title = '',
    Widget? titleWidget,
    required Widget trailing,
    double textScale = 1,
  }) async {
    tester.view.physicalSize = Size(width, 600);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pumpWidget(
      TestApp(
        child: MediaQuery.withClampedTextScaling(
          minScaleFactor: textScale,
          maxScaleFactor: textScale,
          child: HostScaffold(
            body: SizedBox(
              width: width,
              child: ListRow(
                title: titleWidget ?? Text(title, key: const Key('title')),
                trailing: trailing,
              ),
            ),
          ),
        ),
      ),
    );
  }

  RenderParagraph paragraphOf(WidgetTester tester, Finder finder) =>
      tester.renderObject<RenderParagraph>(
        find.descendant(of: finder, matching: find.byType(RichText)),
      );

  for (final width in [360.0, 1280.0]) {
    for (final textScale in [1.0, 2.0]) {
      for (final (name, text) in [('unbroken', _unbroken), ('mixed', _mixed)]) {
        testWidgets('a long $name value truncates on one line beside its title '
            'at ${width.toInt()} wide, text x$textScale', (tester) async {
          await pumpRow(
            tester,
            width: width,
            textScale: textScale,
            title: 'Extend script',
            trailing: Text(text, key: const Key('value')),
          );

          expect(tester.takeException(), isNull);
          final title = tester.getRect(find.byKey(const Key('title')));
          final value = tester.getRect(find.byKey(const Key('value')));
          final titleText = paragraphOf(tester, find.byKey(const Key('title')));
          final valueText = paragraphOf(tester, find.byKey(const Key('value')));
          expect(
            title.width,
            math.min(
              titleText.getMaxIntrinsicWidth(double.infinity),
              (width - _rowInsets - _titleGap) / 2,
            ),
          );
          expect(value.left, greaterThan(title.right));
          expect(value.right, lessThanOrEqualTo(width));
          expect(valueText.didExceedMaxLines, isTrue);
          expect(
            value.height,
            valueText.getMaxIntrinsicHeight(double.infinity),
          );
        });
      }
    }
  }

  testWidgets('a long title and a long value split the row in half', (
    tester,
  ) async {
    await pumpRow(
      tester,
      width: 360,
      title: _mixed,
      trailing: const Text(_unbroken, key: Key('value')),
    );

    expect(tester.takeException(), isNull);
    final title = tester.getRect(find.byKey(const Key('title')));
    final value = tester.getRect(find.byKey(const Key('value')));
    expect(title.width, greaterThan(100));
    expect(value.width, closeTo(title.width, 1));
    expect(value.left, greaterThan(title.right));
  });

  testWidgets(
    'a title that fills its width under a LayoutBuilder leaves a long value half',
    (tester) async {
      await pumpRow(
        tester,
        width: 360,
        titleWidget: Center(
          key: const Key('title'),
          child: LayoutBuilder(builder: (_, _) => const Text('Rule')),
        ),
        trailing: const Text(_unbroken, key: Key('value')),
      );

      expect(tester.takeException(), isNull);
      expect(
        tester.getSize(find.byKey(const Key('value'))).width,
        (360 - _rowInsets - _titleGap) / 2,
      );
    },
  );

  testWidgets('a long value that eases to its width settles', (tester) async {
    await pumpRow(
      tester,
      width: 360,
      title: 'Extend script',
      trailing: const AnimatedSize(
        duration: Duration(milliseconds: 200),
        child: Text(_unbroken, key: Key('value')),
      ),
    );

    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(
      paragraphOf(tester, find.byKey(const Key('value'))).didExceedMaxLines,
      isTrue,
    );
  });

  testWidgets('a value that fits keeps its width', (tester) async {
    await pumpRow(
      tester,
      width: 360,
      title: 'Extend script',
      trailing: const Text('None', key: Key('value')),
    );

    final value = paragraphOf(tester, find.byKey(const Key('value')));
    expect(value.didExceedMaxLines, isFalse);
    expect(
      tester.getSize(find.byKey(const Key('value'))).width,
      value.getMaxIntrinsicWidth(double.infinity),
    );
  });

  testWidgets('a side taller than its text stands the row as tall, laid out '
      'and measured', (tester) async {
    await pumpRow(
      tester,
      width: 360,
      title: 'Flags',
      trailing: const SizedBox(key: Key('value'), width: 40, height: 56),
    );

    final row = find.byType(ListRow);
    expect(tester.getSize(row).height, 56);
    expect(
      tester.getTopLeft(find.byKey(const Key('value'))).dy,
      tester.getTopLeft(row).dy,
    );
    expect(tester.renderObject<RenderBox>(row).getMinIntrinsicHeight(360), 56);
  });

  testWidgets('a row measures as tall as it lays out when a value narrows '
      'the title it wraps', (tester) async {
    await pumpRow(
      tester,
      width: 360,
      title: _mixed,
      trailing: const Text('Auto Select', key: Key('value')),
    );

    final row = find.byType(ListRow);
    final height = tester.getSize(row).height;
    expect(
      tester.getSize(find.byKey(const Key('title'))).width,
      lessThan(360 - _rowInsets - 100),
    );
    expect(
      tester.renderObject<RenderBox>(row).getMinIntrinsicHeight(360),
      height,
    );
  });

  testWidgets('a list item fills a bounded height and adds no builder to '
      'its row', (tester) async {
    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: Column(
            children: [
              SizedBox(
                height: 120,
                child: DecorationListItem(
                  title: const Text('bounded'),
                  onPressed: () {},
                ),
              ),
              DecorationListItem(title: const Text('free'), onPressed: () {}),
            ],
          ),
        ),
      ),
    );

    expect(tester.getSize(find.widgetWithText(ListRow, 'bounded')).height, 120);
    expect(
      tester.getSize(find.widgetWithText(ListRow, 'free')).height,
      tester.getSize(find.widgetWithText(DecorationListItem, 'free')).height,
    );
    expect(
      find.descendant(
        of: find.byType(DecorationListItem),
        matching: find.byWidgetPredicate(
          (widget) =>
              widget is Builder ||
              widget is LayoutBuilder ||
              widget.runtimeType.toString() == '_MergedButtonTheme',
        ),
      ),
      findsNothing,
    );
  });

  group('a leading glyph', () {
    Future<void> pumpGlyphRow(
      WidgetTester tester, {
      Widget leading = const GlyphIcon(Glyphs.check, key: Key('glyph')),
      GlyphTone Function(Glyph glyph)? toneOf,
      double? iconSize,
      bool useItemIcon = false,
    }) async {
      tester.view.physicalSize = const Size(420, 600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(const SizedBox.shrink());
      Widget row = SizedBox(
        width: 420,
        child: ListRow(
          padding: EdgeInsets.zero,
          leading: leading,
          useItemIcon: useItemIcon,
          title: const Text('title', key: Key('title')),
        ),
      );
      if (iconSize != null) {
        row = IconTheme(
          data: IconThemeData(size: iconSize, color: const Color(0xFF000000)),
          child: row,
        );
      }
      await tester.pumpWidget(
        TestApp(
          child: HostScaffold(
            body: ListLeadingStyle(toneOf: toneOf, child: row),
          ),
        ),
      );
    }

    for (final size in [20.0, 24.0, 28.0]) {
      testWidgets('draws its ink on the inset and sets the title a gap past '
          'its ink at $size', (tester) async {
        await pumpGlyphRow(tester, iconSize: size);
        final box = tester.getRect(find.byKey(const Key('glyph')));
        final bare = listLeadingGlyphInkInset * size / Glyph.size;
        expect(box.left, -bare);
        expect(box.size, Size.square(size));
        expect(
          tester.getTopLeft(find.byKey(const Key('title'))).dx -
              (box.right - bare),
          closeTo(_titleGap, 0.001),
        );
      });
    }

    testWidgets('only a plain item glyph takes the line size and gap', (
      tester,
    ) async {
      const plain = GlyphIcon(Glyphs.check, key: Key('glyph'));
      for (final custom in const [
        GlyphIcon(Glyphs.check, size: 22),
        GlyphIcon(Glyphs.check, fill: 1),
        GlyphIcon(Glyphs.check, color: Color(0xFF000000)),
        SizedBox.square(dimension: 24),
      ]) {
        await pumpGlyphRow(tester, leading: custom, useItemIcon: true);
        final context = tester.element(find.byWidget(custom));
        final gap =
            tester.getTopLeft(find.text('title')).dx -
            tester.getTopRight(find.byWidget(custom)).dx +
            listLeadingFitOf(custom, context).ink;
        expect(gap, 16);
      }
      await pumpGlyphRow(tester, leading: plain, useItemIcon: true);
      final box = tester.getRect(find.byKey(plain.key!));
      expect(box.size, const Size.square(22));
      expect(
        tester.getTopLeft(find.text('title')).dx - box.right + 2.25 * 22 / 24,
        14,
      );
    });

    testWidgets('stays a line icon without a style', (tester) async {
      await pumpGlyphRow(tester);
      expect(find.byType(GlyphBadge), findsNothing);
      expect(find.byKey(const Key('glyph')), findsOneWidget);
    });

    testWidgets('becomes a badge in the tone its style gives it, and the '
        'title sits a badge gap past the plate', (tester) async {
      await pumpGlyphRow(tester, toneOf: (_) => GlyphTone.data);
      final badge = find.byType(GlyphBadge);
      expect(badge, findsOneWidget);
      expect(tester.getSize(badge), const Size.square(listBadgeSize));
      expect(tester.getTopLeft(badge).dx, 0);
      expect(
        tester.getTopLeft(find.byKey(const Key('title'))).dx,
        listBadgeSize + listBadgeTitleGap,
      );
      final scheme = tester.element(badge).colorScheme;
      final decoration =
          tester
                  .widget<DecoratedBox>(
                    find.descendant(
                      of: badge,
                      matching: find.byType(DecoratedBox),
                    ),
                  )
                  .decoration
              as ShapeDecoration;
      expect(decoration.color, scheme.glyphFills.of(GlyphTone.data).$1);
    });

    testWidgets('takes its plate and glyph colors from the theme by tone', (
      tester,
    ) async {
      for (final tone in GlyphTone.values) {
        await pumpGlyphRow(tester, toneOf: (_) => tone);
        final badge = find.byType(GlyphBadge);
        final scheme = tester.element(badge).colorScheme;
        final (plate, glyph) = scheme.glyphFills.of(tone);
        final decoration =
            tester
                    .widget<DecoratedBox>(
                      find.descendant(
                        of: badge,
                        matching: find.byType(DecoratedBox),
                      ),
                    )
                    .decoration
                as ShapeDecoration;
        expect(decoration.color, plate, reason: '$tone plate');
        expect(
          tester
              .widget<GlyphIcon>(
                find.descendant(of: badge, matching: find.byType(GlyphIcon)),
              )
              .color,
          glyph,
          reason: '$tone glyph',
        );
      }
    });

    testWidgets('keeps a colored glyph and a non-glyph leading as they '
        'are under a style', (tester) async {
      await pumpGlyphRow(
        tester,
        leading: const GlyphIcon(
          Glyphs.check,
          key: Key('glyph'),
          color: Color(0xFFFF0000),
        ),
        toneOf: (_) => GlyphTone.connection,
      );
      expect(find.byType(GlyphBadge), findsNothing);
      await pumpGlyphRow(
        tester,
        leading: const SizedBox.square(dimension: 8),
        toneOf: (_) => GlyphTone.connection,
      );
      expect(find.byType(GlyphBadge), findsNothing);
    });
  });

  group('a leading that declares its space', () {
    Future<void> pumpLeading(WidgetTester tester, Widget leading) async {
      tester.view.physicalSize = const Size(420, 600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pumpWidget(
        TestApp(
          child: HostScaffold(
            body: SizedBox(
              width: 420,
              child: ListRow(
                padding: EdgeInsets.zero,
                leading: leading,
                title: const Text('title', key: Key('title')),
              ),
            ),
          ),
        ),
      );
    }

    testWidgets('sets the title its own gap past its visible edge, whatever '
        'it is', (tester) async {
      await pumpLeading(
        tester,
        const _Declared(width: 30, fit: ListLeadingFit.ink(3)),
      );
      expect(tester.getTopLeft(find.byKey(const Key('declared'))).dx, -3);
      expect(
        tester.getTopLeft(find.byKey(const Key('title'))).dx,
        30 - 6 + listLeadingTitleGap,
      );
      await pumpLeading(
        tester,
        const _Declared(width: 30, fit: ListLeadingFit.badge()),
      );
      expect(
        tester.getTopLeft(find.byKey(const Key('title'))).dx,
        30 + listBadgeTitleGap,
      );
    });

    for (final width in [8.0, 16.0, 24.0, 40.0, 48.0]) {
      testWidgets('a leading that declares nothing stands $width wide and '
          'sets the title a default gap past its edge', (tester) async {
        await pumpLeading(tester, SizedBox.square(dimension: width));
        expect(
          tester.getTopLeft(find.byKey(const Key('title'))).dx,
          width + listLeadingTitleGap,
        );
      });
    }

    testWidgets('a selection mark, shown or not, stands its title a default '
        'gap past what it shows', (tester) async {
      for (final visible in [true, false]) {
        await pumpLeading(tester, SelectionCheck(visible: visible));
        const bare =
            listLeadingGlyphInkInset * SelectionCheck.size / Glyph.size;
        expect(
          tester.getTopLeft(find.byKey(const Key('title'))).dx,
          SelectionCheck.size - 2 * bare + listLeadingTitleGap,
        );
      }
    });
  });
}

class _Declared extends StatelessWidget implements ListLeadingSpace {
  const _Declared({required this.width, required this.fit});

  final double width;
  final ListLeadingFit fit;

  @override
  ListLeadingFit leadingFitIn(BuildContext context) => fit;

  @override
  Widget build(BuildContext context) =>
      SizedBox(key: const Key('declared'), width: width, height: 20);
}
