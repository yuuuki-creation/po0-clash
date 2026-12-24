import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/manager/android_manager.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/test_profiles.dart';
import '../helpers/test_app.dart';

class _RecordingSetupAction extends SetupAction {
  static final requests = <bool>[];

  @override
  Future<bool> takeServiceStart() async {
    requests.add(true);
    return true;
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late ProviderContainer container;

  setUpAll(() async {
    loadAppLocalizations(const Locale('en'));
  });

  setUp(() {
    _RecordingSetupAction.requests.clear();
    container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        setupActionProvider.overrideWith(_RecordingSetupAction.new),
      ],
    );
    globalState.container = container;
  });

  tearDown(() => container.dispose());

  Future<ServiceListener> pumpAndroidManager(WidgetTester tester) async {
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const HostApp(home: AndroidManager(child: SizedBox.shrink())),
      ),
    );
    await tester.pump();
    return tester.state(find.byType(AndroidManager)) as ServiceListener;
  }

  void markStarted() {
    container.read(runTimeProvider.notifier).value = 1;
  }

  testWidgets('renders its child untouched', (tester) async {
    await pumpAndroidManager(tester);

    expect(find.byType(SizedBox), findsOneWidget);
  });

  testWidgets('a tile start request starts a stopped core', (tester) async {
    final listener = await pumpAndroidManager(tester);

    await listener.onServiceStart();
    await tester.pumpAndSettle();

    expect(_RecordingSetupAction.requests, [true]);
  });

  testWidgets(
    'a native start reaches setup while the old run is still displayed',
    (tester) async {
      final listener = await pumpAndroidManager(tester);
      markStarted();
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      await tester.pump();

      await listener.onServiceStart();
      await tester.pumpAndSettle();

      expect(_RecordingSetupAction.requests, [true]);
    },
  );

  testWidgets('a tile start request still runs while the core reconnects', (
    tester,
  ) async {
    final listener = await pumpAndroidManager(tester);
    markStarted();
    container.read(coreStatusProvider.notifier).value = CoreStatus.connecting;
    await tester.pump();

    await listener.onServiceStart();
    await tester.pumpAndSettle();

    expect(_RecordingSetupAction.requests, [true]);
  });
}
