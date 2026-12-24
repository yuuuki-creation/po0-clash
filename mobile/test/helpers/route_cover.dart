import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

/// How often a [T] rebuilds while a page covers [target] and leaves again.
Future<int> rebuildsWhileCovered<T extends Widget>(
  WidgetTester tester,
  Finder target, {
  bool Function(Element element)? where,
}) async {
  var rebuilds = 0;
  debugOnRebuildDirtyWidget = (element, _) {
    if (element.widget is T && (where?.call(element) ?? true)) {
      rebuilds++;
    }
  };
  addTearDown(() => debugOnRebuildDirtyWidget = null);
  final navigator = Navigator.of(tester.element(target));
  final route = CardPageRoute<void>(builder: (_) => const SizedBox());
  unawaited(navigator.push(route));
  await _pumpUntil(tester, () => route.animation?.isCompleted ?? false);
  await tester.pump();
  navigator.pop();
  await _pumpUntil(tester, () => route.navigator == null);
  await tester.pump();
  debugOnRebuildDirtyWidget = null;
  return rebuilds;
}

Future<void> _pumpUntil(WidgetTester tester, bool Function() done) async {
  for (var frame = 0; frame < 100 && !done(); frame++) {
    await tester.pump(const Duration(milliseconds: 50));
  }
  expect(done(), isTrue);
}
