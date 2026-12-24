import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/views/dashboard/edit.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../../helpers/test_app.dart';

void main() {
  const body = Key('editor-sheet-body');

  Future<double> openedWidth(WidgetTester tester, Size size) async {
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final container = ProviderContainer();
    addTearDown(container.dispose);
    container.read(viewSizeProvider.notifier).value = size;
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(
          child: Builder(
            builder: (context) => GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: () => showDashboardEditorSheet(
                context,
                const SizedBox.expand(key: body),
              ),
              child: const SizedBox.expand(),
            ),
          ),
        ),
      ),
    );
    await tester.tapAt(const Offset(2, 2));
    await tester.pump(const Duration(seconds: 1));
    return tester.getSize(find.byKey(body)).width;
  }

  testWidgets('the editor sheet is a 400 wide side sheet outside the mobile '
      'view and the full width inside it', (tester) async {
    expect(await openedWidth(tester, const Size(1220, 900)), 400);
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(const Duration(seconds: 1));
    expect(await openedWidth(tester, const Size(412, 900)), 412);
  });
}
