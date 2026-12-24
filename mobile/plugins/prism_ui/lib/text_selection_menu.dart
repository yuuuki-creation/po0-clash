import 'dart:async';

import 'package:flutter/widgets.dart';

import 'package:prism_ui/edit_menu.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/l10n.dart';
import 'package:prism_ui/popup.dart';
import 'package:prism_ui/surface.dart';
import 'package:prism_ui/text_selection_controls.dart';

/// The selection menu of every text widget in place of the toolbar each
/// platform draws its own way: iOS's edit menu by touch, a [PopupMenu] by
/// pointer. The text widget still decides when it shows; this only mirrors
/// that into a route.
class TextSelectionMenu extends StatefulWidget {
  const TextSelectionMenu({
    super.key,
    required this.owner,
    required this.anchors,
    required this.buttonItems,
  });

  static Widget editableText(BuildContext context, EditableTextState state) {
    final value = state.textEditingValue;
    final selection = value.selection;
    final field = state.widget;
    // Apple platforms drop select all once text is selected, macOS always.
    final canSelectAll =
        field.enableInteractiveSelection &&
        !(field.readOnly && field.obscureText) &&
        value.text.isNotEmpty &&
        !(selection.start == 0 && selection.end == value.text.length);
    return TextSelectionMenu(
      owner: state.context,
      anchors: state.contextMenuAnchors,
      buttonItems: [
        for (final item in state.contextMenuButtonItems)
          if (item.type != ContextMenuButtonType.selectAll) item,
        if (!isDesktopPlatform &&
            selection.isCollapsed &&
            canSelectAll &&
            !field.obscureText)
          ContextMenuButtonItem(
            label: UiLocalizations.of(context).select,
            onPressed: () => _selectWord(state),
          ),
        if (canSelectAll)
          ContextMenuButtonItem(
            type: ContextMenuButtonType.selectAll,
            onPressed: () => state.selectAll(SelectionChangedCause.toolbar),
          ),
      ],
    );
  }

  static void _selectWord(EditableTextState state) {
    final value = state.textEditingValue;
    final word = state.renderEditable.getWordBoundary(value.selection.base);
    state.userUpdateTextEditingValue(
      value.copyWith(
        selection: TextSelection(
          baseOffset: word.start,
          extentOffset: word.end,
        ),
      ),
      SelectionChangedCause.toolbar,
    );
  }

  static Widget selectableRegion(
    BuildContext context,
    SelectableRegionState state,
  ) {
    return TextSelectionMenu(
      owner: state.context,
      anchors: state.contextMenuAnchors,
      buttonItems: state.contextMenuButtonItems,
    );
  }

  final BuildContext owner;
  final TextSelectionToolbarAnchors anchors;
  final List<ContextMenuButtonItem> buttonItems;

  @override
  State<TextSelectionMenu> createState() => _TextSelectionMenuState();
}

typedef _Item = ({Glyph glyph, String label});
typedef _Action = ({_Item item, VoidCallback run});

class _TextSelectionMenuState extends State<TextSelectionMenu> {
  // Kept by owner, as SelectableRegion answers a pick with a new menu widget.
  static final _closing = Expando<EditMenuRoute>();

  PopupRoute<void>? _route;
  ValueNotifier<Rect>? _selection;
  ValueNotifier<List<PopupMenuItem>>? _items;

  @override
  void initState() {
    super.initState();
    _scheduleOpen();
  }

  @override
  Widget build(BuildContext context) {
    if (_route case final route?) {
      final actions = _actions();
      if (actions.isEmpty) {
        _close();
      } else {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted && identical(_route, route)) {
            _updateSelection();
            _updateItems(actions);
          }
        });
      }
    }
    return const SizedBox.shrink();
  }

  void _updateItems(List<_Action> actions) {
    final items = _items!;
    final shown = items.value;
    if (actions.length == shown.length &&
        shown.indexed.every((entry) {
          final (index, item) = entry;
          return actions[index].item == (glyph: item.glyph, label: item.label);
        })) {
      return;
    }
    items.value = _menuItems(actions);
  }

  @override
  void dispose() {
    _close();
    super.dispose();
  }

  // This runs while the tree builds or unmounts, when nothing may push or pop.
  void _scheduleOpen() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _route == null) {
        _open();
      }
    });
  }

  void _close() {
    final route = _route;
    if (route == null) {
      return;
    }
    _route = null;
    _selection = null;
    _items = null;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (route.isCurrent) {
        route.navigator!.pop();
      } else if (route.isActive) {
        route.navigator!.removeRoute(route);
      }
    });
  }

  // iOS puts the menu away after a pick that selects more, and brings up
  // another for the new selection.
  VoidCallback _reselecting(VoidCallback select) {
    if (isDesktopPlatform) {
      return select;
    }
    return () {
      if (_route case final EditMenuRoute route) {
        _closing[widget.owner] = route;
      }
      _close();
      select();
      _scheduleOpen();
    };
  }

  List<_Action> _actions() {
    final l = UiLocalizations.of(context);
    _Action action(Glyph glyph, String label, VoidCallback run) =>
        (item: (glyph: glyph, label: label), run: run);
    return [
      for (final button in widget.buttonItems)
        if (button.onPressed case final run?)
          ?switch (button.type) {
            ContextMenuButtonType.cut => action(Glyphs.cut, l.cut, run),
            ContextMenuButtonType.copy => action(Glyphs.copy, l.copy, run),
            ContextMenuButtonType.paste => action(Glyphs.paste, l.paste, run),
            ContextMenuButtonType.selectAll => action(
              Glyphs.selectAll,
              l.selectAll,
              _reselecting(run),
            ),
            ContextMenuButtonType.custom when button.label == l.select =>
              action(Glyphs.selectAll, l.select, _reselecting(run)),
            _ => null,
          },
    ];
  }

  void _invoke(int index, _Item item) {
    if (!mounted) {
      return;
    }
    final current = _actions().elementAtOrNull(index);
    if (current != null && current.item == item) {
      current.run();
    }
  }

  List<PopupMenuItem> _menuItems(List<_Action> actions) => [
    for (final (index, (:item, run: _)) in actions.indexed)
      PopupMenuItem(
        glyph: item.glyph,
        label: item.label,
        onPressed: () => _invoke(index, item),
      ),
  ];

  void _open() {
    final owner = widget.owner;
    if (!owner.mounted) {
      return;
    }
    final items = _menuItems(_actions());
    final navigator = Navigator.maybeOf(owner);
    final navigatorBox = navigator?.context.findRenderObject();
    if (items.isEmpty || navigator == null || navigatorBox is! RenderBox) {
      return;
    }
    final shown = _items = ValueNotifier(items);
    final route = _route = isDesktopPlatform
        ? _popupRoute(navigatorBox, shown)
        : _editMenuRoute(shown);
    unawaited(route.completed.whenComplete(shown.dispose));
    unawaited(navigator.push(route).whenComplete(() => _handlePopped(route)));
  }

  EditMenuRoute _editMenuRoute(ValueNotifier<List<PopupMenuItem>> shown) {
    final owner = widget.owner;
    final selection = _selection = ValueNotifier(_anchorRect() ?? Rect.zero);
    final route = EditMenuRoute(
      barrierLabel: UiLocalizations.of(owner).close,
      elevated: ElevatedSurfaceTheme.isIn(owner),
      follows: _closing[owner] != null,
      items: shown,
      selection: selection,
    );
    unawaited(
      route.completed.whenComplete(() {
        if (identical(_closing[owner], route)) {
          _closing[owner] = null;
        }
        selection.dispose();
      }),
    );
    return route;
  }

  Rect? _anchorRect() {
    final box = Navigator.maybeOf(widget.owner)?.context.findRenderObject();
    if (box is! RenderBox || !box.attached) {
      return null;
    }
    final anchors = widget.anchors;
    return Rect.fromPoints(
      box.globalToLocal(anchors.primaryAnchor),
      box.globalToLocal(anchors.secondaryAnchor ?? anchors.primaryAnchor),
    );
  }

  void _updateSelection() {
    final rect = _anchorRect();
    if (rect != null) {
      _selection?.value = rect;
    }
  }

  PopupRoute<void> _popupRoute(
    RenderBox navigatorBox,
    ValueNotifier<List<PopupMenuItem>> shown,
  ) {
    Rect anchor() {
      return navigatorBox.globalToLocal(widget.anchors.primaryAnchor) &
          Size.zero;
    }

    final secondary = widget.anchors.secondaryAnchor;
    return AnchoredPopupRoute<void>(
      barrierLabel: UiLocalizations.of(widget.owner).close,
      placement: PopupPlacement.belowPoint,
      modal: false,
      elevated: ElevatedSurfaceTheme.isIn(widget.owner),
      anchorOf: anchor,
      avoid: secondary == null
          ? null
          : Rect.fromPoints(
              anchor().topLeft,
              navigatorBox.globalToLocal(secondary),
            ),
      // Otherwise a tap on an item reads as a tap outside, and the text
      // drops its focus and selection before the item runs.
      builder: (_) => TapRegion(
        groupId: SelectableRegion,
        child: TextFieldTapRegion(
          child: ValueListenableBuilder(
            valueListenable: shown,
            builder: (_, items, _) =>
                PopupMenu(key: ObjectKey(items), items: items),
          ),
        ),
      ),
    );
  }

  void _handlePopped(PopupRoute<void> route) {
    if (!identical(_route, route) || !mounted) {
      return;
    }
    _route = null;
    ContextMenuController.removeAny();
  }
}
