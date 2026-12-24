import 'package:fl_clash/manager/app_manager.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() {
    globalState.appEnv = 'stable';
  });

  Future<void> pump(WidgetTester tester, {required bool developerBuild}) async {
    await tester.pumpWidget(
      ProviderScope(
        overrides: [isDeveloperBuildProvider.overrideWithValue(developerBuild)],
        child: const Directionality(
          textDirection: TextDirection.ltr,
          child: AppEnvManager(child: SizedBox(key: Key('child'))),
        ),
      ),
    );
  }

  testWidgets('a stable build carries no banner', (tester) async {
    await pump(tester, developerBuild: false);

    expect(find.byKey(const Key('child')), findsOneWidget);
    expect(find.byType(Banner), findsNothing);
  });

  testWidgets('a Developer build is bannered on any channel', (tester) async {
    await pump(tester, developerBuild: true);

    final banner = tester.widget<Banner>(find.byType(Banner));
    expect(banner.message, 'DEVELOPER');
    expect(find.byKey(const Key('child')), findsOneWidget);
  });
}
