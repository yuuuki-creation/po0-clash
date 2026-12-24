import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/common/mitm_trust.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/list_item.dart';
import 'package:fl_clash/views/config/mitm_certificate.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:prism_ui/prism_ui.dart';

import 'core_mocks.dart';
import 'test_app.dart';
import 'test_database_providers.dart';
import 'test_profiles.dart';

final noMitmCertificate = mitmCaProvider.overrideWithBuild(
  (_, _) async => null,
);

class FakeMitmTrustStore implements MitmTrustStore {
  FakeMitmTrustStore(
    this.trust, {
    this.installTrust = MitmTrust.ready,
    this.installError,
    this.removeOutcome = MitmRemoveOutcome.removed,
    this.removeError,
  });

  MitmTrust trust;
  final MitmTrust installTrust;
  final Exception? installError;
  final MitmRemoveOutcome removeOutcome;
  final Exception? removeError;
  var checks = 0;
  final installed = <MitmCertificate>[];
  final removed = <MitmCertificate>[];

  @override
  Future<MitmTrustCheck> check(
    MitmCertificate ca,
    Future<String> Function() issueLeaf,
  ) async {
    checks++;
    return MitmTrustCheck(trust);
  }

  @override
  Future<MitmInstallOutcome> install(MitmCertificate ca) async {
    installed.add(ca);
    trust = installTrust;
    if (installError case final error?) {
      throw error;
    }
    return MitmInstallOutcome.installed;
  }

  @override
  Future<MitmRemoveOutcome> remove(MitmCertificate ca) async {
    removed.add(ca);
    if (removeError case final error?) {
      throw error;
    }
    if (removeOutcome == MitmRemoveOutcome.removed) {
      trust = MitmTrust.notInstalled;
    }
    return removeOutcome;
  }
}

final testMitmCertificate = MitmCertificate(
  pem: '-----BEGIN CERTIFICATE-----\n',
  fingerprint: 'AB:CD',
  subject: 'FlClash CA 0000ABCD',
  notBefore: DateTime.utc(2026, 10, 20, 12),
  notAfter: DateTime.utc(2036, 10, 22, 12),
);

final renewedMitmCertificate = testMitmCertificate.copyWith(
  fingerprint: 'EF:01',
  subject: 'FlClash CA 0000EF01',
);

class MitmViewHarness {
  late ProviderContainer container;
  late CoreMocks mocks;

  Mitm saved() => container.read(patchClashConfigProvider).mitm;

  Future<void> toggleEnable(WidgetTester tester) async {
    await tester.tap(
      find.descendant(
        of: find.widgetWithText(
          ListItem,
          currentAppLocalizations.httpsDecryption,
        ),
        matching: find.byType(Switch),
      ),
    );
    await tester.pumpAndSettle();
  }

  Future<void> pumpView(
    WidgetTester tester, {
    MitmCertificate? certificate,
    Mitm mitm = defaultMitm,
    MitmTrustStore? store,
    bool developerBuild = false,
    Widget view = const MitmCertificateSheet(isAndroid: false),
    List<(MitmModule, Future<MitmModuleDetails?> Function())> modules =
        const [],
  }) async {
    tester.view.physicalSize = const Size(1000, 2000);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    mocks = coreMocks();
    when(
      () => mocks.api.mitmCertificate(),
    ).thenAnswer((_) async => certificate?.toJson());
    when(
      () => mocks.api.generateMitmCertificate(),
    ).thenAnswer((_) async => testMitmCertificate.toJson());
    when(() => mocks.api.validateMitm(any())).thenAnswer((invocation) async {
      final config = invocation.positionalArguments.single as Map;
      return {
        'issues': {
          for (final list in MitmList.values)
            list.key: [
              for (final (index, line)
                  in (config[list.key] as List).cast<String>().indexed)
                if (line.startsWith('bad'))
                  {'index': index, 'message': 'unknown type'},
            ],
        },
      };
    });
    container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        coreHandlerProvider.overrideWithValue(mocks.controller),
        isDeveloperBuildProvider.overrideWithValue(developerBuild),
        mitmTrustStoreProvider.overrideWithValue(store),
        mitmModulesProvider.overrideWith(
          () => TestMitmModules([for (final (module, _) in modules) module]),
        ),
        for (final (module, read) in modules)
          mitmModuleContentProvider(
            module.id,
          ).overrideWithBuild((ref, _) => read()),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.listen(patchClashConfigProvider, (_, _) {});
    container
        .read(viewSizeProvider.notifier)
        .update((_) => const Size(1000, 2000));
    container.read(patchClashConfigProvider.notifier).value = PatchClashConfig(
      mitm: mitm,
    );

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(child: view),
      ),
    );
    await tester.pumpAndSettle();
  }
}
