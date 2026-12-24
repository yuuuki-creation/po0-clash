import 'dart:math' as math;

import 'package:collection/collection.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/widgets.dart';
import 'package:prism_ui/card_surface.dart';
import 'package:prism_ui/checkbox.dart';
import 'package:prism_ui/common_button.dart';
import 'package:prism_ui/divider.dart';
import 'package:prism_ui/context.dart';
import 'package:prism_ui/prism_list.dart';
import 'package:prism_ui/focus.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/inherited.dart';
import 'package:prism_ui/item_position.dart';
import 'package:prism_ui/list_text.dart';
import 'package:prism_ui/loading.dart';
import 'package:prism_ui/measure.dart';
import 'package:prism_ui/metrics.dart';
import 'package:prism_ui/models.dart';
import 'package:prism_ui/popup.dart';
import 'package:prism_ui/shape.dart';
import 'package:prism_ui/theme_data.dart';

import 'card.dart';
import 'list_row.dart';
import 'sortable.dart';

part 'list_row_separator.dart';
part 'list_sections.dart';
part 'list_selected.dart';

/// A section's title. Its actions stand bare in the accent color, as iOS sets
/// a button in a list's content, so the title sits where it does without them.
class ListHeader extends StatelessWidget {
  /// The least height of a header with a trailing note, such as a usage
  /// total, which keeps its own spacing apart from the actions'.
  static const _trailingHeight = 36.0;

  final String title;

  /// Sits under [title], and the actions center against the two together.
  final String? caption;
  final List<IconButtonData> actions;
  final Widget? trailing;
  final EdgeInsets? padding;

  const ListHeader({
    super.key,
    required this.title,
    this.caption,
    this.padding,
    this.actions = const [],
    this.trailing,
  });

  @override
  Widget build(BuildContext context) {
    final padding = this.padding ?? listHeaderPaddingOf(context);
    final header = ListTextScope.of(context).header;
    final lineHeight = MeasureScope.of(context).textHeight(header);
    final caption = this.caption;
    final grows = trailing != null;
    final overhang = caption == null && grows
        ? (_trailingHeight - lineHeight) / 2
        : 0.0;
    final titleText = Text(
      title,
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
      style: header
          .of(context, emphasized: true)
          .copyWith(color: context.colorScheme.onSurfaceVariant),
    );
    return HeaderWithActions(
      padding: EdgeInsets.fromLTRB(
        padding.left,
        _LeadSection.maybeOf(context) == true
            ? 0
            : math.max(0, padding.top - overhang),
        padding.right,
        grows
            ? math.max(listHeaderGap, padding.bottom - overhang)
            : padding.bottom,
      ),
      actions: actions,
      gap: 12,
      child: ConstrainedBox(
        constraints: BoxConstraints(minHeight: grows ? _trailingHeight : 0),
        child: Row(
          spacing: 12,
          children: [
            Expanded(
              child: caption == null
                  ? titleText
                  : Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 2,
                      children: [
                        titleText,
                        Text(caption, style: context.listCaptionStyle),
                      ],
                    ),
            ),
            ?trailing,
          ],
        ),
      ),
    );
  }
}

/// A header's [child] with its actions bare at the end, the last glyph's ink
/// on the end inset and the tap targets reaching up into the gap above but
/// never below the header, so the child sits where it does without them.
/// A toggled action shows a check that ends the mode it turned on, as iOS
/// ends an edit mode with Done, since a fill behind it would outgrow the line.
class HeaderWithActions extends StatelessWidget {
  static const _glyphSize = 22.0;
  static const _actionWidth = listRowMinHeight;
  static const _reach = (_actionWidth - _glyphSize) / 2;
  static const _actionOverhang =
      _reach + listLeadingGlyphInkInset * _glyphSize / Glyph.size;

  final EdgeInsetsGeometry padding;
  final List<IconButtonData> actions;
  final double gap;
  final Widget child;

  const HeaderWithActions({
    super.key,
    required this.padding,
    required this.actions,
    required this.gap,
    required this.child,
  });

  @override
  Widget build(BuildContext context) {
    if (actions.isEmpty) {
      return Padding(padding: this.padding, child: child);
    }
    final direction = Directionality.of(context);
    final padding = this.padding.resolve(direction);
    final row = Padding(
      padding: padding,
      child: Row(
        spacing: gap,
        children: [
          Expanded(child: child),
          SizedBox(width: _actionWidth * actions.length - _actionOverhang),
        ],
      ),
    );
    final reachTop = math.max(0.0, padding.top - _reach);
    final glyphShift = padding.top - padding.bottom - reachTop;
    final end = direction == TextDirection.rtl ? padding.left : padding.right;
    return Stack(
      clipBehavior: Clip.none,
      children: [
        row,
        PositionedDirectional(
          top: reachTop,
          bottom: 0,
          end: end - _actionOverhang,
          child: _HeaderActions(
            actions: actions,
            padding: EdgeInsets.only(
              top: math.max(0, glyphShift),
              bottom: math.max(0, -glyphShift),
            ),
          ),
        ),
      ],
    );
  }
}

class _HeaderActions extends StatelessWidget {
  const _HeaderActions({required this.actions, required this.padding});

  final List<IconButtonData> actions;
  final EdgeInsets padding;

  Widget _button(
    BuildContext context,
    IconButtonData data,
    VoidCallback? onPressed,
  ) {
    final colorScheme = context.colorScheme;
    final Widget icon;
    if (data.isLoading) {
      icon = const ActivityIndicator(size: HeaderWithActions._glyphSize);
    } else {
      icon = GlyphIcon(
        data.resolveGlyph(selectedFallback: Glyphs.check),
        fill: 0,
      );
    }
    return IconButton(
      tooltip: data.tooltip,
      isSelected: data.isSelected,
      style: ButtonStyle.from(
        foregroundColor: colorScheme.primary,
        backgroundColor: Colors.transparent,
        minimumSize: Size.zero,
        padding: padding,
        iconSize: HeaderWithActions._glyphSize,
        tapTargetSize: TapTargetSize.shrinkWrap,
        pressLook: PressLook.tint,
      ),
      onPressed: data.isLoading ? null : onPressed,
      icon: icon,
    );
  }

  @override
  Widget build(BuildContext context) {
    return ButtonTheme(
      data: ButtonTheme.of(context).copyWith(icon: const ButtonStyle()),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (final data in actions)
            SizedBox(
              width: HeaderWithActions._actionWidth,
              child: switch (data.menuItems) {
                null => _button(context, data, data.onPressed),
                final menuItems => PopupAnchor(
                  targetBuilder: (open) => _button(context, data, open),
                  popupBuilder: (_) => PopupMenu(items: menuItems()),
                ),
              },
            ),
        ],
      ),
    );
  }
}

/// A section's footnote. Its last line hangs into the gap above the next
/// section, which iOS 27 closes up after a footer: a header's line then starts
/// 16.33 dp under the footer's, where it starts [listSectionGap] under a card.
/// A [last] footer ends its list, so it has no gap below to hang into.
class ListFooter extends StatelessWidget {
  static const _top = 6.5;
  static const _nextHeaderGap = 16.33;

  final String text;
  final bool last;

  const ListFooter({super.key, required this.text, this.last = false});

  @override
  Widget build(BuildContext context) {
    final leading = context.listInsets.leading;
    final scale = 1.mAp(context);
    return _HangingBottom(
      hang: last ? 0 : (listSectionGap - _nextHeaderGap) * scale,
      child: Container(
        alignment: AlignmentDirectional.centerStart,
        padding:
            EdgeInsetsDirectional.fromSTEB(leading, _top, leading, 0) * scale,
        child: Text(text, style: context.listCaptionStyle),
      ),
    );
  }
}

class _HangingBottom extends SingleChildRenderObjectWidget {
  final double hang;

  const _HangingBottom({required this.hang, required super.child});

  @override
  _RenderHangingBottom createRenderObject(BuildContext context) =>
      _RenderHangingBottom(hang);

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderHangingBottom renderObject,
  ) {
    renderObject.hang = hang;
  }
}

class _RenderHangingBottom extends RenderProxyBox {
  _RenderHangingBottom(this._hang);

  double _hang;

  set hang(double value) {
    if (_hang == value) {
      return;
    }
    _hang = value;
    markNeedsLayout();
  }

  double _shorten(double height) => math.max(0, height - _hang);

  @override
  double computeMinIntrinsicHeight(double width) =>
      _shorten(super.computeMinIntrinsicHeight(width));

  @override
  double computeMaxIntrinsicHeight(double width) =>
      _shorten(super.computeMaxIntrinsicHeight(width));

  @override
  Size computeDryLayout(covariant BoxConstraints constraints) {
    final size = child!.getDryLayout(constraints.loosen());
    return constraints.constrain(Size(size.width, _shorten(size.height)));
  }

  @override
  void performLayout() {
    final child = this.child!
      ..layout(constraints.loosen(), parentUsesSize: true);
    size = constraints.constrain(
      Size(child.size.width, _shorten(child.size.height)),
    );
  }

  @override
  bool hitTest(BoxHitTestResult result, {required Offset position}) {
    if (!(Offset.zero & child!.size).contains(position)) {
      return false;
    }
    if (hitTestChildren(result, position: position)) {
      result.add(BoxHitTestEntry(this, position));
      return true;
    }
    return false;
  }
}

class ListSectionGap extends StatelessWidget {
  const ListSectionGap({super.key});

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      height: _LeadSection.maybeOf(context) == true
          ? 0
          : listHeaderPaddingOf(context).top,
    );
  }
}

/// A section's rows alone, for a group under a header its caller lays out.
Widget generateGroup(Iterable<Widget> items) {
  return Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      ...items.mapIndexed<Widget>(
        (index, item) => ItemPositionProvider(
          position: ItemPosition.get(index, items.length),
          child: item,
        ),
      ),
    ],
  );
}

Widget generateSection({
  String? title,
  required Iterable<Widget> items,
  List<IconButtonData> actions = const [],
  String? footer,
  bool last = false,
}) {
  return Column(
    children: [
      if (items.isNotEmpty)
        if (title != null)
          ListHeader(title: title, actions: actions)
        else
          const ListSectionGap(),
      generateGroup(items),
      if (items.isNotEmpty && footer != null)
        ListFooter(text: footer, last: last),
    ],
  );
}

/// [generateSection] as slivers that build only the rows in view.
Widget generateSliverSection<T>({
  String? title,
  required List<T> items,
  required Widget Function(T item) itemBuilder,
  Widget? trailing,
  List<IconButtonData> actions = const [],
  String? footer,
  bool last = false,
  bool addAutomaticKeepAlives = true,
}) {
  if (items.isEmpty) {
    return const SliverToBoxAdapter();
  }
  return SliverMainAxisGroup(
    slivers: [
      if (title != null)
        SliverToBoxAdapter(
          child: ListHeader(title: title, actions: actions, trailing: trailing),
        )
      else
        const SliverToBoxAdapter(child: ListSectionGap()),
      SliverPrismList(
        itemCount: items.length,
        addAutomaticKeepAlives: addAutomaticKeepAlives,
        itemBuilder: (_, index) => ItemPositionProvider(
          position: ItemPosition.get(index, items.length),
          child: itemBuilder(items[index]),
        ),
      ),
      if (footer != null)
        SliverToBoxAdapter(
          child: ListFooter(text: footer, last: last),
        ),
    ],
  );
}
