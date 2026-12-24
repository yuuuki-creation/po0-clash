import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/config/mitm.dart';
import 'package:fl_clash/views/config/mitm_hosts.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/glyph_finders.dart';
import '../helpers/keep_alive.dart';
import '../helpers/mitm_fakes.dart';
import '../helpers/module_reads.dart';

const _group = MitmSection();

void main() {
  final harness = MitmViewHarness();

  setUpAll(() {
    registerFallbackValue(<String, Object?>{});
  });

  Finder button(String label) => find.widgetWithText(TextButton, label);

  testWidgets('the MITM group says what root adds only on Android', (
    tester,
  ) async {
    await harness.pumpView(tester, view: _group);

    expect(
      find.text(currentAppLocalizations.mitmAndroidRootDesc),
      system.isAndroid ? findsOneWidget : findsNothing,
    );
  });

  testWidgets('turning on asks first and generates a missing certificate', (
    tester,
  ) async {
    await harness.pumpView(tester, view: _group);

    await harness.toggleEnable(tester);
    expect(find.text(currentAppLocalizations.mitmEnableTip), findsOneWidget);
    await tester.tap(button(currentAppLocalizations.cancel));
    await tester.pumpAndSettle();
    expect(harness.saved().enable, isFalse);
    verifyNever(() => harness.mocks.api.generateMitmCertificate());

    await harness.toggleEnable(tester);
    await tester.tap(button(currentAppLocalizations.confirm));
    await tester.pumpAndSettle();

    expect(harness.saved().enable, isTrue);
    verify(() => harness.mocks.api.generateMitmCertificate()).called(1);
  });

  testWidgets('turning on keeps the certificate there is', (tester) async {
    await harness.pumpView(
      tester,
      certificate: testMitmCertificate,
      view: _group,
    );

    await harness.toggleEnable(tester);
    await tester.tap(button(currentAppLocalizations.confirm));
    await tester.pumpAndSettle();

    expect(harness.saved().enable, isTrue);
    verifyNever(() => harness.mocks.api.generateMitmCertificate());
  });

  testWidgets('a certificate that fails to generate leaves it off', (
    tester,
  ) async {
    await harness.pumpView(tester, view: _group);
    when(() => harness.mocks.api.generateMitmCertificate()).thenAnswer(
      (_) => Future.error(
        const CoreMethodException(code: 'core_error', message: 'disk full'),
      ),
    );

    await harness.toggleEnable(tester);
    await tester.tap(button(currentAppLocalizations.confirm));
    await tester.pumpAndSettle();

    expect(harness.saved().enable, isFalse);
    expect(find.textContaining('disk full'), findsOneWidget);
  });

  testWidgets('turning on with an unreadable certificate generates none', (
    tester,
  ) async {
    await harness.pumpView(tester, view: _group);
    when(() => harness.mocks.api.mitmCertificate()).thenAnswer(
      (_) => Future.error(
        const CoreMethodException(code: 'core_error', message: 'no core'),
      ),
    );
    harness.container.invalidate(mitmCaProvider);
    await tester.pumpAndSettle();

    await harness.toggleEnable(tester);
    await tester.tap(button(currentAppLocalizations.confirm));
    await tester.pumpAndSettle();

    expect(harness.saved().enable, isFalse);
    expect(find.textContaining('no core'), findsOneWidget);
    verifyNever(() => harness.mocks.api.generateMitmCertificate());
  });

  testWidgets('turning off asks nothing', (tester) async {
    await harness.pumpView(
      tester,
      certificate: testMitmCertificate,
      mitm: const Mitm(enable: true),
      view: _group,
    );

    await harness.toggleEnable(tester);

    expect(harness.saved().enable, isFalse);
    expect(find.text(currentAppLocalizations.mitmEnableTip), findsNothing);
  });

  testWidgets('the MITM group puts the certificate under the switch and '
      'leaves the behaviour switches to options', (tester) async {
    await harness.pumpView(
      tester,
      certificate: testMitmCertificate,
      store: FakeMitmTrustStore(MitmTrust.untrusted),
      view: _group,
    );

    final rows = [
      currentAppLocalizations.httpsDecryption,
      currentAppLocalizations.certificate,
      currentAppLocalizations.mitmModules,
      currentAppLocalizations.hostname,
      currentAppLocalizations.options,
    ].map((label) => tester.getTopLeft(find.text(label)).dy).toList();
    expect(rows, [...rows]..sort());
    expect(
      find.text(currentAppLocalizations.mitmTrustUntrusted),
      findsOneWidget,
    );

    await tester.tap(find.text(currentAppLocalizations.options));
    await tester.pumpAndSettle();

    expect(find.text(currentAppLocalizations.decryptUntrusted), findsOneWidget);
    expect(find.text(testMitmCertificate.subject), findsNothing);
  });

  testWidgets('the hostname list counts and marks the lines the Core skips', (
    tester,
  ) async {
    await harness.pumpView(
      tester,
      mitm: const Mitm(hostname: ['a.test', 'bad host']),
      view: _group,
    );

    expect(
      find.text(currentAppLocalizations.invalidOfCount(1, 2)),
      findsOneWidget,
    );
    expect(find.text(currentAppLocalizations.urlRewrite), findsNothing);
    await tester.tap(find.text(currentAppLocalizations.hostname));
    await tester.pumpAndSettle();

    expect(find.text('bad host'), findsOneWidget);
    expect(find.text('unknown type'), findsOneWidget);
  });

  testWidgets('a hostname entry takes one host', (tester) async {
    await harness.pumpView(tester, view: _group);

    await tester.tap(find.text(currentAppLocalizations.hostname));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip(currentAppLocalizations.add));
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(
        of: find.byType(PopupMenu),
        matching: find.text(currentAppLocalizations.add),
      ),
    );
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextFormField), 'a.test, b.test');
    await tester.tap(button(currentAppLocalizations.confirm));
    await tester.pumpAndSettle();

    expect(
      find.text(
        currentAppLocalizations.singleValueTip(
          currentAppLocalizations.hostname,
        ),
      ),
      findsOneWidget,
    );
    expect(harness.saved().hostname, isEmpty);
  });

  group('the hostname page', () {
    final date = DateTime(2026, 11, 24);
    MitmModule entry(int id, String name, {bool enabled = true}) =>
        MitmModule(id: id, name: name, enabled: enabled, lastUpdateTime: date);
    MitmModuleDetails details(String name) => moduleDetails(
      '[MITM]\nhostname = $name.test, -skip.$name.test\nhostname = glued$name x',
      moduleRead(
        views: {
          'hostname': [
            lineEntry(
              1,
              MitmLineView.hosts(
                entries: [
                  MitmHostEntry(host: '$name.test'),
                  MitmHostEntry(host: 'skip.$name.test', exclude: true),
                ],
              ),
            ),
            lineEntry(
              2,
              MitmLineView.hosts(
                entries: [
                  MitmHostEntry(host: 'glued$name x', reason: 'unsupported'),
                ],
              ),
            ),
          ],
        },
        issues: {
          'hostname': [lineIssue(2, '"glued$name x": unsupported')],
        },
      ),
    );
    (MitmModule, Future<MitmModuleDetails?> Function()) module(
      int id,
      String name, {
      bool enabled = true,
    }) => (entry(id, name, enabled: enabled), () async => details(name));

    testWidgets('lists each enabled module after the hosts written here', (
      tester,
    ) async {
      await harness.pumpView(
        tester,
        mitm: const Mitm(hostname: ['mine.test']),
        view: _group,
        modules: [module(1, 'ads'), module(2, 'off', enabled: false)],
      );
      final l10n = currentAppLocalizations;

      expect(
        find.descendant(
          of: find.byType(MitmHostnameItem),
          matching: find.text(l10n.itemsCount(1)),
        ),
        findsOneWidget,
      );
      await tester.tap(find.text(l10n.hostname));
      await tester.pumpAndSettle();

      expect(find.text(l10n.custom), findsOneWidget);
      expect(find.text('mine.test'), findsOneWidget);
      expect(find.text('ads'), findsOneWidget);
      expect(find.text('ads.test'), findsOneWidget);
      expect(
        find.descendant(
          of: find.widgetWithText(MitmHostRowItem, 'skip.ads.test'),
          matching: find.text(l10n.mitmExcluded),
        ),
        findsOneWidget,
      );
      expect(find.text('gluedads x'), findsOneWidget);
      expect(find.text('unsupported'), findsOneWidget);
      expect(find.text('off'), findsNothing);
      expect(find.text('off.test'), findsNothing);

      await tester.tap(find.text('gluedads x'));
      await tester.pumpAndSettle();
      expect(find.text('ads'), findsNWidgets(2));
      await tester.tap(find.text(l10n.confirm));
      await tester.pumpAndSettle();

      await tester.tap(find.text('ads.test'));
      await tester.pumpAndSettle();
      expect(find.text(l10n.confirm), findsNothing);
    });

    testWidgets('a search reaches into the modules and drops those it misses', (
      tester,
    ) async {
      await harness.pumpView(
        tester,
        mitm: const Mitm(hostname: ['mine.test']),
        view: _group,
        modules: [module(1, 'ads'), module(2, 'trk')],
      );
      await tester.tap(find.text(currentAppLocalizations.hostname));
      await tester.pumpAndSettle();
      await tester.tap(find.byGlyph(AppGlyphs.search));
      await tester.pumpAndSettle();

      await tester.enterText(find.byType(TextField), 'skip.trk');
      await tester.pump();
      expect(find.text('skip.trk.test'), findsOneWidget);
      expect(find.text('trk'), findsOneWidget);
      expect(find.text('ads'), findsNothing);
      expect(find.text('mine.test'), findsNothing);

      await tester.enterText(find.byType(TextField), 'nowhere');
      await tester.pump();
      expect(
        find.text(currentAppLocalizations.noSearchResults),
        findsOneWidget,
      );
    });

    bool headsPage(WidgetTester tester, String title) {
      final header = find.widgetWithText(ListHeader, title);
      return tester
              .getTopLeft(
                find.descendant(of: header, matching: find.text(title)),
              )
              .dy ==
          tester.getTopLeft(header).dy;
    }

    testWidgets('the first section shown heads the page', (tester) async {
      await harness.pumpView(
        tester,
        mitm: const Mitm(hostname: ['mine.test']),
        view: _group,
        modules: [module(1, 'ads'), module(2, 'trk')],
      );
      await tester.tap(find.text(currentAppLocalizations.hostname));
      await tester.pumpAndSettle();
      expect(headsPage(tester, currentAppLocalizations.custom), isTrue);
      expect(headsPage(tester, 'ads'), isFalse);

      await tester.tap(find.byGlyph(AppGlyphs.search));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), 'trk');
      await tester.pump();
      expect(headsPage(tester, 'trk'), isTrue);
    });

    testWidgets('with no host written here a module heads the page', (
      tester,
    ) async {
      await harness.pumpView(
        tester,
        view: _group,
        modules: [module(1, 'ads'), module(2, 'trk')],
      );
      await tester.tap(find.text(currentAppLocalizations.hostname));
      await tester.pumpAndSettle();
      expect(find.text(currentAppLocalizations.custom), findsNothing);
      expect(headsPage(tester, 'ads'), isTrue);
      expect(headsPage(tester, 'trk'), isFalse);
    });

    testWidgets('modules read while the page moves in wait until it settles', (
      tester,
    ) async {
      final read = Completer<MitmModuleDetails?>();
      await harness.pumpView(
        tester,
        mitm: const Mitm(hostname: ['mine.test']),
        view: _group,
        modules: [(entry(1, 'ads'), () => read.future)],
      );
      await tester.tap(find.text(currentAppLocalizations.hostname));
      bool moving() {
        if (find.text('mine.test').evaluate().isEmpty) {
          return false;
        }
        final page = tester.element(find.text('mine.test'));
        final value = ModalRoute.of(page)!.animation!.value;
        return isRouteMoving(page) && value > 0;
      }

      var frames = 0;
      while (!moving()) {
        await tester.pump(const Duration(milliseconds: 16));
        expect(++frames, lessThan(30));
      }
      await tester.pump(const Duration(milliseconds: 16));
      read.complete(details('ads'));
      var movingFrames = 0;
      while (moving()) {
        await tester.pump(const Duration(milliseconds: 16));
        expect(find.text('ads'), findsNothing);
        movingFrames++;
      }
      expect(movingFrames, greaterThan(0));
      await tester.pumpAndSettle();
      expect(find.text('ads'), findsOneWidget);
    });

    testWidgets('a module row asks nothing to keep it alive, and one pressed '
        'and scrolled away comes back at rest', (tester) async {
      final hosts = [for (var i = 0; i < 80; i++) 'h$i.ads.test'];
      await harness.pumpView(
        tester,
        view: _group,
        modules: [
          (
            entry(1, 'ads'),
            () async => moduleDetails(
              '[MITM]\nhostname = glued x\nhostname = ${hosts.join(', ')}',
              moduleRead(
                views: {
                  'hostname': [
                    lineEntry(
                      1,
                      const MitmLineView.hosts(
                        entries: [
                          MitmHostEntry(host: 'glued x', reason: 'unsupported'),
                        ],
                      ),
                    ),
                    lineEntry(
                      2,
                      MitmLineView.hosts(
                        entries: [
                          for (final host in hosts) MitmHostEntry(host: host),
                        ],
                      ),
                    ),
                  ],
                },
                issues: {
                  'hostname': [lineIssue(1, '"glued x": unsupported')],
                },
              ),
            ),
          ),
        ],
      );
      await tester.tap(find.text(currentAppLocalizations.hostname));
      await tester.pumpAndSettle();

      await expectRowNeedsNoKeepAlive(
        tester,
        find.widgetWithText(MitmHostRowItem, 'glued x'),
      );
    });

    testWidgets('a host written here rebuilds none of the module rows', (
      tester,
    ) async {
      await harness.pumpView(
        tester,
        mitm: const Mitm(hostname: ['mine.test']),
        view: _group,
        modules: [module(1, 'ads')],
      );
      await tester.tap(find.text(currentAppLocalizations.hostname));
      await tester.pumpAndSettle();

      var built = 0;
      debugOnRebuildDirtyWidget = (element, _) {
        if (element.widget is MitmHostRowItem) {
          built++;
        }
      };
      addTearDown(() => debugOnRebuildDirtyWidget = null);
      harness.container
          .read(patchClashConfigProvider.notifier)
          .update(
            (state) => state.copyWith(
              mitm: state.mitm.copyWith(hostname: ['mine.test', 'more.test']),
            ),
          );
      await tester.pumpAndSettle();
      debugOnRebuildDirtyWidget = null;

      expect(find.text('more.test'), findsOneWidget);
      expect(built, 0);
    });

    testWidgets('without enabled modules the page has no sections', (
      tester,
    ) async {
      await harness.pumpView(
        tester,
        mitm: const Mitm(hostname: ['mine.test']),
        view: _group,
        modules: [module(2, 'off', enabled: false)],
      );

      expect(
        find.descendant(
          of: find.byType(MitmHostnameItem),
          matching: find.text(currentAppLocalizations.itemsCount(1)),
        ),
        findsOneWidget,
      );
      await tester.tap(find.text(currentAppLocalizations.hostname));
      await tester.pumpAndSettle();
      expect(find.text(currentAppLocalizations.custom), findsNothing);
      expect(find.text('mine.test'), findsOneWidget);
    });

    testWidgets('a module still being read shows no empty page', (
      tester,
    ) async {
      final read = Completer<MitmModuleDetails?>();
      await harness.pumpView(
        tester,
        view: _group,
        modules: [(entry(1, 'ads'), () => read.future)],
      );
      final l10n = currentAppLocalizations;
      await tester.tap(find.text(l10n.hostname));
      for (var frame = 0; frame < 10; frame++) {
        await tester.pump(const Duration(milliseconds: 100));
      }

      expect(find.text(l10n.nullTip(l10n.hostname)), findsNothing);
      expect(find.text('ads.test'), findsNothing);

      read.complete(details('ads'));
      await tester.pumpAndSettle();
      expect(find.text('ads.test'), findsOneWidget);
      expect(find.text(l10n.nullTip(l10n.hostname)), findsNothing);
    });

    testWidgets('a module that cannot be read says so in its section', (
      tester,
    ) async {
      await harness.pumpView(
        tester,
        mitm: const Mitm(hostname: ['mine.test']),
        view: _group,
        modules: [
          (entry(1, 'ads'), () async => throw StateError('no core')),
          module(2, 'trk'),
        ],
      );
      final l10n = currentAppLocalizations;
      await tester.tap(find.text(l10n.hostname));
      await tester.pumpAndSettle();

      expect(find.text('ads'), findsOneWidget);
      expect(find.text(l10n.mitmModuleHostsUnread), findsOneWidget);
      expect(find.text('Bad state: no core'), findsOneWidget);
      expect(find.text('trk.test'), findsOneWidget);

      await tester.tap(find.byGlyph(AppGlyphs.search));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), 'trk');
      await tester.pump();
      expect(find.text(l10n.mitmModuleHostsUnread), findsNothing);
    });

    testWidgets('a search matches the excluded tag and the reason', (
      tester,
    ) async {
      await harness.pumpView(tester, view: _group, modules: [module(1, 'ads')]);
      final l10n = currentAppLocalizations;
      await tester.tap(find.text(l10n.hostname));
      await tester.pumpAndSettle();
      await tester.tap(find.byGlyph(AppGlyphs.search));
      await tester.pumpAndSettle();

      await tester.enterText(find.byType(TextField), l10n.mitmExcluded);
      await tester.pump();
      expect(find.text('skip.ads.test'), findsOneWidget);
      expect(find.text('ads.test'), findsNothing);

      await tester.enterText(find.byType(TextField), 'unsupported');
      await tester.pump();
      expect(find.text('gluedads x'), findsOneWidget);
      expect(find.text('skip.ads.test'), findsNothing);
    });
  });
}
