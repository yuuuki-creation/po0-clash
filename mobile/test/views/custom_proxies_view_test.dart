import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/profiles/custom/custom_proxies.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';

import '../helpers/core_mocks.dart';
import '../helpers/custom_profile_fakes.dart';
import '../helpers/glyph_finders.dart';
import '../helpers/test_app.dart';

class _TestProfilesAction extends ProfilesAction {
  _TestProfilesAction({this.users = const []});

  final List<Profile> users;

  @override
  Future<List<Profile>> proxyUsers(Set<String> names) async => users;
}

void _setViewport(WidgetTester tester, [Size size = const Size(1000, 900)]) {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

Future<RecordingCustomProxies> _pumpView(
  WidgetTester tester, {
  required List<CustomProxy> initial,
  List<Profile> users = const [],
  Size size = const Size(1000, 900),
}) async {
  _setViewport(tester, size);
  final proxies = RecordingCustomProxies(initial);
  final mocks = coreMocks();
  when(
    () => mocks.api.validateProxies(any()),
  ).thenAnswer((_) async => const {});
  final container = ProviderContainer(
    overrides: [
      coreHandlerProvider.overrideWithValue(mocks.controller),
      customProxiesProvider.overrideWith(() => proxies),
      customGroupNamesProvider.overrideWith((_) => Stream.value(const {})),
      profilesActionProvider.overrideWith(
        () => _TestProfilesAction(users: users),
      ),
      clashProvidersActionProvider.overrideWith(
        RecordingClashProvidersAction.new,
      ),
    ],
  );
  addTearDown(container.dispose);
  globalState.container = container;
  container.read(viewSizeProvider.notifier).update((_) => size);

  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: const TestApp(child: CustomProxiesView()),
    ),
  );
  await tester.pump();
  await tester.pumpAndSettle();
  return proxies;
}

void main() {
  setUpAll(() {
    registerFallbackValue(<Map<String, dynamic>>[]);
  });

  group('CustomProxiesView list', () {
    final sample = [
      const CustomProxy(
        id: 1,
        definition: {
          'name': 'HK-Alpha',
          'type': 'ss',
          'server': 'hk.example.com',
          'port': 443,
          'cipher': 'aes-128-gcm',
          'password': 'secret-password',
        },
      ),
      const CustomProxy(
        id: 2,
        definition: {
          'name': 'JP-Beta',
          'type': 'vless',
          'server': 'jp.example.com',
          'port': 443,
          'uuid': '00000000-0000-0000-0000-000000000000',
        },
      ),
      const CustomProxy(
        id: 3,
        definition: {
          'name': 'US-Gamma',
          'type': 'trojan',
          'server': 'us.example.com',
          'port': 443,
          'password': 'pw',
        },
      ),
    ];

    testWidgets('search filters proxies and disables reorder while searching', (
      tester,
    ) async {
      await _pumpView(tester, initial: sample);
      expect(find.byType(SliverPrismReorderableList), findsOneWidget);

      await tester.tap(find.byGlyph(AppGlyphs.search));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), 'JP-Beta');
      await tester.pumpAndSettle();

      expect(
        find.descendant(
          of: find.byType(DecorationListItem),
          matching: find.text('JP-Beta'),
        ),
        findsOneWidget,
      );
      expect(find.text('HK-Alpha'), findsNothing);
      expect(find.text('US-Gamma'), findsNothing);
      expect(find.byType(SliverPrismReorderableList), findsNothing);
      expect(find.byType(SliverPrismList), findsOneWidget);

      await tester.enterText(find.byType(TextField), 'no-match-xyz');
      await tester.pumpAndSettle();
      expect(
        find.text(currentAppLocalizations.noSearchResults),
        findsOneWidget,
      );

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets(
      'selection supports select-all and delete with in-use warning',
      (tester) async {
        final profile = Profile.custom(label: 'Work Profile');
        final proxies = await _pumpView(
          tester,
          initial: sample,
          users: [profile],
        );
        final l10n = currentAppLocalizations;

        await tester.tap(find.byType(Checkbox).first);
        await tester.pump();
        expect(find.byTooltip(l10n.selectAll), findsOneWidget);
        expect(find.byTooltip(l10n.delete), findsOneWidget);

        await tester.tap(find.byTooltip(l10n.selectAll));
        await tester.pump();
        await tester.tap(find.byTooltip(l10n.delete));
        await tester.pumpAndSettle();

        expect(find.textContaining('Work Profile'), findsOneWidget);
        await tester.tap(find.widgetWithText(TextButton, l10n.delete));
        await tester.pumpAndSettle();

        expect(proxies.deleted.single, {1, 2, 3});
        expect(find.text('HK-Alpha'), findsNothing);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets(
      'deleting while searching removes only visible selected items and keeps hidden selections',
      (tester) async {
        final proxies = await _pumpView(tester, initial: sample);
        final l10n = currentAppLocalizations;

        final checkboxes = find.byType(Checkbox);
        await tester.tap(checkboxes.at(0));
        await tester.pump();
        await tester.tap(checkboxes.at(1));
        await tester.pump();

        await tester.tap(find.byGlyph(AppGlyphs.search));
        await tester.pumpAndSettle();
        await tester.enterText(find.byType(TextField), 'JP-Beta');
        await tester.pumpAndSettle();

        await tester.tap(find.byTooltip(l10n.delete));
        await tester.pumpAndSettle();
        await tester.tap(find.widgetWithText(TextButton, l10n.delete));
        await tester.pumpAndSettle();

        expect(proxies.deleted.single, {2});

        await tester.enterText(find.byType(TextField), '');
        await tester.pumpAndSettle();

        expect(find.text('HK-Alpha'), findsOneWidget);
        expect(find.text('JP-Beta'), findsNothing);
        expect(
          tester.widget<Checkbox>(find.byType(Checkbox).first).value,
          true,
        );

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets('editing one proxy does not rebuild unaffected rows', (
      tester,
    ) async {
      final many = [
        for (var i = 0; i < 60; i++)
          CustomProxy(
            id: i + 1,
            definition: {
              'name': 'Node-${i.toString().padLeft(2, '0')}',
              'type': 'ss',
              'server': 'n$i.example.com',
              'port': 443,
            },
          ),
      ];
      final proxies = await _pumpView(
        tester,
        initial: many,
        size: const Size(500, 600),
      );
      expect(find.text('Node-00'), findsOneWidget);
      expect(find.text('Node-59'), findsNothing);

      var rebuilt = 0;
      final prev = debugOnRebuildDirtyWidget;
      debugOnRebuildDirtyWidget = (element, _) {
        if (element.widget is DecorationListItem) {
          rebuilt++;
        }
      };
      addTearDown(() => debugOnRebuildDirtyWidget = prev);

      proxies.put(
        many[0].copyWith(
          definition: {...many[0].definition, 'name': 'Node-00-Renamed'},
        ),
      );
      await tester.pump();

      expect(find.text('Node-00-Renamed'), findsOneWidget);
      expect(rebuilt, 1);

      await tester.pumpWidget(const SizedBox.shrink());
    });
  });

  group('CustomProxiesView form controls', () {
    testWidgets('the keyboard corrects and learns the node name only', (
      tester,
    ) async {
      await _pumpView(
        tester,
        initial: const [
          CustomProxy(
            id: 1,
            definition: {
              'name': 'VLESS-Node',
              'type': 'vless',
              'server': 'vless.example.com',
              'port': 443,
              'uuid': '00000000-0000-0000-0000-000000000000',
            },
          ),
        ],
        size: const Size(600, 1000),
      );
      await tester.tap(find.text('VLESS-Node'));
      await tester.pumpAndSettle();

      final l10n = currentAppLocalizations;
      for (final (title, helped) in [
        (l10n.name, true),
        (l10n.server, false),
        (l10n.port, false),
        ('UUID', false),
      ]) {
        final field = tester.widget<EditableText>(
          find.descendant(
            of: find.widgetWithText(FormRow, title),
            matching: find.byType(EditableText),
          ),
        );
        expect(field.autocorrect, helped, reason: title);
        expect(field.enableIMEPersonalizedLearning, helped, reason: title);
        expect(field.obscureText, isFalse, reason: title);
      }

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('a revealed secret still keeps the keyboard from learning', (
      tester,
    ) async {
      await _pumpView(
        tester,
        initial: const [
          CustomProxy(
            id: 1,
            definition: {
              'name': 'WG-Node',
              'type': 'wireguard',
              'server': 'wg.example.com',
              'port': 51820,
              'private-key': 'my-private-key',
            },
          ),
        ],
        size: const Size(600, 1000),
      );
      final l10n = currentAppLocalizations;
      await tester.tap(find.text('WG-Node'));
      await tester.pumpAndSettle();

      final row = find.widgetWithText(FormRow, l10n.privateKey);
      await tester.tap(
        find.descendant(of: row, matching: find.byTooltip(l10n.showPassword)),
      );
      await tester.pump();

      final field = tester.widget<EditableText>(
        find.descendant(of: row, matching: find.byType(EditableText)),
      );
      expect(field.obscureText, isFalse);
      expect(field.autocorrect, isFalse);
      expect(field.enableSuggestions, isFalse);
      expect(field.enableIMEPersonalizedLearning, isFalse);

      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets(
      'secret field toggles obscureText and options can be added and removed',
      (tester) async {
        final initial = [
          const CustomProxy(
            id: 1,
            definition: {
              'name': 'SS-Node',
              'type': 'ss',
              'server': 'ss.example.com',
              'port': 443,
              'cipher': 'aes-128-gcm',
              'password': 'my-secret-password',
            },
          ),
        ];
        await _pumpView(tester, initial: initial, size: const Size(600, 1000));
        final l10n = currentAppLocalizations;

        await tester.tap(find.text('SS-Node'));
        await tester.pumpAndSettle();

        final passwordField = find.descendant(
          of: find.widgetWithText(FormRow, l10n.password),
          matching: find.byType(EditableText),
        );
        expect(tester.widget<EditableText>(passwordField).obscureText, isTrue);

        await tester.tap(find.byTooltip(l10n.showPassword));
        await tester.pump();
        expect(tester.widget<EditableText>(passwordField).obscureText, isFalse);

        await tester.tap(find.byTooltip(l10n.hidePassword));
        await tester.pump();
        expect(tester.widget<EditableText>(passwordField).obscureText, isTrue);

        await tester.scrollUntilVisible(
          find.text(l10n.addSettingEntry),
          200,
          scrollable: find
              .ancestor(
                of: find.widgetWithText(FormRow, l10n.port),
                matching: find.byType(Scrollable),
              )
              .first,
        );
        await Scrollable.ensureVisible(
          tester.element(find.text(l10n.addSettingEntry)),
          alignment: 0.5,
        );
        await tester.pumpAndSettle();
        await tester.tap(find.text(l10n.addSettingEntry));
        await tester.pumpAndSettle();
        await tester.tap(find.text('TCP Fast Open'));
        await tester.pumpAndSettle();
        await tester.pageBack();
        await tester.pumpAndSettle();

        expect(find.widgetWithText(FormRow, 'TCP Fast Open'), findsOneWidget);

        await tester.tap(
          find.descendant(
            of: find.widgetWithText(FormRow, 'TCP Fast Open'),
            matching: find.byType(EntryButton),
          ),
        );
        await tester.pumpAndSettle();
        expect(find.widgetWithText(FormRow, 'TCP Fast Open'), findsNothing);

        await tester.pumpWidget(const SizedBox.shrink());
      },
    );

    testWidgets('removing WebSocket headers keeps the separate Host', (
      tester,
    ) async {
      final proxies = await _pumpView(
        tester,
        initial: const [
          CustomProxy(
            id: 1,
            definition: {
              'name': 'WS-Node',
              'type': 'vless',
              'server': 'ws.example.com',
              'port': 443,
              'uuid': '00000000-0000-0000-0000-000000000000',
              'network': 'ws',
              'ws-opts': {
                'headers': {'Host': 'h.test', 'X': 'v'},
              },
            },
          ),
        ],
        size: const Size(600, 1200),
      );
      final l10n = currentAppLocalizations;
      await tester.tap(find.text('WS-Node'));
      await tester.pumpAndSettle();
      final headers = find.widgetWithText(
        FormRow,
        l10n.transportHeaders('WebSocket'),
      );
      await tester.ensureVisible(headers);
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(of: headers, matching: find.byType(EntryButton)),
      );
      await tester.pumpAndSettle();
      expect(headers, findsNothing);
      await tester.tap(find.byTooltip(l10n.save));
      await tester.pumpAndSettle();

      expect(proxies.saved.single.definition['ws-opts'], {
        'headers': {'Host': 'h.test'},
      });
    });

    testWidgets('list field sub-editor adds and deletes values', (
      tester,
    ) async {
      final initial = [
        const CustomProxy(
          id: 1,
          definition: {
            'name': 'Trojan-Node',
            'type': 'trojan',
            'server': 'tr.example.com',
            'port': 443,
            'password': 'pw',
            'alpn': ['h2'],
          },
        ),
      ];
      final proxies = await _pumpView(
        tester,
        initial: initial,
        size: const Size(600, 1000),
      );
      final l10n = currentAppLocalizations;

      await tester.tap(find.text('Trojan-Node'));
      await tester.pumpAndSettle();

      final alpnRow = find.widgetWithText(FormRow, 'ALPN');
      await tester.scrollUntilVisible(
        alpnRow,
        200,
        scrollable: find
            .ancestor(
              of: find.widgetWithText(FormRow, l10n.port),
              matching: find.byType(Scrollable),
            )
            .first,
      );
      await tester.tap(alpnRow);
      await tester.pumpAndSettle();

      expect(find.text('h2'), findsOneWidget);
      await tester.tap(
        find.descendant(
          of: find.byType(ListEditorPage<String, String>),
          matching: find.byTooltip(l10n.add),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byType(PopupMenu),
          matching: find.text(l10n.add),
        ),
      );
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).last, 'http/1.1');
      await tester.tap(find.widgetWithText(TextButton, l10n.confirm));
      await tester.pumpAndSettle();

      expect(find.text('http/1.1'), findsOneWidget);

      final listPage = find.byType(ListEditorPage<String, String>);
      await tester.tap(
        find.descendant(of: listPage, matching: find.byType(Checkbox)).first,
      );
      await tester.pump();
      await tester.tap(
        find.descendant(of: listPage, matching: find.byTooltip(l10n.delete)),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.widgetWithText(TextButton, l10n.delete));
      await tester.pumpAndSettle();

      expect(find.text('h2'), findsNothing);
      expect(find.text('http/1.1'), findsOneWidget);

      await tester.pageBack();
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip(l10n.save));
      await tester.pumpAndSettle();

      expect(proxies.saved.single.definition['alpn'], ['http/1.1']);

      await tester.pumpWidget(const SizedBox.shrink());
    });
  });
}
