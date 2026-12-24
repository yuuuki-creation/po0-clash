import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/manager/app_manager.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/navigation.dart';
import 'package:fl_clash/views/profiles/edit.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/banner.dart';

import '../helpers/database.dart';
import '../helpers/host_scaffold.dart';
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';

class _NoopSetupAction extends SetupAction {
  @override
  void autoApplyProfile() {}
}

const _subscription = Profile(
  id: 1,
  type: ProfileType.url,
  label: 'Sub',
  url: 'https://example.com/sub',
  autoUpdateDuration: Duration(days: 1),
);

void main() {
  setUp(useTestDatabase);

  Future<ProviderContainer> pump(
    WidgetTester tester, {
    required Profile profile,
    required Widget home,
    Widget Function(Widget child)? wrap,
  }) async {
    tester.view.physicalSize = const Size(400, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(() => TestProfiles([profile])),
        setupActionProvider.overrideWith(_NoopSetupAction.new),
      ],
    );
    addTearDown(container.dispose);
    addTearDown(() => tester.pumpWidget(const SizedBox()));
    globalState.container = container;
    container.read(viewSizeProvider.notifier).value = const Size(400, 900);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: HostApp(
          navigatorKey: globalState.navigatorKey,
          builder: (context, child) {
            final app = wrapAppScopes(context, child!);
            return wrap?.call(app) ?? app;
          },
          home: home,
        ),
      ),
    );
    await tester.pumpAndSettle();
    return container;
  }

  Widget editPage(Profile profile) => HostScaffold(
    body: EditProfileView(profile: profile, fileInfoReader: (_) async => null),
  );

  testWidgets('a subscription is trusted from its settings', (tester) async {
    final container = await pump(
      tester,
      profile: _subscription,
      home: editPage(_subscription),
    );
    final appLocalizations = currentAppLocalizations;
    final title = find.text(appLocalizations.trustSubscription);
    expect(find.text(appLocalizations.trustSubscriptionDesc), findsOneWidget);

    await tester.ensureVisible(title);
    await tester.tap(title);
    await tester.pump();
    await tester.tap(find.byTooltip(appLocalizations.save));
    await tester.pumpAndSettle();

    expect(container.read(profilesProvider).single.trustInbounds, isTrue);
  });

  testWidgets('a local profile has nothing to trust', (tester) async {
    const local = Profile(
      id: 2,
      label: 'Local',
      autoUpdateDuration: Duration(days: 1),
    );
    await pump(tester, profile: local, home: editPage(local));

    expect(find.text(currentAppLocalizations.trustSubscription), findsNothing);
  });

  testWidgets('the notice of dropped inbounds opens the settings', (
    tester,
  ) async {
    navigationPort = navigation;
    addTearDown(() => navigationPort = null);
    final container = await pump(
      tester,
      profile: _subscription,
      home: const SizedBox(),
      wrap: (child) => BannerHost(
        stacked: false,
        topInset: 0,
        child: AppStateManager(child: child),
      ),
    );

    container.read(ignoredInboundsProvider.notifier).value = (
      profileId: _subscription.id,
      count: 2,
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    final notice = find.text(currentAppLocalizations.ignoredInbounds(2));
    expect(notice, findsOneWidget);

    await tester.tap(notice);
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(find.byType(EditProfileView), findsOneWidget);

    await tester.pump(const Duration(seconds: 10));
  });
}
