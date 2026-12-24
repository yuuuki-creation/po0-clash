import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/test_app.dart';

Widget _feed({
  required ScrollController controller,
  required List<int> items,
  ValueChanged<bool> onHover = _ignore,
  ValueChanged<bool>? onPress,
}) {
  final now = DateTime.utc(2026, 11, 21, 8);
  return ProviderScope(
    child: TestApp(
      child: RecordFeedView<int>(
        rows: GroupedMinuteRows(
          recordMinuteGroups(items, (_) => now, now),
          ValueKey.new,
        ),
        isEmpty: items.isEmpty,
        isSearching: false,
        nullStatus: const NullStatus(
          label: '',
          illustration: NullStatusIllustration.connections,
        ),
        controller: controller,
        hintAt: (_) => '',
        following: true,
        onStopFollowing: () {},
        onFollow: () {},
        onHover: onHover,
        onPress: onPress,
        itemBuilder: (item) => SizedBox(height: 40, child: Text('$item')),
      ),
    ),
  );
}

void _ignore(bool _) {}

void main() {
  testWidgets('a list stays pressed until the last finger on it lifts', (
    tester,
  ) async {
    final presses = <bool>[];
    final controller = ScrollController();
    addTearDown(controller.dispose);
    await tester.pumpWidget(
      _feed(controller: controller, items: [1, 2], onPress: presses.add),
    );
    await tester.pump();

    final first = await tester.startGesture(tester.getCenter(find.text('1')));
    final second = await tester.startGesture(tester.getCenter(find.text('2')));
    await first.up();
    expect(presses, [true]);

    await second.cancel();
    expect(presses, [true, false]);
  });

  testWidgets(
    'the pointer resting on a list that empties and fills again under it '
    'holds it only while it has rows',
    (tester) async {
      final hovers = <bool>[];
      final controller = ScrollController();
      addTearDown(controller.dispose);
      await tester.pumpWidget(
        _feed(controller: controller, items: [1, 2], onHover: hovers.add),
      );
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer(location: tester.getCenter(find.text('1')));
      await tester.pump();
      expect(hovers, [true]);

      await tester.pumpWidget(
        _feed(controller: controller, items: [], onHover: hovers.add),
      );
      await tester.pump();
      expect(hovers, [true, false]);

      await tester.pumpWidget(
        _feed(controller: controller, items: [3], onHover: hovers.add),
      );
      await tester.pump();
      expect(hovers, [true, false, true]);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.macOS),
  );
}
