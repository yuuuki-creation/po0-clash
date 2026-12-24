import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:prism_ui/inherited.dart';

/// A page the home keeps alive, shown while [active] holds true.
Widget keptPage(ValueListenable<bool> active, Widget page) {
  return ValueListenableBuilder<bool>(
    valueListenable: active,
    builder: (_, isActive, page) => PageActivityScope(
      isActive: isActive,
      child: TickerMode(enabled: isActive, child: page!),
    ),
    child: page,
  );
}
