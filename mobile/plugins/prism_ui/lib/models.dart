import 'package:flutter/foundation.dart';
import 'package:prism_ui/icons/icons.dart';
import 'package:prism_ui/popup.dart';

@immutable
class IconButtonData {
  const IconButtonData({
    required this.glyph,
    required this.onPressed,
    this.tooltip,
    this.isLoading = false,
    this.isSelected,
    this.selectedGlyph,
    this.menuItems,
  });

  final Glyph glyph;
  final VoidCallback? onPressed;
  final String? tooltip;
  final bool isLoading;

  /// Non-null makes the button a toggle that shows this state.
  final bool? isSelected;
  final Glyph? selectedGlyph;

  Glyph resolveGlyph({Glyph? selectedFallback}) =>
      isSelected == true ? selectedGlyph ?? selectedFallback ?? glyph : glyph;

  /// Non-null makes the button open these items as a menu.
  final List<PopupMenuItem> Function()? menuItems;
}
