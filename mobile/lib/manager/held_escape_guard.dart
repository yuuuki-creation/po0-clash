import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

// An unhandled repeat reaches macOS text input, which sends `cancelOperation:`.
class HeldEscapeGuard extends StatefulWidget {
  const HeldEscapeGuard({super.key, required this.child});

  final Widget child;

  @override
  State<HeldEscapeGuard> createState() => _HeldEscapeGuardState();
}

class _HeldEscapeGuardState extends State<HeldEscapeGuard> {
  @override
  void initState() {
    super.initState();
    FocusManager.instance.addEarlyKeyEventHandler(_handleKey);
  }

  @override
  void dispose() {
    FocusManager.instance.removeEarlyKeyEventHandler(_handleKey);
    super.dispose();
  }

  KeyEventResult _handleKey(KeyEvent event) =>
      event is KeyRepeatEvent && event.logicalKey == LogicalKeyboardKey.escape
      ? KeyEventResult.handled
      : KeyEventResult.ignored;

  @override
  Widget build(BuildContext context) => widget.child;
}
