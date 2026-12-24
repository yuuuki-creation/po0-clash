import 'package:clock/clock.dart' show clock;
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/profiles/profiles.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../helpers/context_menu.dart';
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';

Profile urlProfile(String label) =>
    Profile.normal(label: label, url: 'https://example.com/sub').copyWith(
      subscriptionInfo: const SubscriptionInfo(
        upload: 1024,
        download: 2048,
        total: 4096,
        expire: 1234567890,
      ),
    );

class _RecordingProfilesAction extends ProfilesAction {
  final List<Profile> users;
  final deleted = <int>[];

  _RecordingProfilesAction(this.users);

  @override
  Future<List<Profile>> providerUsers(Profile profile) async => users;

  @override
  Future<void> deleteProfile(int id) async => deleted.add(id);
}

Future<ProviderContainer> pumpProfiles(
  WidgetTester tester, {
  required List<Profile> profiles,
  int? currentProfileId,
  ValueListenable<bool>? isActive,
  bool picker = false,
  bool firstFrameOnly = false,
  Size size = const Size(900, 800),
  List<Override> overrides = const [],
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);

  final container = ProviderContainer(
    overrides: [
      profilesProvider.overrideWith(() => TestProfiles(profiles)),
      currentProfileIdProvider.overrideWithBuild(
        (_, _) => currentProfileId ?? profiles.first.id,
      ),
      ...overrides,
    ],
  );
  addTearDown(container.dispose);
  globalState.container = container;
  container.read(viewSizeProvider.notifier).value = size;

  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: HostApp(
        navigatorKey: globalState.navigatorKey,
        builder: (context, child) {
          return wrapAppScopes(context, child!);
        },
        home: isActive == null
            ? ProfilesView(picker: picker)
            : ValueListenableBuilder(
                valueListenable: isActive,
                builder: (_, isActive, child) =>
                    PageActivityScope(isActive: isActive, child: child!),
                child: ProfilesView(picker: picker),
              ),
      ),
    ),
  );
  if (!firstFrameOnly) {
    await tester.pump();
  }
  return container;
}

void main() {
  testWidgets('a focused profile card opens its menu', (tester) async {
    final profiles = [
      urlProfile('url 1'),
      Profile.normal(label: 'file 1'),
      urlProfile('url 2'),
    ];
    await pumpProfiles(tester, profiles: profiles);

    final cards = find
        .byType(Card)
        .evaluate()
        .map((element) => element.widget)
        .toList();

    Future<void> focusCard(int index) async {
      for (var tab = 0; tab < 50; tab++) {
        final context = FocusManager.instance.primaryFocus?.context;
        final focusedCard = context?.findAncestorWidgetOfExactType<Card>();
        if (identical(focusedCard, cards[index])) {
          return;
        }
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pump();
      }
      fail('Profile card $index was not reachable');
    }

    for (var profileIndex = 0; profileIndex < profiles.length; profileIndex++) {
      await focusCard(profileIndex);

      await tester.sendKeyEvent(LogicalKeyboardKey.contextMenu);
      await tester.pumpAndSettle();

      expect(
        find.descendant(
          of: find.byType(PopupMenu),
          matching: find.text(currentAppLocalizations.delete),
        ),
        findsOneWidget,
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.byType(PopupMenu), findsNothing);
    }
  });

  testWidgets('a card shows its traffic under the title and its update time '
      'at the end, without an edit button', (tester) async {
    final file = Profile.normal(label: 'file');
    final url = urlProfile('url').copyWith(
      lastUpdateDate: DateTime.now().subtract(const Duration(minutes: 5)),
    );
    final container = await pumpProfiles(tester, profiles: [url, file]);

    expect(find.byTooltip(currentAppLocalizations.edit), findsNothing);
    expect(find.text('3KB / 4KB'), findsOneWidget);
    expect(find.text('5m ago'), findsOneWidget);

    container.read(updatingKeysProvider.notifier).start(url.updatingKey);
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));

    expect(find.text('5m ago'), findsNothing);
    expect(
      find.descendant(
        of: find.ancestor(
          of: find.text('url'),
          matching: find.byType(ProfileItem),
        ),
        matching: find.byType(ActivityIndicator),
      ),
      findsOneWidget,
    );
  });

  testWidgets('a card without traffic names its source under the title and '
      'has no subscription info button', (tester) async {
    final l = currentAppLocalizations;
    await pumpProfiles(
      tester,
      profiles: [
        Profile.normal(label: 'url', url: 'https://example.com/sub'),
        Profile.normal(label: 'file'),
        Profile.custom(label: 'mine'),
      ],
    );

    for (final (label, source) in [
      ('url', l.remote),
      ('file', l.local),
      ('mine', l.custom),
    ]) {
      expect(
        find.descendant(
          of: find.ancestor(
            of: find.text(label),
            matching: find.byType(ProfileItem),
          ),
          matching: find.text(source),
        ),
        findsOneWidget,
      );
    }
    expect(
      find.byTooltip(currentAppLocalizations.subscriptionInfo),
      findsNothing,
    );
  });

  testWidgets('a custom card counts its groups in place of an update time', (
    tester,
  ) async {
    await pumpProfiles(
      tester,
      profiles: [Profile.custom(label: 'mine')],
      overrides: [
        profileGroupsCountProvider.overrideWith((_, _) => Stream.value(6)),
      ],
    );
    await tester.pump();

    Finder inCard(Finder matching) =>
        find.descendant(of: find.byType(ProfileItem), matching: matching);
    expect(inCard(find.widgetWithText(TonalChip, '6')), findsOneWidget);
    expect(
      inCard(find.byTooltip(currentAppLocalizations.proxyGroupsCount(6, '6'))),
      findsOneWidget,
    );
    expect(inCard(find.byType(LastUpdateTimeText)), findsNothing);
  });

  Future<void> openProfileMenu(WidgetTester tester, String label) async {
    await rightClick(tester, find.text(label));
    await tester.pumpAndSettle();
  }

  testWidgets('an external profile lists extend and keeps its final config '
      'under more', (tester) async {
    final l = currentAppLocalizations;
    await pumpProfiles(tester, profiles: [urlProfile('url')]);

    await openProfileMenu(tester, 'url');
    expect(find.text(l.extend), findsOneWidget);
    expect(find.text(l.runtimeConfig), findsNothing);
    expect(find.text(l.rename), findsNothing);

    await tester.tap(find.text(l.more).last);
    await tester.pumpAndSettle();
    expect(find.text(l.runtimeConfig), findsOneWidget);
    expect(find.text(l.subscriptionInfo), findsNothing);
  });

  testWidgets('a custom profile lists its final config and no extend', (
    tester,
  ) async {
    final l = currentAppLocalizations;
    await pumpProfiles(tester, profiles: [Profile.custom(label: 'mine')]);

    await openProfileMenu(tester, 'mine');
    expect(find.text(l.runtimeConfig), findsOneWidget);
    expect(find.text(l.extend), findsNothing);
    expect(find.text(l.more), findsNothing);
  });

  testWidgets('a custom profile renames from its menu', (tester) async {
    final l = currentAppLocalizations;
    await pumpProfiles(tester, profiles: [Profile.custom(label: 'mine')]);

    await openProfileMenu(tester, 'mine');
    await tester.tap(find.text(l.rename));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'ours');
    await tester.tap(find.text(l.submit));
    await tester.pumpAndSettle();

    expect(find.text('ours'), findsOneWidget);
    expect(find.text('mine'), findsNothing);
  });

  testWidgets('a profile another one uses as a provider is deleted once '
      'confirmed', (tester) async {
    final action = _RecordingProfilesAction([Profile.normal(label: 'Work')]);
    final home = urlProfile('Home');
    await pumpProfiles(
      tester,
      profiles: [home],
      overrides: [profilesActionProvider.overrideWith(() => action)],
    );

    await openProfileMenu(tester, 'Home');
    await tester.tap(find.text(currentAppLocalizations.delete));
    await tester.pumpAndSettle();

    expect(find.textContaining('Home is still used'), findsOneWidget);
    expect(find.textContaining('used by Work'), findsOneWidget);
    await tester.tap(find.text(currentAppLocalizations.delete));
    await tester.pumpAndSettle();

    expect(action.deleted, [home.id]);
  });

  testWidgets('returning refreshes only the expiry chip on a profile card', (
    tester,
  ) async {
    final active = ValueNotifier(true);
    addTearDown(active.dispose);
    final expires = clock.now().add(const Duration(minutes: 5));
    final profile = urlProfile('Home').copyWith(
      subscriptionInfo: SubscriptionInfo(
        total: 100,
        expire: expires.millisecondsSinceEpoch ~/ 1000,
      ),
    );
    await pumpProfiles(tester, profiles: [profile], isActive: active);
    await tester.pumpAndSettle();
    final chip = find.byType(ExpireChip);
    final label = find.descendant(of: chip, matching: find.byType(Text));
    final scheme = tester.element(chip).colorScheme;
    expect(tester.widget<Text>(label).style!.color, scheme.primary);

    var rebuilds = 0;
    final previous = debugOnRebuildDirtyWidget;
    debugOnRebuildDirtyWidget = (element, _) {
      if (element.widget is CustomScrollView ||
          element.widget is ProfileItem ||
          element.widget is ChipTitle) {
        rebuilds++;
      }
    };
    addTearDown(() => debugOnRebuildDirtyWidget = previous);
    active.value = false;
    await tester.pump();
    await tester.pump(const Duration(minutes: 6));
    expect(tester.widget<Text>(label).style!.color, scheme.primary);
    active.value = true;
    await tester.pumpAndSettle();
    expect(rebuilds, 0);
    expect(tester.widget<Text>(label).style!.color, scheme.error);
  });

  for (final width in [390.0, 1100.0]) {
    for (final (name, index, picker) in [
      ('first', 0, false),
      ('middle', 100, false),
      ('picker', 100, true),
    ]) {
      testWidgets('profiles cache opens after arrival ($name, $width)', (
        tester,
      ) async {
        final profiles = List.generate(200, (i) => urlProfile('profile $i'));
        await pumpProfiles(
          tester,
          profiles: profiles,
          currentProfileId: profiles[index].id,
          picker: picker,
          firstFrameOnly: true,
          size: Size(width, 800),
        );
        final grid = find.byKey(profilesStoreKey);
        final viewport = tester.getRect(grid);
        final cards = find.byType(ProfileItem, skipOffstage: false);
        final initial = cards.evaluate().toSet();
        final selected = find.text(profiles[picker ? 0 : index].label);
        final position = tester.getRect(selected);
        expect(viewport.contains(position.center), isTrue);
        final hidden = initial.where((element) {
          final card = find.byWidget(element.widget, skipOffstage: false);
          return !viewport.overlaps(tester.getRect(card));
        });
        expect(hidden.length, 0);

        var rebuilds = 0;
        final previous = debugOnRebuildDirtyWidget;
        debugOnRebuildDirtyWidget = (element, _) {
          if (initial.contains(element)) rebuilds++;
        };
        addTearDown(() => debugOnRebuildDirtyWidget = previous);
        await tester.pumpAndSettle();
        expect(cards.evaluate().length, greaterThan(initial.length));
        expect(rebuilds, 0);
        expect(tester.getRect(selected), position);
      });
    }
  }

  testWidgets('profiles keep their scroll offset and count on resize', (
    tester,
  ) async {
    final profiles = List.generate(200, (i) => urlProfile('profile $i'));
    final container = await pumpProfiles(
      tester,
      profiles: profiles,
      firstFrameOnly: true,
      size: const Size(390, 800),
    );
    RefreshScrollView grid() =>
        tester.widget<RefreshScrollView>(find.byKey(profilesStoreKey));
    int columns() =>
        ((grid().sliver as SliverGrid).gridDelegate
                as SliverGridDelegateWithFixedCrossAxisCount)
            .crossAxisCount;
    final position = grid().controller.position;
    final initialExtent = position.maxScrollExtent;
    final initialColumns = columns();
    position.jumpTo(400);
    await tester.pumpAndSettle();
    expect(position.maxScrollExtent, initialExtent);
    expect(position.pixels, 400);

    const wide = Size(1100, 800);
    tester.view.physicalSize = wide;
    container.read(viewSizeProvider.notifier).value = wide;
    await tester.pumpAndSettle();
    expect(columns(), greaterThan(initialColumns));
    expect(grid().controller.position, same(position));
    expect(position.maxScrollExtent, lessThan(initialExtent));
    expect(position.pixels, 400);
    expect(grid().semanticChildCount, profiles.length);
  });

  group('the selected profile is revealed', () {
    final profiles = [
      for (var index = 0; index < 40; index++) urlProfile('profile $index'),
    ];
    final selected = profiles[36];

    Rect selectedRect(WidgetTester tester) => tester.getRect(
      find.ancestor(
        of: find.text(selected.label),
        matching: find.byType(ProfileItem),
      ),
    );

    void expectRevealed(WidgetTester tester) {
      final viewport = tester.getRect(find.byKey(profilesStoreKey));
      final rect = selectedRect(tester);
      expect(rect.top, greaterThanOrEqualTo(viewport.top));
      expect(rect.bottom, lessThanOrEqualTo(viewport.bottom));
    }

    testWidgets('in its first frame, which a tab switch snapshots', (
      tester,
    ) async {
      await pumpProfiles(
        tester,
        profiles: profiles,
        currentProfileId: selected.id,
        firstFrameOnly: true,
      );

      expectRevealed(tester);

      await tester.pumpAndSettle();
      expectRevealed(tester);
    });

    testWidgets('not in a picker, whose bar is left empty', (tester) async {
      await pumpProfiles(
        tester,
        profiles: profiles,
        currentProfileId: selected.id,
        picker: true,
      );
      await tester.pumpAndSettle();

      expect(find.text(profiles.first.label), findsOneWidget);
      expect(find.text(selected.label), findsNothing);
      expect(find.byType(AppBarActionButton), findsNothing);
    });

    testWidgets('on first activation if the page was built offstage', (
      tester,
    ) async {
      final active = ValueNotifier(false);
      addTearDown(active.dispose);
      await pumpProfiles(
        tester,
        profiles: profiles,
        currentProfileId: selected.id,
        isActive: active,
      );
      await tester.pumpAndSettle();
      expect(find.text(profiles.first.label), findsOneWidget);
      expect(find.text(selected.label), findsNothing);

      active.value = true;
      await tester.pumpAndSettle();
      expectRevealed(tester);
    });

    testWidgets('switching away and back leaves the cards built', (
      tester,
    ) async {
      final active = ValueNotifier(true);
      addTearDown(active.dispose);
      final container = await pumpProfiles(
        tester,
        profiles: profiles,
        currentProfileId: selected.id,
        isActive: active,
      );
      await tester.pumpAndSettle();
      expectRevealed(tester);

      var builds = 0;
      final previous = debugOnRebuildDirtyWidget;
      debugOnRebuildDirtyWidget = (element, _) {
        if (element.widget is ProfileItem) builds++;
      };
      addTearDown(() => debugOnRebuildDirtyWidget = previous);
      active.value = false;
      await tester.pumpAndSettle();
      active.value = true;
      await tester.pumpAndSettle();
      expect(builds, 0);
      expectRevealed(tester);

      container
          .read(profilesProvider.notifier)
          .updateProfile(
            selected.id,
            (profile) => profile.copyWith(label: 'Updated profile'),
          );
      await tester.pumpAndSettle();
      expect(builds, greaterThan(0));
      expect(find.text('Updated profile'), findsOneWidget);
    });

    testWidgets('not when the kept page becomes active again', (tester) async {
      final isActive = ValueNotifier(true);
      addTearDown(isActive.dispose);
      await pumpProfiles(
        tester,
        profiles: profiles,
        currentProfileId: selected.id,
        isActive: isActive,
      );
      await tester.pumpAndSettle();

      isActive.value = false;
      await tester.pump();
      final scrollable = tester.state<ScrollableState>(
        find.descendant(
          of: find.byKey(profilesStoreKey),
          matching: find.byType(Scrollable),
        ),
      );
      scrollable.position.jumpTo(0);
      await tester.pumpAndSettle();
      expect(find.text(selected.label), findsNothing);

      isActive.value = true;
      await tester.pumpAndSettle();

      expect(scrollable.position.pixels, 0);
      expect(find.text(selected.label), findsNothing);
    });
  });
}
