import 'dart:math' as math;

import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';

const _clearance = 20.0;
const _phoneHeaderGap = _clearance - 4;

const _maxTabWidth = 140.0;

class DetailTabs extends StatefulWidget {
  final List<(String label, WidgetBuilder builder)> tabs;
  final int initialIndex;

  /// Stays above the control whichever tab shows.
  final Widget? header;

  const DetailTabs({
    super.key,
    required this.tabs,
    this.initialIndex = 0,
    this.header,
  });

  /// Turns the [DetailTabs] around [context] to the tab at [index].
  static void select(BuildContext context, int index) =>
      context.findAncestorStateOfType<_DetailTabsState>()?._select(index);

  @override
  State<DetailTabs> createState() => _DetailTabsState();
}

class _DetailTabsState extends State<DetailTabs> {
  late var _index = widget.initialIndex;

  void _select(int index) => setState(() => _index = index);

  @override
  Widget build(BuildContext context) {
    final tabs = widget.tabs;
    final header = widget.header;
    if (tabs.length == 1 && header == null) {
      return tabs.single.$2(context);
    }
    final index = _index.clamp(0, tabs.length - 1);
    final margin = context.listInsets.margin;
    final compact = ViewScope.isMobileOf(context);
    final control = SegmentedControl<int>(
      segments: [
        for (final (index, (label, _)) in tabs.indexed) (index, label),
      ],
      value: index,
      onChanged: _select,
    );
    return Padding(
      padding: EdgeInsets.only(
        top: header == null
            ? math.max(context.contentTopPadding, segmentedControlOverhangY)
            : context.contentTopPadding,
      ),
      child: MediaQuery.removePadding(
        context: context,
        removeTop: true,
        child: FloatingBarScope(
          inset: 0,
          child: TopInsetScope(
            inset: _clearance,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (header != null)
                  Padding(
                    padding: EdgeInsets.fromLTRB(
                      margin,
                      0,
                      margin,
                      compact ? _phoneHeaderGap : _clearance,
                    ),
                    child: header,
                  ),
                Padding(
                  padding: EdgeInsets.symmetric(horizontal: margin),
                  child: compact
                      ? control
                      : Align(
                          alignment: AlignmentDirectional.centerStart,
                          child: ConstrainedBox(
                            constraints: BoxConstraints(
                              maxWidth: _maxTabWidth * tabs.length,
                            ),
                            child: control,
                          ),
                        ),
                ),
                Expanded(
                  child: ClipRect(
                    clipper: const _BelowClearance(),
                    child: KeyedSubtree(
                      key: ValueKey(index),
                      child: Builder(builder: tabs[index].$2),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _BelowClearance extends CustomClipper<Rect> {
  const _BelowClearance();

  @override
  Rect getClip(Size size) =>
      Rect.fromLTRB(0, _clearance, size.width, size.height);

  @override
  bool shouldReclip(_BelowClearance oldClipper) => false;
}
