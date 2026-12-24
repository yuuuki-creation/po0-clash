import 'package:code_forge/code_forge.dart' show FindController;
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

const _findButtonSize = TonalButtonSize.bar;
const double editorFindRowGap = 8;
const double _findInlineMinWidth = 440;
const _findPanelPadding = EdgeInsets.symmetric(horizontal: 16, vertical: 8);

class FindPanel extends StatelessWidget implements PreferredSizeWidget {
  final FindController controller;
  final bool readOnly;
  final double topInset;

  const FindPanel({
    super.key,
    required this.controller,
    required this.readOnly,
    this.topInset = 0,
  });

  bool get _showReplace => controller.isReplaceMode && !readOnly;

  double get height {
    final rows = _showReplace ? 2 : 1;
    return _findButtonSize.button * rows +
        editorFindRowGap * (rows - 1) +
        _findPanelPadding.vertical;
  }

  @override
  Size get preferredSize => Size(double.infinity, height + topInset);

  @override
  Widget build(BuildContext context) {
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.enter, shift: true):
            controller.previous,
        const SingleActivator(LogicalKeyboardKey.numpadEnter, shift: true):
            controller.previous,
      },
      child: Container(
        margin: EdgeInsets.only(top: topInset),
        padding: _findPanelPadding,
        color: context.surfaceLevel.colorOf(context.colorScheme),
        child: GooSurface(
          color: context.raisedSurfaceLevel.colorOf(context.colorScheme),
          child: LayoutBuilder(builder: _buildRows),
        ),
      ),
    );
  }

  // A table, so the replace field lines up with the find field above it
  // whatever width the localized replace labels take. Too narrow for the
  // buttons beside the field, they move under it.
  Widget _buildRows(BuildContext context, BoxConstraints constraints) {
    final appLocalizations = context.appLocalizations;
    final hasMatches = controller.matchCount > 0;
    final findInput = _buildFindInput(context);
    final controls = Row(
      children: [
        TonalButtonGroup(
          size: _findButtonSize,
          children: [
            IconButton(
              tooltip: appLocalizations.previousMatch,
              onPressed: hasMatches ? controller.previous : null,
              icon: const GlyphIcon(AppGlyphs.chevronUp),
            ),
            IconButton(
              tooltip: appLocalizations.nextMatch,
              onPressed: hasMatches ? controller.next : null,
              icon: const GlyphIcon(AppGlyphs.chevronDown),
            ),
          ],
        ),
        if (!readOnly) ...[
          const SizedBox(width: 8),
          _FindBarButton(
            glyph: AppGlyphs.swap,
            tooltip: appLocalizations.replace,
            selected: _showReplace,
            onPressed: controller.toggleReplaceMode,
          ),
        ],
        const Spacer(),
        const SizedBox(width: 8),
        _FindBarButton(
          glyph: AppGlyphs.close,
          tooltip: appLocalizations.close,
          onPressed: controller.hide,
        ),
      ],
    );
    final replaceActions = TonalButtonGroup(
      size: _findButtonSize,
      children: [
        FilledButton(
          onPressed: hasMatches ? controller.replace : null,
          child: Text(appLocalizations.replace),
        ),
        FilledButton(
          onPressed: hasMatches ? controller.replaceAll : null,
          child: Text(appLocalizations.replaceAll),
        ),
      ],
    );
    final inlineMinWidth = MediaQuery.textScalerOf(
      context,
    ).scale(_findInlineMinWidth);
    if (constraints.maxWidth < inlineMinWidth) {
      return Column(
        mainAxisSize: MainAxisSize.min,
        spacing: editorFindRowGap,
        children: [
          findInput,
          controls,
          if (_showReplace)
            Row(
              spacing: 8,
              children: [
                Expanded(child: _buildReplaceInput(context)),
                replaceActions,
              ],
            ),
        ],
      );
    }
    return Table(
      columnWidths: const {0: FlexColumnWidth(), 1: IntrinsicColumnWidth()},
      defaultVerticalAlignment: TableCellVerticalAlignment.middle,
      children: [
        TableRow(
          children: [
            findInput,
            Padding(
              padding: const EdgeInsetsDirectional.only(start: 8),
              child: controls,
            ),
          ],
        ),
        if (_showReplace)
          TableRow(
            children: [
              Padding(
                padding: const EdgeInsets.only(top: editorFindRowGap),
                child: _buildReplaceInput(context),
              ),
              Padding(
                padding: const EdgeInsetsDirectional.only(
                  start: 8,
                  top: editorFindRowGap,
                ),
                child: Align(
                  alignment: AlignmentDirectional.centerEnd,
                  child: replaceActions,
                ),
              ),
            ],
          ),
      ],
    );
  }

  Widget _buildFindInput(BuildContext context) {
    final String? result;
    if (controller.findInputController.text.isEmpty) {
      result = null;
    } else if (controller.matchCount == 0) {
      result = context.appLocalizations.none;
    } else {
      result = '${controller.currentMatchIndex + 1}/${controller.matchCount}';
    }
    return _FindField(
      glyph: AppGlyphs.search,
      hintText: context.appLocalizations.search,
      controller: controller.findInputController,
      focusNode: controller.findInputFocusNode,
      onSubmitted: () {
        controller.next();
        controller.findInputFocusNode.requestFocus();
      },
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (result != null)
            Padding(
              padding: const EdgeInsetsDirectional.only(end: 4),
              child: Text(
                result,
                style: AppTextStyle.subheadline
                    .of(context)
                    .copyWith(
                      color: context.colorScheme.onSurfaceVariant,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
              ),
            ),
          _FindOptionToggle(
            glyph: AppGlyphs.matchCase,
            tooltip: context.appLocalizations.matchCase,
            selected: controller.caseSensitive,
            onPressed: controller.toggleCaseSensitive,
          ),
          const SizedBox(width: 2),
          _FindOptionToggle(
            glyph: AppGlyphs.regex,
            tooltip: context.appLocalizations.regex,
            selected: controller.isRegex,
            onPressed: controller.toggleRegex,
          ),
        ],
      ),
    );
  }

  Widget _buildReplaceInput(BuildContext context) {
    return _FindField(
      glyph: AppGlyphs.swap,
      hintText: context.appLocalizations.replace,
      controller: controller.replaceInputController,
      focusNode: controller.replaceInputFocusNode,
      keyboardHelps: false,
      onSubmitted: () {
        if (controller.matchCount == 0) {
          return;
        }
        controller.replace();
        controller.replaceInputFocusNode.requestFocus();
      },
    );
  }
}

/// A search field among the bar's buttons, on the surface they share.
class _FindField extends StatelessWidget {
  const _FindField({
    required this.glyph,
    required this.hintText,
    required this.controller,
    required this.focusNode,
    required this.onSubmitted,
    this.trailing,
    this.keyboardHelps = true,
  });

  final Glyph glyph;
  final String hintText;
  final TextEditingController controller;
  final FocusNode focusNode;
  final VoidCallback onSubmitted;
  final Widget? trailing;
  final bool keyboardHelps;

  @override
  Widget build(BuildContext context) {
    return ElasticPress(
      child: GooPane(
        child: SearchField(
          height: _findButtonSize.button,
          glyph: glyph,
          hintText: hintText,
          controller: controller,
          focusNode: focusNode,
          onSubmitted: onSubmitted,
          trailing: trailing,
          autocorrect: keyboardHelps,
          enableIMEPersonalizedLearning: keyboardHelps,
        ),
      ),
    );
  }
}

class _FindOptionToggle extends StatelessWidget {
  const _FindOptionToggle({
    required this.glyph,
    required this.tooltip,
    required this.selected,
    required this.onPressed,
  });

  final Glyph glyph;
  final String tooltip;
  final bool selected;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    return ElasticPress(
      child: IconButton(
        tooltip: tooltip,
        isSelected: selected,
        onPressed: onPressed,
        style: ButtonStyle.from(
          backgroundColor: selected ? colorScheme.primary : null,
          foregroundColor: selected
              ? colorScheme.onPrimary
              : colorScheme.onSurfaceVariant,
          fixedSize: Size.square(TonalButtonSize.compact.button),
          minimumSize: Size.square(TonalButtonSize.compact.button),
          padding: EdgeInsets.zero,
          iconSize: TonalButtonSize.compact.icon,
          tapTargetSize: TapTargetSize.shrinkWrap,
          pressLook: PressLook.none,
          ringStandsOff: selected,
        ),
        icon: AnimatedGlyph(glyph: glyph, filled: selected),
      ),
    );
  }
}

class _FindBarButton extends StatelessWidget {
  const _FindBarButton({
    required this.glyph,
    required this.tooltip,
    required this.onPressed,
    this.selected = false,
  });

  final Glyph glyph;
  final String tooltip;
  final VoidCallback onPressed;
  final bool selected;

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    return TonalButtonTheme(
      size: _findButtonSize,
      child: ElasticPress(
        child: IconButton(
          tooltip: tooltip,
          isSelected: selected,
          onPressed: onPressed,
          style: selected
              ? ButtonStyle.from(
                  backgroundColor: colorScheme.primary,
                  foregroundColor: colorScheme.onPrimary,
                  ringStandsOff: true,
                )
              : null,
          icon: GlyphIcon(glyph),
        ),
      ),
    );
  }
}
