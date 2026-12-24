import 'dart:io';
import 'dart:math' as math;

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/dashboard/layout.dart';
import 'package:fl_clash/views/dashboard/style.dart';
import 'package:fl_clash/views/dashboard/widgets/card.dart';
import 'package:fl_clash/views/dashboard/widgets/profile_detail.dart';
import 'package:fl_clash/views/dashboard/widgets/profiles.dart';
import 'package:fl_clash/views/profiles/custom/custom.dart';
import 'package:fl_clash/views/profiles/custom/rules.dart';
import 'package:fl_clash/views/profiles/profiles.dart';
import 'package:fl_clash/views/proxies/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart' show Override;

import '../../helpers/app_paths.dart';
import '../../helpers/test_app.dart';
import '../../helpers/test_database_providers.dart';
import '../../helpers/test_profiles.dart';
import '../../helpers/host_scaffold.dart';
import '../../helpers/applied.dart';

const _gib = 1024 * 1024 * 1024;

class _TestProfileRules extends ProfileRules {
  @override
  Stream<List<Rule>> build(int profileId) => Stream.value(const []);
}

class _TestProxyGroups extends ProxyGroups {
  @override
  Stream<List<ProxyGroup>> build(int profileId) => Stream.value(const []);
}

class _IdleSetupAction extends SetupAction {
  @override
  void autoApplyProfile() {}
}

ExternalProvider _provider(String name, String type, int count) =>
    ExternalProvider(
      name: name,
      type: type,
      count: count,
      vehicleType: 'HTTP',
      updateAt: DateTime(2026),
    );

Profile _profile(
  int id, {
  SubscriptionInfo? info,
  ProfileType type = ProfileType.file,
}) => Profile(
  id: id,
  label: 'P$id',
  type: type,
  url: 'https://sub$id.example.com/link',
  autoUpdateDuration: Duration.zero,
  lastUpdateDate: DateTime.now().subtract(const Duration(minutes: 5)),
  subscriptionInfo: info,
);

void main() {
  late ProviderContainer container;

  setUpAll(() async {
    final home = Directory.systemTemp.createTempSync('profiles_card');
    addTearDown(() => home.deleteSync(recursive: true));
    await useAppPaths(home);
  });

  void setUpProfiles(
    List<Profile> profiles, {
    List<Override> overrides = const [],
  }) {
    container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(() => TestProfiles(profiles)),
        viewSizeProvider.overrideWithBuild((_, _) => const Size(1200, 1000)),
        ...overrides,
      ],
    );
    globalState.container = container;
    container.listen(currentProfileIdProvider, (_, _) {});
    container.read(currentProfileIdProvider.notifier).value =
        profiles.firstOrNull?.id;
    addTearDown(container.dispose);
  }

  Future<void> pumpCard(
    WidgetTester tester, {
    Widget card = const ProfilesCard(),
    double width = 360,
    Locale? locale,
  }) async {
    tester.view.physicalSize = const Size(1200, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(
          locale: locale,
          child: HostScaffold(
            body: Align(
              alignment: Alignment.topLeft,
              child: SizedBox(width: width, child: card),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
  }

  Future<void> pumpDesktopCard(WidgetTester tester) => pumpCard(
    tester,
    card: const DashboardDensityScope(
      density: DashboardDensity.standard,
      scale: 1,
      child: SizedBox(height: 176, child: ProfilesCard()),
    ),
    width: 300,
  );

  Finder label(String text) => find.text(text, findRichText: true);

  testWidgets('offers to add a profile without profiles', (tester) async {
    setUpProfiles([]);
    await pumpCard(tester);

    expect(find.text('Add profile'), findsOneWidget);

    await pumpDesktopCard(tester);
    expect(find.text('Add profile'), findsOneWidget);
    expect(find.byTooltip('Switch profile'), findsNothing);
  });

  testWidgets('shows the current profile, its usage and when it ends', (
    tester,
  ) async {
    final expiry = DateTime.now().add(const Duration(days: 30, hours: 1));
    setUpProfiles([
      _profile(
        1,
        info: SubscriptionInfo(
          upload: _gib,
          download: 41 * _gib,
          total: 100 * _gib,
          expire: expiry.millisecondsSinceEpoch ~/ 1000,
        ),
      ),
      _profile(2),
    ]);
    await pumpCard(tester);

    expect(label('P1'), findsOneWidget);
    expect(label('P2'), findsNothing);
    expect(find.textContaining('42%', findRichText: true), findsOneWidget);
    expect(find.text('42 GB / 100 GB'), findsOneWidget);
    expect(find.textContaining('30 days left'), findsOneWidget);
  });

  testWidgets('the desktop card puts the days left beside its update time', (
    tester,
  ) async {
    final expiry = DateTime.now().add(const Duration(days: 30, hours: 1));
    setUpProfiles([
      _profile(
        1,
        type: ProfileType.url,
        info: SubscriptionInfo(
          upload: _gib,
          download: 41 * _gib,
          total: 100 * _gib,
          expire: expiry.millisecondsSinceEpoch ~/ 1000,
        ),
      ),
    ]);
    await pumpDesktopCard(tester);

    expect(label('P1'), findsOneWidget);
    expect(find.text('30 days left'), findsOneWidget);
    expect(find.textContaining('42%', findRichText: true), findsOneWidget);
    expect(find.text('42 GB / 100 GB'), findsOneWidget);
    expect(find.byTooltip('Update'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a desktop card without a quota names where the profile is '
      'from', (tester) async {
    setUpProfiles([_profile(1)]);
    await pumpDesktopCard(tester);

    expect(find.text('Local'), findsOneWidget);
    expect(find.textContaining('%', findRichText: true), findsNothing);
    expect(find.byTooltip('Update'), findsNothing);
    expect(find.byTooltip('Switch profile'), findsNothing);
  });

  testWidgets('the button beside the name switches the profile in a sheet', (
    tester,
  ) async {
    setUpProfiles([for (var id = 1; id <= 3; id++) _profile(id)]);
    await pumpDesktopCard(tester);

    expect(label('P1'), findsOneWidget);
    await tester.tap(find.byTooltip('Switch profile'));
    await tester.pumpAndSettle();
    expect(find.byType(ProfilesView), findsOneWidget);
    await tester.tap(label('P3').last);
    await tester.pumpAndSettle();

    expect(container.read(currentProfileIdProvider), 3);
    expect(find.byType(ProfileDetailSheet), findsNothing);
  });

  Future<void> openDetail(WidgetTester tester) async {
    await tester.tap(label('P1'));
    await tester.pumpAndSettle();
  }

  void applyCounts(ConfigCounts counts) {
    globalState.appliedConfig = AppliedRunning(appliedKey, (
      counts: counts,
      inputs: const (
        SetupState(
          profileId: null,
          profileLastUpdateDate: null,
          profileType: ProfileType.file,
          rules: [],
          proxyGroups: [],
          addedRules: [],
          script: null,
          overrides: ProfileOverrides(),
        ),
        ConfigInputs(
          patchConfig: PatchClashConfig(),
          appendSystemDns: false,
          bypassPrivateRoute: false,
          authentication: AuthenticationProps(),
          tailscale: Tailscale(),
        ),
        CoreOptions(testUrl: ''),
      ),
    ));
    addTearDown(() => globalState.appliedConfig = const AppliedUnknown());
  }

  /// What the last apply recorded of a profile with one group, two proxies
  /// and three rules.
  void recordAppliedCounts() => applyCounts((groups: 1, proxies: 2, rules: 3));

  testWidgets('reopening shows the counts the last apply recorded', (
    tester,
  ) async {
    recordAppliedCounts();
    setUpProfiles([_profile(1)]);
    container.listen(groupsProvider, (_, _) {});
    await pumpCard(tester);

    await openDetail(tester);
    container.read(groupsProvider.notifier).value = [
      const Group(type: GroupType.Selector, name: 'G1'),
    ];
    await tester.pumpAndSettle();
    globalState.navigatorKey.currentState!.pop();
    await tester.pumpAndSettle();
    await openDetail(tester);

    expect(
      find.descendant(
        of: find.byType(ProfileDetailSheet),
        matching: find.text('3'),
      ),
      findsOneWidget,
    );
  });

  void expectAlignedStats(WidgetTester tester, List<Finder> values) {
    final card = find.byType(ProfilesCard);
    final context = tester.element(card);
    final l10n = context.appLocalizations;
    final labels = [
      l10n.proxyGroupsShort,
      l10n.proxies,
      l10n.rules,
    ].map(find.text).toList();
    final density = DashboardDensityScope.of(context);
    final bounds = dashboardCardPadding(
      density,
    ).deflateRect(tester.getRect(card));
    final blocks = [
      for (var i = 0; i < labels.length; i++)
        tester.getRect(labels[i]).expandToInclude(tester.getRect(values[i])),
    ];
    expect(blocks.first.left, closeTo(bounds.left, 0.01));
    expect(blocks[1].center.dx, closeTo(bounds.center.dx, 0.01));
    expect(blocks.last.right, closeTo(bounds.right, 0.01));
    final widths = [
      for (var i = 0; i < labels.length; i++)
        math.max(
          tester.getSize(labels[i]).width,
          tester.getSize(values[i]).width,
        ),
    ];
    final naturalWidth =
        2 * math.max(widths.first, widths.last) + widths[1] + 16;
    final scale = math.min(1.0, bounds.width / naturalWidth);
    if (density == DashboardDensity.mobile) {
      final row = find.ancestor(
        of: labels.first,
        matching: find.byType(FittedBox),
      );
      final height =
          tester.getSize(labels.first).height +
          tester.getSize(values.first).height;
      expect(tester.getSize(row).height, closeTo(height * scale, 0.01));
    }
    for (final row in [labels, values]) {
      final cells = row.map(tester.getRect).toList();
      expect(cells.first.right, lessThan(cells[1].left));
      expect(cells[1].right, lessThan(cells.last.left));
      double? baseline;
      for (final cell in row) {
        final box = tester.renderObject<RenderBox>(cell);
        if (box is RenderParagraph) {
          expect(box.didExceedMaxLines, isFalse);
          final dy = box.getDryBaseline(
            box.constraints,
            TextBaseline.alphabetic,
          )!;
          final y = box.localToGlobal(Offset(0, dy)).dy;
          baseline ??= y;
          expect(y, closeTo(baseline, 0.01));
        }
      }
    }
    for (var i = 0; i < labels.length; i++) {
      final label = tester.getRect(labels[i]);
      final value = tester.getRect(values[i]);
      double edge(Rect rect) => [rect.left, rect.center.dx, rect.right][i];
      expect(edge(value), closeTo(edge(label), 0.01));
      expect(blocks[i].width, closeTo(widths[i] * scale, 0.01));
      expect(value.top, greaterThanOrEqualTo(bounds.top - 0.01));
      expect(value.bottom, lessThanOrEqualTo(label.top + 0.01));
      expect(label.bottom, lessThanOrEqualTo(bounds.bottom + 0.01));
    }
  }

  double firstFourColumnWidth(double scale) =>
      (860 * scale - 16 - 24 - 3 * 16) / 4;

  for (final (density, width, scale) in [
    (DashboardDensity.mobile, 360.0, 1.0),
    (DashboardDensity.standard, 560.0, 1.0),
    (DashboardDensity.compact, 220.0, 1.0),
    (DashboardDensity.compact, firstFourColumnWidth(1), 1.0),
    (
      DashboardDensity.compact,
      firstFourColumnWidth(maxTextScale),
      maxTextScale,
    ),
    (DashboardDensity.mobile, 288.0, maxTextScale),
    (DashboardDensity.mobile, 288.0, 1.5),
  ]) {
    for (final language in ['en', 'es', 'fr', 'ja', 'ko', 'ru', 'zh']) {
      testWidgets(
        'spreads profile counts in $language at $width and ${scale}x',
        (tester) async {
          setUpProfiles([_profile(1)]);
          applyCounts((groups: 4, proxies: 98765, rules: 1234567));
          tester.platformDispatcher.textScaleFactorTestValue = scale;
          addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
          await pumpCard(
            tester,
            locale: Locale(language),
            width: width,
            card: DashboardDensityScope(
              density: density,
              scale: scale,
              child: SizedBox(
                height: density.isDesktop
                    ? DashboardRowHeights(density, scale).middle
                    : null,
                child: const ProfilesCard(),
              ),
            ),
          );
          expect(tester.takeException(), isNull);
          expectAlignedStats(tester, [
            for (final count in [4, 98765, 1234567])
              find.text(dashboardCount(count)),
          ]);
          if (density == DashboardDensity.standard && language == 'en') {
            final label = find.text('Proxies');
            expect(
              tester.getRect(label).height,
              closeTo(tester.getSize(label).height, 0.01),
            );
          }
        },
      );
    }
  }

  testWidgets('counts wait for the last apply to record them', (tester) async {
    setUpProfiles([_profile(1)]);
    Iterable<String> spokenStats() => tester.semantics
        .simulatedAccessibilityTraversal()
        .expand((node) => node.label.split('\n'))
        .skipWhile((label) => label != 'Local')
        .skip(1)
        .where((label) => label.isNotEmpty);

    await pumpDesktopCard(tester);
    expect(find.text('—'), findsNWidgets(3));
    expect(spokenStats(), ['—', 'Groups', '—', 'Proxies', '—', 'Rules']);
    expectAlignedStats(tester, [
      for (var i = 0; i < 3; i++) find.text('—').at(i),
    ]);

    applyCounts((groups: 4, proxies: 2048, rules: 9));
    container.read(groupsProvider.notifier).value = [
      const Group(type: GroupType.Selector, name: 'G1'),
    ];
    await tester.pump();

    expectAlignedStats(tester, [
      find.text('4'),
      find.text(dashboardCount(2048)),
      find.text('9'),
    ]);
    expect(spokenStats(), ['4', 'Groups', '2,048', 'Proxies', '9', 'Rules']);
    expect(find.text(dashboardCount(2048)), findsOneWidget);
    expect(find.text('9'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a card without a quota counts what the last apply recorded', (
    tester,
  ) async {
    recordAppliedCounts();
    setUpProfiles(
      [_profile(1)],
      overrides: [
        providersProvider.overrideWithBuild(
          (_, _) => [_provider('nodes', 'Proxy', 5)],
        ),
      ],
    );
    await pumpDesktopCard(tester);

    for (final (title, value) in [
      ('Groups', '1'),
      ('Proxies', '7'),
      ('Rules', '3'),
    ]) {
      expect(
        find.descendant(
          of: find
              .ancestor(of: find.text(title), matching: find.byType(Column))
              .first,
          matching: find.text(value),
        ),
        findsOneWidget,
      );
    }
    expect(tester.takeException(), isNull);
  });

  testWidgets('a narrow card drops words before it cuts the time or traffic', (
    tester,
  ) async {
    final expiry = DateTime.now().add(const Duration(days: 30, hours: 1));
    setUpProfiles([
      _profile(
        1,
        type: ProfileType.url,
        info: SubscriptionInfo(
          upload: _gib,
          download: 41 * _gib,
          total: 100 * _gib,
          expire: expiry.millisecondsSinceEpoch ~/ 1000,
        ),
      ),
    ]);
    await pumpCard(
      tester,
      card: const DashboardDensityScope(
        density: DashboardDensity.standard,
        scale: 1,
        child: SizedBox(height: 176, child: ProfilesCard()),
      ),
      width: 600,
    );
    expect(find.textContaining('Updated'), findsOneWidget);
    expect(find.textContaining('used', findRichText: true), findsOneWidget);

    await pumpCard(
      tester,
      card: const DashboardDensityScope(
        density: DashboardDensity.standard,
        scale: 1,
        child: SizedBox(height: 176, child: ProfilesCard()),
      ),
      width: 240,
    );
    expect(find.textContaining('Updated'), findsNothing);
    expect(find.textContaining('minutes ago'), findsOneWidget);
    expect(find.textContaining('used', findRichText: true), findsNothing);
    expect(find.text('42 GB / 100 GB'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a compact card puts the days left beside the name and leaves '
      'the update time to the details', (tester) async {
    final expiry = DateTime.now().add(const Duration(days: 30, hours: 1));
    setUpProfiles([
      _profile(
        1,
        type: ProfileType.url,
        info: SubscriptionInfo(
          upload: _gib,
          download: 41 * _gib,
          total: 100 * _gib,
          expire: expiry.millisecondsSinceEpoch ~/ 1000,
        ),
      ),
      _profile(2),
    ]);
    await pumpCard(
      tester,
      card: const DashboardDensityScope(
        density: DashboardDensity.compact,
        scale: 1,
        child: SizedBox(height: 152, child: ProfilesCard()),
      ),
      width: 220,
    );

    final name = tester.getRect(label('P1'));
    final daysLeft = tester.getRect(find.text('30 days left'));
    expect(daysLeft.center.dy, moreOrLessEquals(name.center.dy, epsilon: 1));
    expect(find.byTooltip('Switch profile'), findsOneWidget);
    expect(find.textContaining('minutes ago'), findsNothing);
    expect(find.text('42 GB / 100 GB'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('tapping the card shows what the Core was handed', (
    tester,
  ) async {
    recordAppliedCounts();
    setUpProfiles(
      [_profile(1), _profile(2)],
      overrides: [
        providersProvider.overrideWithBuild(
          (_, _) => [_provider('nodes', 'Proxy', 5)],
        ),
      ],
    );
    container.read(currentProfileIdProvider.notifier).value = 1;
    await pumpCard(tester);

    await openDetail(tester);

    expect(find.byType(ProfileDetailSheet), findsOneWidget);
    expect(find.byTooltip('Runtime config'), findsOneWidget);
    expect(find.byTooltip('Edit'), findsNothing);
    expect(
      find.descendant(
        of: find.byType(ExternalProvidersSliver),
        matching: find.byType(ProviderItem),
      ),
      findsOneWidget,
    );
    expect(find.byTooltip('Update'), findsOneWidget);
    for (final (title, value) in [
      ('Groups', '1'),
      ('Proxies', '7'),
      ('Rules', '3'),
    ]) {
      expect(
        find.descendant(
          of: find
              .ancestor(of: find.text(title), matching: find.byType(Column))
              .first,
          matching: find.text(value),
        ),
        findsOneWidget,
      );
    }
  });

  testWidgets('a long script name ends in an ellipsis beside its label', (
    tester,
  ) async {
    const name =
        'a_script_whose_name_runs_on_without_any_spaces_'
        '远远超出这一行的宽度_and_keeps_going_until_it_is_cut.js';
    recordAppliedCounts();
    setUpProfiles(
      [_profile(1).copyWith(scriptId: 9)],
      overrides: [
        scriptsProvider.overrideWith(
          () => TestScripts([
            Script(id: 9, label: name, lastUpdateTime: DateTime(2026)),
          ]),
        ),
      ],
    );
    await pumpCard(tester);

    await openDetail(tester);

    expect(tester.takeException(), isNull);
    final value = tester.renderObject<RenderParagraph>(find.text(name));
    expect(value.didExceedMaxLines, isTrue);
    final label = tester.renderObject<RenderParagraph>(
      find.text('Extend script'),
    );
    expect(label.didExceedMaxLines, isFalse);
    expect(
      tester.getRect(find.text(name)).left,
      greaterThan(tester.getRect(find.text('Extend script')).right),
    );
  });

  testWidgets('tapping a custom profile edits it in a sheet, built as it '
      'opens', (tester) async {
    final profile = Profile.custom(label: 'mine');
    setUpProfiles(
      [profile],
      overrides: [
        profileRulesProvider.overrideWith2((_) => _TestProfileRules()),
        proxyGroupsProvider.overrideWith2((_) => _TestProxyGroups()),
        customProfileDataProvider(
          profile.id,
        ).overrideWithValue(const CustomProfileData(ruleTargets: {'DIRECT'})),
        setupActionProvider.overrideWith(_IdleSetupAction.new),
      ],
    );
    await pumpCard(tester);

    await tester.tap(label('mine'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
    expect(find.byType(CustomProfileView), findsOneWidget);
    expect(find.byType(ActivityIndicator), findsOneWidget);

    await tester.pumpAndSettle();
    expect(
      find.descendant(
        of: find.byType(CustomProfileView),
        matching: find.byType(Card),
      ),
      findsWidgets,
    );
    expect(find.byType(NullStatus), findsOneWidget);
    expect(find.byType(ProfileDetailSheet), findsNothing);
    final sheet = find.byType(NestedPagedSheet);
    expect(
      find.descendant(of: sheet, matching: find.byType(CustomProfileView)),
      findsOneWidget,
    );

    await tester.tap(
      find.ancestor(of: find.text('Rule'), matching: find.byType(Card)),
    );
    await tester.pumpAndSettle();

    expect(
      ModalRoute.of(tester.element(find.byType(CustomRulesView))),
      isA<PagedSheetRoute<void>>(),
    );
  });

  test('counts provider proxies but not provider rules', () {
    final stats = profileStatsOf(
      (groups: 2, proxies: 1, rules: 1),
      [_provider('nodes', 'Proxy', 4), _provider('ads', 'Rule', 900)],
    );

    expect(stats, (groups: 2, proxies: 5, rules: 1, providers: 2));
  });
}
