import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/added_rules_page.dart';
import '../helpers/test_database_providers.dart';

void main() {
  testWidgets('a rule naming an outbound the profile lacks shows invalid', (
    tester,
  ) async {
    await pumpAddedRulesPage(
      tester,
      profile: Profile.normal(),
      own: TestProfileRules([
        Rule.parse('DOMAIN,kept.example,Final', id: 1),
        Rule.parse('DOMAIN,gone.example,Gone', id: 2),
        Rule.parse('DOMAIN,global.example,GLOBAL', id: 3),
      ]),
    );

    final invalid = find.byTooltip(currentAppLocalizations.tip);
    expect(invalid, findsOneWidget);
    expect(
      tester
          .widget<RuleItem>(
            find.ancestor(of: invalid, matching: find.byType(RuleItem)),
          )
          .rule
          .ruleTarget,
      'Gone',
    );
  });

  Future<void> openRuleTarget(WidgetTester tester, {String? edit}) async {
    final l10n = currentAppLocalizations;
    await tester.tap(
      edit == null ? find.byTooltip(l10n.add).last : find.text(edit),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text(l10n.splitStrategy).last);
    await tester.pumpAndSettle();
  }

  testWidgets('a rule picks a group from the profile and saves its name', (
    tester,
  ) async {
    final l10n = currentAppLocalizations;
    final own = TestProfileRules([exitRule(1, 'Own')]);
    await pumpAddedRulesPage(
      tester,
      profile: Profile.normal(),
      global: [exitRule(2, 'Media'), exitRule(3, 'Off')],
      disabled: [3],
      own: own,
    );
    await openRuleTarget(tester);

    final sheet = find.byType(SelectionSheet<OutboundPick>);
    Finder inSheet(String text) =>
        find.descendant(of: sheet, matching: find.text(text));
    await tester.dragUntilVisible(
      inSheet('Media'),
      sheet,
      const Offset(0, -200),
    );
    await tester.pumpAndSettle();
    expect(inSheet(l10n.existingExits), findsOneWidget);
    expect(inSheet('Media'), findsOneWidget);
    expect(inSheet('Off'), findsNothing);
    expect(inSheet('Own'), findsNothing);
    expect(inSheet(l10n.customExit), findsNothing);
    expect(inSheet(l10n.exitDefault), findsNothing);
    await tester.ensureVisible(inSheet('Final'));
    await tester.pumpAndSettle();
    await tester.tap(inSheet('Final'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextFormField), 'new.example');
    await tester.tap(find.widgetWithText(TextButton, l10n.save));
    await tester.pumpAndSettle();

    expect(own.saved.single.ruleTarget, 'Final');
    expect(own.saved.single.customExit, isFalse);
    expect(tester.takeException(), null);
  });

  testWidgets('a rule picks an exit global rules use', (tester) async {
    final l10n = currentAppLocalizations;
    final own = TestProfileRules(const []);
    await pumpAddedRulesPage(
      tester,
      profile: Profile.normal(),
      global: [exitRule(2, 'Media')],
      own: own,
    );
    await openRuleTarget(tester);
    final sheet = find.byType(SelectionSheet<OutboundPick>);
    final media = find.descendant(of: sheet, matching: find.text('Media'));
    await tester.dragUntilVisible(media, sheet, const Offset(0, -200));
    await tester.pumpAndSettle();
    expect(media, findsOneWidget);
    await tester.tap(media);
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextFormField), 'new.example');
    await tester.tap(find.widgetWithText(TextButton, l10n.save));
    await tester.pumpAndSettle();

    expect(own.saved.single.ruleTarget, 'Media');
    expect(own.saved.single.customExit, isTrue);
  });

  testWidgets('editing a rule on an exit no global rule uses keeps it', (
    tester,
  ) async {
    final l10n = currentAppLocalizations;
    final own = TestProfileRules([exitRule(1, 'Legacy')]);
    await pumpAddedRulesPage(tester, profile: Profile.normal(), own: own);
    await openRuleTarget(tester, edit: '1.example');

    final sheet = find.byType(SelectionSheet<OutboundPick>);
    expect(
      find.descendant(of: sheet, matching: find.text(l10n.existingExits)),
      findsOneWidget,
    );
    expect(
      find.descendant(of: sheet, matching: find.text('Legacy')),
      findsOneWidget,
    );
    await tester.tap(find.descendant(of: sheet, matching: find.text('Legacy')));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(TextButton, l10n.save));
    await tester.pumpAndSettle();

    expect(own.saved.single.ruleTarget, 'Legacy');
    expect(own.saved.single.customExit, isTrue);
  });
}
