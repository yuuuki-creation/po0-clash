import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/pages/editor.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/profiles/custom/custom_proxies.dart';
import 'package:fl_clash/views/profiles/custom/custom_proxy_pem_field.dart';
import 'package:fl_clash/views/profiles/custom/rules.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:yaml/yaml.dart';

import '../helpers/core_mocks.dart';
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';
import 'package:prism_ui/prism_ui.dart';

class _RecordingRules extends ProfileRules {
  final List<Rule> initial;
  final replaced = <List<Rule>>[];

  _RecordingRules(this.initial);

  @override
  Stream<List<Rule>> build(int profileId) => Stream.value(initial);

  @override
  void setAll(List<Rule> rules) => replaced.add(rules);
}

class _RecordingCustomProxies extends CustomProxies {
  final List<CustomProxy> initial;
  final saved = <CustomProxy>[];
  final replaced = <List<CustomProxy>>[];

  _RecordingCustomProxies(this.initial);

  @override
  Stream<List<CustomProxy>> build() => Stream.value(initial);

  @override
  void put(CustomProxy proxy) => saved.add(proxy);

  @override
  void setAll(List<CustomProxy> proxies) => replaced.add(proxies);
}

class _IdleClashProvidersAction extends ClashProvidersAction {
  @override
  Future<void> applyIfReferenced(
    ProviderKind kind,
    Set<String> labels, {
    bool force = false,
  }) async {}
}

void _setViewport(WidgetTester tester) {
  tester.view.physicalSize = const Size(1400, 1000);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

/// The editor's loading indicator schedules its next morph past unmount.
Future<void> _unmount(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox.shrink());
  await tester.pump(const Duration(seconds: 1));
}

Future<({EditorPage editor, BuildContext context})> _openEditor(
  WidgetTester tester,
  Finder button,
) async {
  final ready = editorNativeReady;
  editorNativeReady = () => false;
  addTearDown(() => editorNativeReady = ready);
  await tester.tap(button);
  await tester.pumpAndSettle();
  return (
    editor: tester.widget<EditorPage>(find.byType(EditorPage)),
    context: tester.element(find.byType(EditorPage)),
  );
}

Finder _menuItem(String label) =>
    find.descendant(of: find.byType(PopupMenu), matching: find.text(label));

Future<({EditorPage editor, BuildContext context})> _openListEditor(
  WidgetTester tester,
) async {
  await tester.tap(find.byTooltip(currentAppLocalizations.add));
  await tester.pumpAndSettle();
  return _openEditor(tester, _menuItem(currentAppLocalizations.quickEdit));
}

void main() {
  setUpAll(() {
    registerFallbackValue(<Map<String, dynamic>>[]);
    registerFallbackValue(<String>[]);
  });

  group('rule list', () {
    Future<_RecordingRules> pumpRules(WidgetTester tester) async {
      _setViewport(tester);
      final profile = Profile.custom();
      final notifier = _RecordingRules([
        Rule.parse('DOMAIN,a.com,DIRECT', id: 1).copyWith(order: '1'),
        Rule.parse('MATCH,DIRECT', id: 2).copyWith(order: '2'),
      ]);
      final container = ProviderContainer(
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          profileRulesProvider.overrideWith2((_) => notifier),
          customProfileDataProvider(
            profile.id,
          ).overrideWithValue(const CustomProfileData(ruleTargets: {'DIRECT'})),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container
          .read(viewSizeProvider.notifier)
          .update((_) => const Size(1400, 1000));

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(child: CustomRulesView(profile.id)),
        ),
      );
      await tester.pump();
      return notifier;
    }

    testWidgets('opens every rule as a YAML list and applies it on exit', (
      tester,
    ) async {
      final notifier = await pumpRules(tester);
      final (:editor, :context) = await _openListEditor(tester);

      expect(editor.content, '- DOMAIN,a.com,DIRECT\n- MATCH,DIRECT\n');

      final popped = await tester.runAsync(
        () => editor.onPop!(
          context,
          editor.title,
          EditorContent.text('- DOMAIN,b.com,DIRECT\n${editor.content}'),
        ),
      );

      expect(popped, isTrue);
      final rules = notifier.replaced.single;
      expect(rules.map((rule) => rule.rawValue), [
        'DOMAIN,b.com,DIRECT',
        'DOMAIN,a.com,DIRECT',
        'MATCH,DIRECT',
      ]);
      expect(rules.skip(1).map((rule) => rule.id), [1, 2]);
    });

    testWidgets('a save reads the rules away from the UI isolate', (
      tester,
    ) async {
      final notifier = await pumpRules(tester);
      final (:editor, :context) = await _openListEditor(tester);

      final popped = editor.onPop!(
        context,
        editor.title,
        EditorContent.text('- DOMAIN,b.com,DIRECT\n${editor.content}'),
      );
      await tester.pump();
      await tester.pump();
      expect(notifier.replaced, isEmpty);

      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 300)),
      );
      await tester.pump();
      expect(await popped, isTrue);
      expect(notifier.replaced.single, hasLength(3));
    });

    testWidgets('drops the SUB-RULE lines', (tester) async {
      final notifier = await pumpRules(tester);
      final (:editor, :context) = await _openListEditor(tester);

      final popped = await tester.runAsync(
        () => editor.onPop!(
          context,
          editor.title,
          EditorContent.text(
            '- SUB-RULE,(NETWORK,tcp),streaming\n${editor.content}',
          ),
        ),
      );

      expect(popped, isTrue);
      expect(notifier.replaced.single.map((rule) => rule.rawValue), [
        'DOMAIN,a.com,DIRECT',
        'MATCH,DIRECT',
      ]);
    });

    testWidgets('names the line of a rule the form would refuse', (
      tester,
    ) async {
      final notifier = await pumpRules(tester);
      final (:editor, :context) = await _openListEditor(tester);

      final popped = editor.onPop!(
        context,
        editor.title,
        const EditorContent.text('- MATCH,DIRECT\n- DST-PORT,http,DIRECT\n'),
      );
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 300)),
      );
      await tester.pump();
      await tester.pump();

      expect(
        find.textContaining(
          currentAppLocalizations.lineIssueTip(
            2,
            currentAppLocalizations.invalidRangeContent,
          ),
        ),
        findsOneWidget,
      );
      await tester.tap(find.text(currentAppLocalizations.cancel));
      await tester.pump();
      expect(await popped, isFalse);
      expect(notifier.replaced, isEmpty);
    });

    testWidgets('a single rule has no quick edit of its own', (tester) async {
      await pumpRules(tester);
      await tester.tap(find.byType(RuleItem).first);
      await tester.pumpAndSettle();

      final form = find.byType(NestedFormSheet<Rule>);
      expect(
        find.descendant(
          of: form,
          matching: find.widgetWithText(
            TextButton,
            currentAppLocalizations.save,
          ),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: form,
          matching: find.byTooltip(currentAppLocalizations.quickEdit),
        ),
        findsNothing,
      );
    });
  });

  group('custom proxies', () {
    late CoreMocks mocks;

    setUp(() {
      mocks = coreMocks();
      when(
        () => mocks.api.validateProxies(any()),
      ).thenAnswer((_) async => const {});
    });

    void decodesTo(Map<String, List<Map<String, dynamic>>> proxiesByLink) {
      when(() => mocks.api.decodeLinks(any())).thenAnswer(
        (invocation) async => [
          for (final link in invocation.positionalArguments.first as List)
            proxiesByLink[link] ?? const [],
        ],
      );
    }

    Future<_RecordingCustomProxies> pumpProxies(
      WidgetTester tester,
      List<CustomProxy> initial,
    ) async {
      _setViewport(tester);
      final proxies = _RecordingCustomProxies(initial);
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(mocks.controller),
          customGroupNamesProvider.overrideWith(
            (_) => Stream.value(const <String>{}),
          ),
          customProxiesProvider.overrideWith(() => proxies),
          clashProvidersActionProvider.overrideWith(
            _IdleClashProvidersAction.new,
          ),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      setTestView(tester, const Size(500, 1000));
      container.read(viewSizeProvider.notifier).value = const Size(500, 1000);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(child: CustomProxiesView()),
        ),
      );
      await tester.pump();
      return proxies;
    }

    CustomProxy readForm(WidgetTester tester) {
      return ProviderScope.containerOf(
        tester.element(
          find.byType(NestedFormSheet<CustomProxy>, skipOffstage: false),
        ),
      ).read(customProxyProvider);
    }

    Finder formQuickEdit() => find.descendant(
      of: find.byType(NestedFormSheet<CustomProxy>),
      matching: find.byTooltip(currentAppLocalizations.quickEdit),
    );

    Finder linkField() => find.descendant(
      of: find.byType(AlertDialog),
      matching: find.byType(TextField),
    );

    Future<void> confirm(WidgetTester tester) async {
      await tester.tap(find.text(currentAppLocalizations.confirm));
      await tester.pumpAndSettle();
    }

    testWidgets('the list edits every proxy as share links in the editor and '
        'keeps the ones whose link is unchanged', (tester) async {
      const home = CustomProxy(
        id: 1,
        definition: {'name': 'Home', 'type': 'ss', 'server': 'a.example'},
      );
      const wireGuard = CustomProxy(
        id: 2,
        definition: {'name': 'WG', 'type': 'wireguard'},
      );
      when(
        () => mocks.api.encodeLinks(any()),
      ).thenAnswer((_) async => ['ss://home#Home', '']);
      decodesTo({
        'vless://new#New': [
          {'name': 'New', 'type': 'vless', 'server': 'n.example', 'port': 1},
        ],
      });
      final proxies = await pumpProxies(tester, const [home, wireGuard]);
      final (:editor, :context) = await _openListEditor(tester);

      expect(editor.content, 'ss://home#Home');

      final popped = await editor.onPop!(
        context,
        editor.title,
        const EditorContent.text('ss://home#Home\nvless://new#New'),
      );

      expect(popped, isTrue);
      final next = proxies.replaced.single;
      expect(next.map((proxy) => proxy.name), ['Home', 'WG', 'New']);
      expect(next.take(2), [home, wireGuard]);
      verify(() => mocks.api.decodeLinks(['vless://new#New'])).called(1);

      await _unmount(tester);
    });

    testWidgets('a renamed line asks before it drops the proxy it replaces', (
      tester,
    ) async {
      const home = CustomProxy(
        id: 1,
        definition: {'name': 'Home', 'type': 'ss', 'server': 'a.example'},
      );
      when(
        () => mocks.api.encodeLinks(any()),
      ).thenAnswer((_) async => ['ss://home#Home']);
      decodesTo({
        'ss://home#Away': [
          {'name': 'Away', 'type': 'ss', 'server': 'a.example'},
        ],
      });
      final proxies = await pumpProxies(tester, const [home]);
      final (:editor, :context) = await _openListEditor(tester);
      final prompt = currentAppLocalizations.proxiesReplacedTip('Home', 'Away');

      var popped = editor.onPop!(
        context,
        editor.title,
        const EditorContent.text('ss://home#Away'),
      );
      await tester.pumpAndSettle();
      expect(find.text(prompt), findsOneWidget);
      await tester.tap(find.text(currentAppLocalizations.cancel));
      await tester.pumpAndSettle();
      expect(await popped, isFalse);
      expect(proxies.replaced, isEmpty);

      popped = editor.onPop!(
        context,
        editor.title,
        const EditorContent.text('ss://home#Away'),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text(currentAppLocalizations.confirm));
      await tester.pumpAndSettle();
      expect(await popped, isTrue);
      expect(proxies.replaced.single.map((proxy) => proxy.name), ['Away']);

      await _unmount(tester);
    });

    testWidgets('a line the core cannot read is named and nothing is stored', (
      tester,
    ) async {
      when(() => mocks.api.encodeLinks(any())).thenAnswer((_) async => []);
      decodesTo({});
      final proxies = await pumpProxies(tester, const []);
      final (:editor, :context) = await _openListEditor(tester);

      final popped = editor.onPop!(
        context,
        editor.title,
        const EditorContent.text('\nhello'),
      );
      await tester.pump();
      await tester.pump();

      expect(
        find.textContaining(
          currentAppLocalizations.lineIssueTip(
            2,
            currentAppLocalizations.shareLinksInvalid,
          ),
        ),
        findsOneWidget,
      );
      await tester.tap(find.text(currentAppLocalizations.cancel));
      await tester.pump();
      expect(await popped, isFalse);
      expect(proxies.replaced, isEmpty);

      await _unmount(tester);
    });

    testWidgets('the keyboard neither corrects nor learns a quick edit link', (
      tester,
    ) async {
      when(() => mocks.api.encodeLinks(any())).thenAnswer((_) async => ['']);
      await pumpProxies(tester, const []);
      await tester.tap(find.byTooltip(currentAppLocalizations.add));
      await tester.pumpAndSettle();
      await tester.tap(_menuItem(currentAppLocalizations.add));
      await tester.pumpAndSettle();
      await tester.tap(formQuickEdit());
      await tester.pumpAndSettle();

      final field = tester.widget<EditableText>(
        find.descendant(of: linkField(), matching: find.byType(EditableText)),
      );
      expect(field.autocorrect, isFalse);
      expect(field.enableIMEPersonalizedLearning, isFalse);
      expect(field.enableSuggestions, isTrue);

      await _unmount(tester);
    });

    testWidgets('a new proxy fills its form from a link in quick edit', (
      tester,
    ) async {
      when(() => mocks.api.encodeLinks(any())).thenAnswer((_) async => ['']);
      decodesTo({
        'vless://u-1@b.example:443': [
          {
            'name': '',
            'type': 'vless',
            'server': 'b.example',
            'port': 443,
            'uuid': 'u-1',
          },
        ],
        'c3M6Ly9h': [
          {'name': 'a', 'type': 'ss'},
          {'name': 'b', 'type': 'ss'},
        ],
      });
      await pumpProxies(tester, const []);
      await tester.tap(find.byTooltip(currentAppLocalizations.add));
      await tester.pumpAndSettle();
      await tester.tap(_menuItem(currentAppLocalizations.add));
      await tester.pumpAndSettle();
      await tester.tap(formQuickEdit());
      await tester.pumpAndSettle();

      expect(find.byType(EditorPage), findsNothing);
      expect(tester.widget<TextField>(linkField()).controller!.text, isEmpty);

      await tester.enterText(linkField(), 'c3M6Ly9h');
      await confirm(tester);
      expect(
        find.text(currentAppLocalizations.singleShareLinkOnly),
        findsOneWidget,
      );

      await tester.enterText(linkField(), ' vless://u-1@b.example:443\n');
      await confirm(tester);

      expect(find.byType(AlertDialog), findsNothing);
      expect(readForm(tester).id, -1);
      expect(readForm(tester).definition, {
        'name': 'b.example',
        'type': 'vless',
        'server': 'b.example',
        'port': 443,
        'uuid': 'u-1',
      });
      expect(find.text('u-1'), findsOneWidget);

      await tester.pump(const Duration(seconds: 1));
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('an existing proxy opens its own link, keeps itself when the '
        'link is left alone, and keeps its name for a link without one', (
      tester,
    ) async {
      const mine = CustomProxy(
        id: 1,
        definition: {
          'name': 'Mine',
          'type': 'socks5',
          'server': 'a.example',
          'port': 1080,
          'dialer-proxy': 'Relay',
        },
      );
      when(
        () => mocks.api.encodeLinks(any()),
      ).thenAnswer((_) async => ['socks5://a.example:1080#Mine']);
      decodesTo({
        'trojan://pw@c.example:443': [
          {
            'name': '',
            'type': 'trojan',
            'server': 'c.example',
            'port': 443,
            'password': 'pw',
          },
        ],
      });
      await pumpProxies(tester, const [mine]);
      await tester.tap(find.text('Mine'));
      await tester.pumpAndSettle();
      await tester.tap(formQuickEdit());
      await tester.pumpAndSettle();

      expect(
        tester.widget<TextField>(linkField()).controller!.text,
        'socks5://a.example:1080#Mine',
      );
      await confirm(tester);

      expect(find.byType(AlertDialog), findsNothing);
      expect(readForm(tester), mine);
      verifyNever(() => mocks.api.decodeLinks(any()));

      await tester.tap(formQuickEdit());
      await tester.pumpAndSettle();
      await tester.enterText(linkField(), 'trojan://pw@c.example:443');
      await confirm(tester);

      expect(readForm(tester).id, 1);
      expect(readForm(tester).definition, {
        'name': 'Mine',
        'type': 'trojan',
        'server': 'c.example',
        'port': 443,
        'password': 'pw',
      });

      await tester.pump(const Duration(seconds: 1));
      await tester.pumpWidget(const SizedBox.shrink());
    });

    testWidgets('the form asks for the credentials its type reads', (
      tester,
    ) async {
      final proxies = await pumpProxies(tester, const [
        CustomProxy(
          id: 1,
          definition: {
            'name': 'Sock',
            'type': 'socks5',
            'server': 'a.example',
            'port': 1080,
            'username': 'me',
          },
        ),
      ]);
      await tester.tap(find.text('Sock'));
      await tester.pumpAndSettle();
      final password = find.descendant(
        of: find.widgetWithText(FormRow, currentAppLocalizations.password),
        matching: find.byType(EditableText),
      );

      expect(find.text('me'), findsOneWidget);
      expect(find.text('UUID'), findsNothing);
      expect(tester.widget<EditableText>(password).obscureText, isTrue);

      await tester.ensureVisible(
        find.byTooltip(currentAppLocalizations.showPassword),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip(currentAppLocalizations.showPassword));
      await tester.pump();
      expect(tester.widget<EditableText>(password).obscureText, isFalse);

      await tester.enterText(password, 'secret');
      await tester.tap(find.byTooltip(currentAppLocalizations.save));
      await tester.pumpAndSettle();

      expect(
        proxies.saved.single.definition,
        allOf(
          containsPair('username', 'me'),
          containsPair('password', 'secret'),
        ),
      );
    });

    testWidgets('a vmess proxy asks for a UUID and no password', (
      tester,
    ) async {
      await pumpProxies(tester, const [
        CustomProxy(id: 1, definition: {'name': 'Vm', 'type': 'vmess'}),
      ]);
      await tester.tap(find.text('Vm'));
      await tester.pumpAndSettle();

      expect(find.text('UUID'), findsOneWidget);
      expect(find.text(currentAppLocalizations.password), findsNothing);
      expect(find.text(currentAppLocalizations.username), findsNothing);
    });

    testWidgets('the form picks the values a type requires and adds the '
        'options it reads one at a time', (tester) async {
      final proxies = await pumpProxies(tester, const [
        CustomProxy(
          id: 1,
          definition: {
            'name': 'Ss',
            'type': 'ss',
            'server': 'a.example',
            'port': 8388,
            'password': 'pw',
          },
        ),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      final l10n = currentAppLocalizations;
      Finder row(String title) =>
          find.ancestor(of: find.text(title), matching: find.byType(FormRow));
      Finder offered(String title) => find.descendant(
        of: find.byWidgetPredicate((widget) => widget is SelectionSheet),
        matching: find.text(title),
      );
      Future<void> tapRow(String title) async {
        await tester.ensureVisible(row(title).first);
        await tester.tap(row(title).first);
        await tester.pumpAndSettle();
      }

      Future<void> add(String title) async {
        await tapRow(l10n.addSettingEntry);
        await tester.tap(offered(title));
        await tester.pumpAndSettle();
        await tester.pageBack();
        await tester.pumpAndSettle();
      }

      await tester.tap(find.text('Ss'));
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: row(l10n.cipher),
          matching: find.text(l10n.required),
        ),
        findsOneWidget,
      );
      await tapRow(l10n.cipher);
      await tester.tap(find.text('aes-256-gcm'));
      await tester.pumpAndSettle();
      expect(readForm(tester).definition['cipher'], 'aes-256-gcm');

      await tapRow(l10n.addSettingEntry);
      expect(offered('UDP over TCP'), findsOneWidget);
      expect(offered(l10n.network), findsNothing);
      await tester.pageBack();
      await tester.pumpAndSettle();
      await add('UDP over TCP');
      expect(readForm(tester).definition['udp-over-tcp'], isTrue);

      await tapRow(l10n.proxyType);
      await tester.tap(find.text('vless'));
      await tester.pumpAndSettle();
      expect(row(l10n.cipher), findsNothing);
      expect(row('UDP over TCP'), findsNothing);
      expect(
        readForm(tester).definition.keys,
        isNot(anyOf(contains('cipher'), contains('udp-over-tcp'))),
      );

      await add(l10n.network);
      expect(readForm(tester).definition['network'], 'tcp');
      await tapRow(l10n.addSettingEntry);
      expect(offered('WebSocket Path'), findsNothing);
      await tester.pageBack();
      await tester.pumpAndSettle();
      await tapRow(l10n.network);
      await tester.tap(find.text('ws'));
      await tester.pumpAndSettle();
      expect(row('WebSocket Path'), findsOneWidget);
      await tester.enterText(
        find.descendant(
          of: row('WebSocket Host'),
          matching: find.byType(EditableText),
        ),
        'cdn.example',
      );
      expect(readForm(tester).definition['ws-opts'], {
        'headers': {'Host': 'cdn.example'},
      });

      await tapRow(l10n.network);
      await tester.tap(find.text('grpc'));
      await tester.pumpAndSettle();
      expect(row('WebSocket Host'), findsNothing);
      expect(readForm(tester).definition.containsKey('ws-opts'), isFalse);
      await tester.tap(
        find.descendant(
          of: row('gRPC Service Name'),
          matching: find.byTooltip(l10n.remove),
        ),
      );
      await tester.pumpAndSettle();
      expect(row('gRPC Service Name'), findsNothing);

      await tester.tap(find.byTooltip(l10n.save));
      await tester.pumpAndSettle();
      expect(
        proxies.saved.single.definition,
        allOf(
          containsPair('type', 'vless'),
          containsPair('network', 'grpc'),
          isNot(contains('ws-opts')),
        ),
      );
    });

    Finder formRow(String title) =>
        find.ancestor(of: find.text(title), matching: find.byType(FormRow));

    Future<void> tapFormRow(WidgetTester tester, String title) async {
      await tester.ensureVisible(formRow(title).first);
      await tester.pumpAndSettle();
      await tester.tap(formRow(title).first);
      await tester.pumpAndSettle();
    }

    Future<void> addOption(WidgetTester tester, String title) async {
      await tapFormRow(tester, currentAppLocalizations.addSettingEntry);
      final sheet = find.byWidgetPredicate(
        (widget) => widget is SelectionSheet,
      );
      final offered = find.descendant(of: sheet, matching: find.text(title));
      await tester.scrollUntilVisible(
        offered,
        200,
        scrollable: find
            .descendant(of: sheet, matching: find.byType(Scrollable))
            .first,
      );
      await tester.pumpAndSettle();
      await tester.tap(offered);
      await tester.pumpAndSettle();
      await tester.pageBack();
      await tester.pumpAndSettle();
    }

    Future<void> fill(WidgetTester tester, String title, String value) async {
      await addOption(tester, title);
      await tester.enterText(
        find.descendant(
          of: formRow(title),
          matching: find.byType(EditableText),
        ),
        value,
      );
      await tester.pump();
    }

    Future<Map<String, dynamic>> saveAndReopen(
      WidgetTester tester,
      _RecordingCustomProxies proxies,
    ) async {
      await tester.tap(find.byTooltip(currentAppLocalizations.save));
      await tester.pumpAndSettle();
      final saved = proxies.saved.single;
      await tester.pumpWidget(const SizedBox.shrink());
      await pumpProxies(tester, [
        saved.copyWith(
          definition: {
            ...loadYaml(yaml.encode(saved.definition)) as YamlMap,
          }.cast<String, dynamic>(),
        ),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      await tester.tap(find.text(saved.name));
      await tester.pumpAndSettle();
      return saved.definition;
    }

    testWidgets('added switches, choices, texts, secrets and numbers save as '
        'the keys the core reads', (tester) async {
      const definition = {
        'name': 'Vl',
        'type': 'vless',
        'server': 'a.example',
        'port': 443,
        'uuid': 'u',
      };
      final proxies = await pumpProxies(tester, const [
        CustomProxy(id: 1, definition: definition),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      final l10n = currentAppLocalizations;
      await tester.tap(find.text('Vl'));
      await tester.pumpAndSettle();

      await fill(tester, 'Reality Public Key', 'k');
      await addOption(tester, 'Reality X25519MLKEM768');
      await addOption(tester, l10n.packetEncoding);
      await tapFormRow(tester, l10n.packetEncoding);
      await tester.tap(find.text('packetaddr'));
      await tester.pumpAndSettle();
      await fill(tester, l10n.encryption, 'none');
      await fill(tester, 'JLS: ${l10n.username}', 'me');
      await fill(tester, 'JLS: ${l10n.password}', 'pw');
      await addOption(tester, 'smux');
      expect(formRow('smux: ${l10n.protocol}'), findsNothing);
      await fill(tester, 'smux: ${l10n.maxStreams}', '8');

      expect(await saveAndReopen(tester, proxies), {
        ...definition,
        'reality-opts': {'public-key': 'k', 'support-x25519mlkem768': true},
        'packet-encoding': 'packetaddr',
        'encryption': 'none',
        'jls-opts': {'username': 'me', 'password': 'pw'},
        'smux': {'enabled': true, 'max-streams': 8},
      });
      Finder valueIn(String title, String value) =>
          find.descendant(of: formRow(title), matching: find.text(value));
      expect(
        tester
            .widget<Switch>(
              find.descendant(
                of: formRow('Reality X25519MLKEM768'),
                matching: find.byType(Switch),
              ),
            )
            .value,
        isTrue,
      );
      expect(valueIn(l10n.packetEncoding, 'packetaddr'), findsOneWidget);
      expect(valueIn(l10n.encryption, 'none'), findsOneWidget);
      expect(valueIn('JLS: ${l10n.username}', 'me'), findsOneWidget);
      expect(valueIn('smux: ${l10n.maxStreams}', '8'), findsOneWidget);
    });

    Future<void> startEntry(WidgetTester tester, Type page) async {
      final add = currentAppLocalizations.add;
      await tester.tap(
        find.descendant(of: find.byType(page), matching: find.byTooltip(add)),
      );
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(of: find.byType(PopupMenu), matching: find.text(add)),
      );
      await tester.pumpAndSettle();
    }

    void expectItemCount(String title, int count) => expect(
      find.descendant(
        of: formRow(title),
        matching: find.text(currentAppLocalizations.itemsCount(count)),
      ),
      findsOneWidget,
      reason: title,
    );

    testWidgets('an added list saves as the key the core reads', (
      tester,
    ) async {
      const definition = {
        'name': 'Shell',
        'type': 'ssh',
        'server': 'a.example',
        'port': 22,
        'username': 'me',
        'password': 'pw',
      };
      const hostKeys = ['ssh-ed25519 AAAAC3Nz', 'ssh-rsa AAAAB3Nz'];
      final proxies = await pumpProxies(tester, const [
        CustomProxy(id: 1, definition: definition),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      final l10n = currentAppLocalizations;
      await tester.tap(find.text('Shell'));
      await tester.pumpAndSettle();

      await addOption(tester, l10n.hostKey);
      await tapFormRow(tester, l10n.hostKey);
      for (final hostKey in hostKeys) {
        await startEntry(tester, ListEditorPage<String, String>);
        await tester.enterText(find.byType(EditableText).last, hostKey);
        await tester.testTextInput.receiveAction(TextInputAction.done);
        await tester.pumpAndSettle();
      }
      await tester.pageBack();
      await tester.pumpAndSettle();

      expect(await saveAndReopen(tester, proxies), {
        ...definition,
        'host-key': hostKeys,
      });
      expectItemCount(l10n.hostKey, 2);
    });

    testWidgets('an added map saves as the key the core reads', (tester) async {
      const definition = {
        'name': 'Wg',
        'type': 'wireguard',
        'server': 'a.example',
        'port': 51820,
        'private-key': 'k',
      };
      final proxies = await pumpProxies(tester, const [
        CustomProxy(id: 1, definition: definition),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      final l10n = currentAppLocalizations;
      Finder dialogField(String label) => find.descendant(
        of: find.widgetWithText(FormRow, label),
        matching: find.byType(TextFormField),
      );
      await tester.tap(find.text('Wg'));
      await tester.pumpAndSettle();

      await addOption(tester, 'AmneziaWG');
      await tapFormRow(tester, 'AmneziaWG');
      await startEntry(
        tester,
        ListEditorPage<MapEntry<String, String>, String>,
      );
      await tester.enterText(dialogField(l10n.key), 'jc');
      await tester.enterText(dialogField(l10n.value), '4');
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pumpAndSettle();
      await tester.pageBack();
      await tester.pumpAndSettle();

      expect(await saveAndReopen(tester, proxies), {
        ...definition,
        'amnezia-wg-option': {'jc': '4'},
      });
      expectItemCount('AmneziaWG', 1);
    });

    final pemEditor = find.descendant(
      of: find.byType(ProxyPemView),
      matching: find.byType(EditableText),
    );

    Future<void> leavePem(WidgetTester tester) async {
      await tester.pageBack();
      await tester.pumpAndSettle();
    }

    Future<void> typeInto(
      WidgetTester tester,
      String title,
      String text,
    ) async {
      await tapFormRow(tester, title);
      await tester.enterText(pemEditor, text);
      await leavePem(tester);
    }

    void expectRow(String title, String summary) => expect(
      find.descendant(of: formRow(title), matching: find.text(summary)),
      findsOneWidget,
    );

    testWidgets('an SSH key takes a pasted block or a one-line path', (
      tester,
    ) async {
      const definition = {
        'name': 'Shell',
        'type': 'ssh',
        'server': 'a.example',
        'port': 22,
        'username': 'me',
        'password': 'pw',
      };
      const block =
          '-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n'
          '-----END OPENSSH PRIVATE KEY-----\n';
      for (final (typed, saved) in [
        (block, block),
        ('/home/me/.ssh/id_ed25519\n', '/home/me/.ssh/id_ed25519'),
      ]) {
        await tester.pumpWidget(const SizedBox.shrink());
        final proxies = await pumpProxies(tester, const [
          CustomProxy(id: 1, definition: definition),
        ]);
        tester.view.physicalSize = const Size(1400, 2600);
        final title = currentAppLocalizations.privateKey;
        await tester.tap(find.text('Shell'));
        await tester.pumpAndSettle();

        await addOption(tester, title);
        await typeInto(tester, title, typed);

        expect(await saveAndReopen(tester, proxies), {
          ...definition,
          'private-key': saved,
        });
      }
    });

    testWidgets('PEM blocks typed over several lines save as they are', (
      tester,
    ) async {
      const definition = {
        'name': 'Vpn',
        'type': 'openvpn',
        'server': 'a.example',
        'port': 1194,
        'username': 'me',
        'password': 'pw',
      };
      const ca =
          '-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n';
      const tlsCrypt = '# static key\n-----BEGIN OpenVPN Static key V1-----';
      final proxies = await pumpProxies(tester, const [
        CustomProxy(id: 1, definition: definition),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      final l10n = currentAppLocalizations;
      await tester.tap(find.text('Vpn'));
      await tester.pumpAndSettle();

      await typeInto(tester, l10n.caCertificate, ca);
      await addOption(tester, 'TLS Crypt');
      await typeInto(tester, 'TLS Crypt', tlsCrypt);
      await addOption(tester, 'TLS Auth');
      await typeInto(tester, 'TLS Auth', tlsCrypt);
      await typeInto(tester, 'TLS Auth', '  \n');

      final saved = await saveAndReopen(tester, proxies);
      expect(saved, {...definition, 'ca': ca, 'tls-crypt': tlsCrypt});
      expect(loadPlainYaml(yaml.encode(saved)), saved);
      expectRow(l10n.caCertificate, l10n.valueSet);
    });

    testWidgets('an imported blank PEM reads as unset', (tester) async {
      await pumpProxies(tester, const [
        CustomProxy(
          id: 1,
          definition: {
            'name': 'Vpn',
            'type': 'openvpn',
            'server': 'a.example',
            'port': 1194,
            'ca': '',
            'tls-auth': '  \n',
          },
        ),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      final l10n = currentAppLocalizations;
      await tester.tap(find.text('Vpn'));
      await tester.pumpAndSettle();

      expectRow(l10n.caCertificate, l10n.required);
      expectRow('TLS Auth', l10n.optional);

      await tapFormRow(tester, 'TLS Auth');
      expect(tester.widget<EditableText>(pemEditor).controller.text, isEmpty);
    });

    testWidgets('the keyboard learns no PEM and suggests only a certificate', (
      tester,
    ) async {
      await pumpProxies(tester, const [
        CustomProxy(
          id: 1,
          definition: {
            'name': 'Vpn',
            'type': 'openvpn',
            'server': 'a.example',
            'port': 1194,
            'ca': 'certificate',
            'key': 'key',
          },
        ),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      final l10n = currentAppLocalizations;
      await tester.tap(find.text('Vpn'));
      await tester.pumpAndSettle();

      for (final (title, suggests) in [
        (l10n.clientPrivateKey, false),
        (l10n.caCertificate, true),
      ]) {
        await tapFormRow(tester, title);
        await tester.tap(pemEditor);
        await tester.pumpAndSettle();
        final client = tester.testTextInput.setClientArgs!;
        expect(client['autocorrect'], isFalse, reason: title);
        expect(client['enableSuggestions'], suggests, reason: title);
        expect(client['enableIMEPersonalizedLearning'], isFalse, reason: title);
        await leavePem(tester);
      }
    });

    testWidgets('paste replaces a PEM and clear empties it', (tester) async {
      const definition = {
        'name': 'Vpn',
        'type': 'openvpn',
        'server': 'a.example',
        'port': 1194,
        'username': 'me',
        'password': 'pw',
        'ca': 'old',
      };
      const withKey = {...definition, 'tls-auth': 'secret'};
      const pasted =
          '-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n';
      var clipboard = 'x' * (TextInputLimits.pem + 1);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async => call.method == 'Clipboard.getData'
            ? <String, Object?>{'text': clipboard}
            : null,
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          null,
        ),
      );
      final proxies = await pumpProxies(tester, const [
        CustomProxy(id: 1, definition: withKey),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      final l10n = currentAppLocalizations;
      await tester.tap(find.text('Vpn'));
      await tester.pumpAndSettle();
      Future<void> press(String tooltip) async {
        await tester.tap(find.byTooltip(tooltip));
        await tester.pumpAndSettle();
      }

      await tapFormRow(tester, l10n.caCertificate);
      await press(l10n.paste);
      expect(
        tester.widget<EditableText>(pemEditor).controller.text,
        hasLength(TextInputLimits.pem),
      );
      clipboard = pasted;
      await press(l10n.paste);
      expect(tester.widget<EditableText>(pemEditor).controller.text, pasted);
      await leavePem(tester);
      await tapFormRow(tester, 'TLS Auth');
      await press(l10n.clearText);
      await leavePem(tester);

      expectRow('TLS Auth', l10n.optional);
      expect(await saveAndReopen(tester, proxies), {
        ...definition,
        'ca': pasted,
      });
    });

    testWidgets('an option emptied after holding a value is dropped on save', (
      tester,
    ) async {
      const definition = {
        'name': 'Gate',
        'type': 'trojan',
        'server': 'a.example',
        'port': 443,
        'password': 'pw',
      };
      final proxies = await pumpProxies(tester, const [
        CustomProxy(
          id: 1,
          definition: {...definition, 'sni': 'b.example'},
          emptyOptions: {ProxyField.alpn},
        ),
      ]);
      tester.view.physicalSize = const Size(1400, 2600);
      Finder row(String title) =>
          find.ancestor(of: find.text(title), matching: find.byType(FormRow));

      await tester.tap(find.text('Gate'));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.descendant(of: row('SNI'), matching: find.byType(EditableText)),
        '',
      );
      await tester.pump();
      expect(row('SNI'), findsOneWidget);
      await tester.tap(find.byTooltip(currentAppLocalizations.save));
      await tester.pumpAndSettle();

      expect(proxies.saved.single.definition, definition);
      expect(proxies.saved.single.emptyOptions, {ProxyField.alpn});
    });

    testWidgets('options added without a value stay after reopening and a '
        'link edit, which keeps what the link cannot carry', (tester) async {
      const titles = ['SNI', 'ALPN'];
      const definition = {
        'name': 'Gate',
        'type': 'trojan',
        'server': 'a.example',
        'port': 443,
        'password': 'pw',
        'tfo': true,
      };
      final linked = {...definition}..remove('tfo');
      Finder row(String title) =>
          find.ancestor(of: find.text(title), matching: find.byType(FormRow));
      Future<_RecordingCustomProxies> open(List<CustomProxy> initial) async {
        final proxies = await pumpProxies(tester, initial);
        tester.view.physicalSize = const Size(1400, 2600);
        await tester.tap(find.text('Gate'));
        await tester.pumpAndSettle();
        return proxies;
      }

      final proxies = await open(const [
        CustomProxy(id: 1, definition: definition),
      ]);
      final l10n = currentAppLocalizations;
      for (final title in titles) {
        await tester.ensureVisible(row(l10n.addSettingEntry).first);
        await tester.tap(row(l10n.addSettingEntry).first);
        await tester.pumpAndSettle();
        await tester.tap(
          find.descendant(
            of: find.byWidgetPredicate((widget) => widget is SelectionSheet),
            matching: find.text(title),
          ),
        );
        await tester.pumpAndSettle();
        await tester.pageBack();
        await tester.pumpAndSettle();
      }
      await tester.tap(find.byTooltip(l10n.save));
      await tester.pumpAndSettle();

      final saved = proxies.saved.single;
      expect(saved.definition, definition);
      expect(saved.emptyOptions, {ProxyField.sni, ProxyField.alpn});

      await tester.pumpWidget(const SizedBox.shrink());
      await open([saved]);
      for (final title in titles) {
        expect(row(title), findsOneWidget, reason: title);
      }

      when(
        () => mocks.api.encodeLinks(any()),
      ).thenAnswer((_) async => ['trojan://pw@a.example:443#Gate']);
      decodesTo({
        'trojan://pw@b.example:443#Gate': [
          {...linked, 'server': 'b.example'},
        ],
        'trojan://pw@a.example:443#Gate': [linked],
      });
      await tester.tap(formQuickEdit());
      await tester.pumpAndSettle();
      await tester.enterText(linkField(), 'trojan://pw@b.example:443#Gate');
      await confirm(tester);

      expect(readForm(tester).definition, {
        ...definition,
        'server': 'b.example',
      });
      for (final title in titles) {
        expect(row(title), findsOneWidget, reason: title);
      }

      await tester.pump(const Duration(seconds: 1));
      await tester.pumpWidget(const SizedBox.shrink());
    });
  });
}
