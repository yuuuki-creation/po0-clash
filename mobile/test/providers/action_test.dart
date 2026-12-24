import 'dart:async';
import 'dart:io';

import 'package:fl_clash/bootstrap.dart';
import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/common/path.dart';
import 'package:fl_clash/common/app_ports.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/database/database.dart' as db;
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:riverpod/riverpod.dart';

import '../helpers/app_paths.dart';
import '../helpers/core_mocks.dart';
import '../helpers/database.dart';
import '../helpers/fake_desktop_window.dart';
import '../helpers/preferences.dart';
import '../helpers/test_profiles.dart';

void main() {
  group('ProfilesAction', () {
    test('deleting the last profile keeps running, on no profile', () async {
      final root = Directory.systemTemp.createTempSync('profiles_action');
      addTearDown(() => root.deleteSync(recursive: true));
      await useAppPaths(root);
      final only = Profile.normal(label: 'Only');
      final mocks = coreMocks();
      when(() => mocks.api.clearEffect(only.id)).thenAnswer((_) async {});
      final setup = _RecordingSetup();
      final container = ProviderContainer(
        overrides: [
          currentProfileIdProvider.overrideWithBuild((_, _) => only.id),
          profilesProvider.overrideWith(() => TestProfiles([only])),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(() => setup),
        ],
      );
      addTearDown(container.dispose);

      await container
          .read(profilesActionProvider.notifier)
          .deleteProfile(only.id);

      expect(container.read(currentProfileIdProvider), isNull);
      expect(setup.running, isEmpty);
    });

    test('deleting a profile removes its file and the source written for '
        'it', () async {
      final root = Directory.systemTemp.createTempSync('profiles_action');
      addTearDown(() => root.deleteSync(recursive: true));
      await useAppPaths(root);
      final custom = Profile.normal(label: 'Custom');
      final kept = Profile.normal(label: 'Kept');
      final mocks = coreMocks();
      when(() => mocks.api.clearEffect(any())).thenAnswer((_) async {});
      Future<File> write(String path) async => File(path)
        ..createSync(recursive: true)
        ..writeAsStringSync('proxies: []');
      final file = await write(await appPath.getProfilePath('${custom.id}'));
      final source = await write(
        await appPath.getProfileSourcePath('${custom.id}'),
      );
      final keptSource = await write(
        await appPath.getProfileSourcePath('${kept.id}'),
      );
      final container = ProviderContainer(
        overrides: [
          currentProfileIdProvider.overrideWithBuild((_, _) => kept.id),
          profilesProvider.overrideWith(() => TestProfiles([custom, kept])),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          setupActionProvider.overrideWith(_RecordingSetup.new),
        ],
      );
      addTearDown(container.dispose);

      await container
          .read(profilesActionProvider.notifier)
          .deleteProfile(custom.id);

      expect(file.existsSync(), isFalse);
      expect(source.existsSync(), isFalse);
      expect(keptSource.existsSync(), isTrue);
    });

    test('keeps edited profile data when remote update fails', () async {
      final original = Profile.normal(label: 'old label', url: 'bad-url');
      final edited = original.copyWith(
        label: 'new label',
        url: 'still-bad-url',
      );
      final container = ProviderContainer(
        overrides: [
          currentProfileIdProvider.overrideWithBuild((_, _) => null),
          profilesProvider.overrideWith(() => TestProfiles([original])),
        ],
      );
      addTearDown(container.dispose);

      expect(
        container.read(profilesProvider).getProfile(original.id),
        original,
      );

      await expectLater(
        container.read(profilesActionProvider.notifier).saveProfile(edited),
        throwsA(anything),
      );

      final profile = container.read(profilesProvider).getProfile(original.id);
      expect(profile?.label, edited.label);
      expect(profile?.url, edited.url);
    });

    test('updates selection and inserts the first profile', () {
      final first = Profile.normal(label: 'First');
      final second = Profile.normal(label: 'Second');
      final container = ProviderContainer(
        overrides: [
          currentProfileIdProvider.overrideWithBuild((_, _) => first.id),
          profilesProvider.overrideWith(() => TestProfiles([first])),
        ],
      );
      addTearDown(container.dispose);
      final action = container.read(profilesActionProvider.notifier);

      action.updateCurrentSelectedMap('Group', 'Proxy');
      final updatedFirst = container.read(profilesProvider).single;
      expect(updatedFirst.selectedMap['Group'], 'Proxy');

      action.updateCurrentSelectedMap('Group', 'Proxy');
      expect(container.read(profilesProvider), hasLength(1));

      container.read(currentProfileIdProvider.notifier).value = null;
      action.putProfile(second);
      expect(container.read(currentProfileIdProvider), second.id);
      expect(container.read(profilesProvider), [updatedFirst, second]);
    });

    test(
      'skips profile updates that are disabled, fresh, or file-based',
      () async {
        final profiles = [
          Profile.normal(label: 'Disabled').copyWith(autoUpdate: false),
          Profile.normal(label: 'Fresh').copyWith(
            autoUpdate: true,
            lastUpdateDate: DateTime.now().add(const Duration(days: 1)),
          ),
          Profile.normal(label: 'File').copyWith(
            autoUpdate: true,
            lastUpdateDate: DateTime.now().subtract(const Duration(days: 1)),
          ),
        ];
        final container = ProviderContainer(
          overrides: [
            currentProfileIdProvider.overrideWithBuild((_, _) => null),
            profilesProvider.overrideWith(() => TestProfiles(profiles)),
          ],
        );
        addTearDown(container.dispose);
        final action = container.read(profilesActionProvider.notifier);
        useTestDatabase();

        await container.read(resourcesActionProvider.notifier).autoUpdate();
        await action.updateProfiles();

        expect(container.read(profilesProvider), profiles);
      },
    );
  });

  group('ScriptsAction', () {
    setUp(() async {
      final root = await Directory.systemTemp.createTemp('scripts_action');
      addTearDown(() => root.delete(recursive: true));
      await useAppPaths(root);
      useTestDatabase();
    });

    ProviderContainer scriptsContainer(
      Profile profile,
      _ApplyRecordingSetupAction setupAction,
    ) {
      final container = ProviderContainer(
        overrides: [
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          setupActionProvider.overrideWith(() => setupAction),
        ],
      );
      addTearDown(container.dispose);
      container.listen(scriptsProvider, (_, _) {});
      return container;
    }

    Script script(int id, {String? url}) => Script(
      id: id,
      label: 'Script $id',
      lastUpdateTime: DateTime(2026),
      url: url,
    );

    test(
      'saving re-applies only a current profile running that script',
      () async {
        final profile = Profile.normal().copyWith(scriptId: 1);
        final setupAction = _ApplyRecordingSetupAction();
        final container = scriptsContainer(profile, setupAction);
        final action = container.read(scriptsActionProvider.notifier);

        await db.database.scriptsDao.setAll([script(2), script(1)]);
        await action.save('Second', 'two', id: 2);
        expect(setupAction.applyCount, 0);

        await action.save('First', 'one', id: 1);
        expect(setupAction.applyCount, 1);
        expect(
          (await db.database.scriptsDao.query().get()).map(
            (item) => item.label,
          ),
          ['First', 'Second'],
        );

        container
            .read(profilesProvider.notifier)
            .put(profile.copyWith(scriptId: null));
        await action.save('First', 'one', id: 1);
        expect(setupAction.applyCount, 1);
      },
    );

    test(
      'deleteScript takes the script off every profile running it',
      () async {
        final current = Profile.normal(label: 'current').copyWith(scriptId: 1);
        final other = Profile.normal(label: 'other').copyWith(scriptId: 1);
        final unrelated = Profile.normal(
          label: 'unrelated',
        ).copyWith(scriptId: 2);
        final setupAction = _ApplyRecordingSetupAction();
        final container = scriptsContainer(current, setupAction);
        container.read(profilesProvider.notifier).put(other);
        container.read(profilesProvider.notifier).put(unrelated);
        final action = container.read(scriptsActionProvider.notifier);
        await db.database.scriptsDao.setAll([script(1), script(2)]);
        final appliesBefore = setupAction.applyCount;

        await action.deleteScript(1);

        expect(await db.database.scriptsDao.ids().get(), [2]);
        expect(
          {
            for (final profile in container.read(profilesProvider))
              profile.label: profile.scriptId,
          },
          {'current': null, 'other': null, 'unrelated': 2},
        );
        expect(setupAction.applyCount, appliesBefore + 1);

        await action.deleteScript(2);
        expect(setupAction.applyCount, appliesBefore + 1);
      },
    );

    test(
      'updateScript releases the updating key when the download fails',
      () async {
        final profile = Profile.normal().copyWith(scriptId: 1);
        final setupAction = _ApplyRecordingSetupAction();
        final container = scriptsContainer(profile, setupAction);
        final remote = script(1, url: 'bad-url');

        await expectLater(
          container.read(scriptsActionProvider.notifier).updateScript(remote),
          throwsA(anything),
        );

        expect(container.read(isUpdatingProvider(remote.updatingKey)), isFalse);
        expect(await db.database.scriptsDao.ids().get(), isEmpty);
        expect(setupAction.applyCount, 0);
      },
    );
  });

  group('GeoResourceAction', () {
    test('GeoResource has correct updatingKey', () {
      expect(GeoResource.MMDB.updatingKey, 'geo_resource_MMDB');
      expect(GeoResource.ASN.updatingKey, 'geo_resource_ASN');
      expect(GeoResource.GEOSITE.updatingKey, 'geo_resource_GEOSITE');
    });

    test('IsUpdating provider works with geo resource key', () async {
      final container = ProviderContainer();
      addTearDown(container.dispose);

      final key = GeoResource.MMDB.updatingKey;
      expect(container.read(isUpdatingProvider(key)), false);

      final operation = container
          .read(updatingKeysProvider.notifier)
          .start(key);
      expect(container.read(isUpdatingProvider(key)), true);

      container.read(updatingKeysProvider.notifier).stop(key, operation);
      expect(container.read(isUpdatingProvider(key)), false);
    });

    test('forwards a manual resource update to Core', () async {
      final mocks = coreMocks();
      when(() => mocks.api.updateGeo('MMDB')).thenAnswer((_) async {});
      final container = ProviderContainer(
        overrides: [coreHandlerProvider.overrideWithValue(mocks.controller)],
      );
      addTearDown(container.dispose);
      final action = container.read(geoResourceActionProvider.notifier);

      await action.updateGeoResource(GeoResource.MMDB);

      verify(() => mocks.api.updateGeo('MMDB')).called(1);
    });

    test('propagates a failed manual Core request', () async {
      final mocks = coreMocks();
      when(
        () => mocks.api.updateGeo('MMDB'),
      ).thenThrow(StateError('disconnected'));
      final container = ProviderContainer(
        overrides: [coreHandlerProvider.overrideWithValue(mocks.controller)],
      );
      addTearDown(container.dispose);
      final action = container.read(geoResourceActionProvider.notifier);

      await expectLater(
        action.updateGeoResource(GeoResource.MMDB),
        throwsStateError,
      );
      verify(() => mocks.api.updateGeo('MMDB')).called(1);
    });

    test('updates valid resource URLs and rejects malformed URLs', () {
      final container = ProviderContainer();
      addTearDown(container.dispose);
      final action = container.read(geoResourceActionProvider.notifier);

      expect(
        () => action.updateGeoResourceUrl(GeoResource.MMDB, 'not-a-url'),
        throwsA(isA<ArgumentError>()),
      );

      const url = 'https://example.com/Country.mmdb';
      action.updateGeoResourceUrl(GeoResource.MMDB, url);
      expect(
        container.read(patchClashConfigProvider).geoXUrl[GeoResource.MMDB],
        url,
      );
    });
  });

  group('CoreAction', () {
    test('reports a network change to the Core only while connected', () async {
      final mocks = coreMocks();
      when(() => mocks.api.updateNetwork()).thenAnswer((_) async {});
      final container = ProviderContainer(
        overrides: [coreHandlerProvider.overrideWithValue(mocks.controller)],
      );
      addTearDown(container.dispose);
      final action = container.read(coreActionProvider.notifier);

      await action.reportNetworkChange('wired');
      verifyNever(() => mocks.api.updateNetwork());

      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      await action.reportNetworkChange('wired');
      verify(() => mocks.api.updateNetwork()).called(1);

      when(() => mocks.api.updateNetwork()).thenThrow(StateError('gone'));
      await expectLater(action.reportNetworkChange('wired'), completes);
    });

    group('closes connections', () {
      Future<List<bool>> resets(List<String?> uplinks) async {
        final mocks = coreMocks();
        final sent = <bool>[];
        when(
          () => mocks.api.updateNetwork(
            interfaceChanged: any(named: 'interfaceChanged'),
          ),
        ).thenAnswer((invocation) async {
          sent.add(invocation.namedArguments[#interfaceChanged] as bool);
        });
        final container = ProviderContainer(
          overrides: [coreHandlerProvider.overrideWithValue(mocks.controller)],
        );
        addTearDown(container.dispose);
        container.read(coreStatusProvider.notifier).value =
            CoreStatus.connected;
        final action = container.read(coreActionProvider.notifier);
        for (final uplink in uplinks) {
          await action.reportNetworkChange(uplink);
        }
        return sent;
      }

      test('not for the first reading', () async {
        expect(await resets(['0 en0']), [false]);
        expect(await resets([null]), [false]);
      });

      test('not while the default uplink stays', () async {
        expect(await resets(['0 en0', '0 en0', '0 en0']), [
          false,
          false,
          false,
        ]);
      });

      test('when the default uplink is another', () async {
        expect(await resets(['0 en0', '0 ppp0', '0 ppp0', '0 en0']), [
          false,
          true,
          false,
          true,
        ]);
      });

      test('once an uplink is back, not as it goes', () async {
        expect(await resets(['0 en0', null, '0 en0']), [false, false, true]);
      });

      test('after a sleep that left the uplink as it was', () async {
        expect(await resets(['0 en0', '1 en0', '1 en0']), [false, true, false]);
      });
    });

    test('a core that fails to start keeps why for the stopped card', () async {
      TestWidgetsFlutterBinding.ensureInitialized();
      loadAppLocalizations(const Locale('en'));
      final container = ProviderContainer(
        overrides: [coreActionProvider.overrideWith(_TestCoreAction.new)],
      );
      addTearDown(container.dispose);
      final coreAction =
          container.read(coreActionProvider.notifier) as _TestCoreAction;
      coreAction.startCompleter = Completer()
        ..completeError(StateError('launch refused'));

      await coreAction.startCore();

      expect(container.read(coreStatusProvider), CoreStatus.disconnected);
      expect(
        container.read(coreStopReasonProvider),
        'Bad state: launch refused',
      );
    });

    test(
      'keeps the startup error in app logs before attach completes',
      () async {
        TestWidgetsFlutterBinding.ensureInitialized();
        loadAppLocalizations(const Locale('en'));
        await mockPreferences();
        FakeDesktopWindow().install();
        final mocks = coreMocks();
        final container = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(mocks.controller),
            setupActionProvider.overrideWith(_BootSetup.new),
            updateActionProvider.overrideWith(_BootUpdate.new),
            resourcesActionProvider.overrideWith(_BootResources.new),
            isDeveloperBuildProvider.overrideWithValue(true),
          ],
        );
        addTearDown(container.dispose);
        container
            .read(appSettingProvider.notifier)
            .update(
              (state) => state.copyWith(
                acceptedDisclaimerVersion: disclaimerVersion,
                autoCheckUpdate: false,
              ),
            );
        final previous = logPort;
        final attached = globalState.isAttach;
        addTearDown(() {
          logPort = previous;
          globalState.isAttach = attached;
        });
        globalState.container = container;
        globalState.isAttach = false;
        logPort = null;
        const error = CoreMethodException(
          code: 'transport_error',
          message: 'Unable to send core.hello',
          details: {'cause': 'closed'},
        );
        when(() => mocks.controller.start()).thenThrow(error);

        await bootstrap.attach();

        expect(
          container.read(coreStopReasonProvider),
          '${currentAppLocalizations.coreUnavailableTip} [transport_error]',
        );
        final log = container
            .read(logsProvider)
            .list
            .singleWhere(
              (entry) => entry.payload.contains('Core start failed'),
            );
        expect(log.logLevel, LogLevel.warning);
        expect(log.payload, contains(error.toString()));
      },
    );

    test('applies the profile after restarting a stopped core', () async {
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(coreMocks().controller),
          coreActionProvider.overrideWith(_TestCoreAction.new),
          setupActionProvider.overrideWith(_TestSetupAction.new),
        ],
      );
      addTearDown(container.dispose);
      final coreAction =
          container.read(coreActionProvider.notifier) as _TestCoreAction;
      final setupAction =
          container.read(setupActionProvider.notifier) as _TestSetupAction;

      await coreAction.restartCore();

      expect(coreAction.lifecycleRestartCount, 1);
      expect(setupAction.setRunningCount, 0);
      expect(setupAction.applyProfileCount, 1);
    });

    test(
      'restores the started state after restarting a running core',
      () async {
        final container = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(coreMocks().controller),
            coreActionProvider.overrideWith(_TestCoreAction.new),
            setupActionProvider.overrideWith(_TestSetupAction.new),
            commonActionProvider.overrideWith(_RaceCommonAction.new),
          ],
        );
        addTearDown(container.dispose);
        container.read(runTimeProvider.notifier).value = 0;
        final coreAction =
            container.read(coreActionProvider.notifier) as _TestCoreAction;
        final setupAction =
            container.read(setupActionProvider.notifier) as _TestSetupAction;

        await coreAction.restartCore();

        expect(coreAction.lifecycleRestartCount, 1);
        expect(setupAction.setRunningCount, 1);
        expect(setupAction.applyProfileCount, 0);
      },
    );

    test(
      'a rejected setup while running reports restartCore as unsuccessful',
      () async {
        final container = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(coreMocks().controller),
            coreActionProvider.overrideWith(_TestCoreAction.new),
            setupActionProvider.overrideWith(_TestSetupAction.new),
            commonActionProvider.overrideWith(_RaceCommonAction.new),
          ],
        );
        addTearDown(container.dispose);
        container.read(runTimeProvider.notifier).value = 0;
        final coreAction =
            container.read(coreActionProvider.notifier) as _TestCoreAction;
        final setupAction =
            container.read(setupActionProvider.notifier) as _TestSetupAction;
        setupAction.setRunningResult = false;

        final applied = await coreAction.restartCore();

        expect(applied, isFalse);
        expect(setupAction.setRunningCount, 1);
      },
    );

    test('a restart resumes a run a lost Core session ended', () async {
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(coreMocks().controller),
          coreActionProvider.overrideWith(_TestCoreAction.new),
          setupActionProvider.overrideWith(_TestSetupAction.new),
          commonActionProvider.overrideWith(_RaceCommonAction.new),
        ],
      );
      addTearDown(container.dispose);
      final coreAction =
          container.read(coreActionProvider.notifier) as _TestCoreAction;
      final setupAction =
          container.read(setupActionProvider.notifier) as _TestSetupAction;
      setupAction.resumeOnRestart();

      await coreAction.restartCore();

      expect(setupAction.setRunningCount, 1);
      expect(setupAction.applyProfileCount, 0);
    });

    test(
      'starting on a stopped Core restarts it and resumes the run',
      () async {
        final container = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(coreMocks().controller),
            coreActionProvider.overrideWith(_TestCoreAction.new),
            setupActionProvider.overrideWith(_TestSetupAction.new),
            commonActionProvider.overrideWith(_RaceCommonAction.new),
          ],
        );
        addTearDown(container.dispose);
        final coreAction =
            container.read(coreActionProvider.notifier) as _TestCoreAction;
        final setupAction =
            container.read(setupActionProvider.notifier) as _TestSetupAction;
        container.read(coreStatusProvider.notifier).value =
            CoreStatus.disconnected;

        container.read(commonActionProvider.notifier).toggleRunning();
        await pumpEventQueue();

        expect(coreAction.lifecycleRestartCount, 1);
        expect(setupAction.setRunningCount, 1);
        expect(container.read(coreStatusProvider), CoreStatus.connected);
      },
    );

    test(
      'coalesces concurrent restart requests into one lifecycle restart',
      () async {
        final container = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(coreMocks().controller),
            coreActionProvider.overrideWith(_TestCoreAction.new),
            setupActionProvider.overrideWith(_TestSetupAction.new),
          ],
        );
        addTearDown(container.dispose);
        final coreAction =
            container.read(coreActionProvider.notifier) as _TestCoreAction;
        final setupAction =
            container.read(setupActionProvider.notifier) as _TestSetupAction;
        final restartCompleter = Completer<CoreLifecycleResult>();
        coreAction.restartCompleter = restartCompleter;

        final first = coreAction.restartCore();
        final second = coreAction.restartCore();
        await Future<void>.delayed(Duration.zero);

        expect(coreAction.lifecycleRestartCount, 1);
        restartCompleter.complete(_restartResult);
        await Future.wait([first, second]);

        expect(setupAction.applyProfileCount, 1);
      },
    );

    test('reapplies the latest request without restarting twice', () async {
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(coreMocks().controller),
          coreActionProvider.overrideWith(_TestCoreAction.new),
          setupActionProvider.overrideWith(_TestSetupAction.new),
        ],
      );
      addTearDown(container.dispose);
      final coreAction =
          container.read(coreActionProvider.notifier) as _TestCoreAction;
      final setupAction =
          container.read(setupActionProvider.notifier) as _TestSetupAction;
      final restartCompleter = Completer<CoreLifecycleResult>();
      final firstApplyStarted = Completer<void>();
      final firstApplyCompleter = Completer<void>();
      coreAction.restartCompleter = restartCompleter;
      setupAction.firstApplyStarted = firstApplyStarted;
      setupAction.firstApplyCompleter = firstApplyCompleter;

      final first = coreAction.restartCore();
      await Future<void>.delayed(Duration.zero);
      restartCompleter.complete(_restartResult);
      await firstApplyStarted.future;

      final second = coreAction.restartCore();
      firstApplyCompleter.complete();
      await Future.wait([first, second]);

      expect(coreAction.lifecycleRestartCount, 1);
      expect(setupAction.applyProfileCount, 2);
    });

    test('surfaces a failed restart to its caller as a rejection', () async {
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(coreMocks().controller),
          coreActionProvider.overrideWith(_TestCoreAction.new),
          setupActionProvider.overrideWith(_TestSetupAction.new),
        ],
      );
      addTearDown(container.dispose);
      final coreAction =
          container.read(coreActionProvider.notifier) as _TestCoreAction;
      final restartCompleter = Completer<CoreLifecycleResult>();
      coreAction.restartCompleter = restartCompleter;

      final restart = coreAction.restartCore();
      restartCompleter.completeError(StateError('core is gone'));

      await expectLater(restart, throwsA(isA<StateError>()));
      expect(container.read(coreStatusProvider), CoreStatus.disconnected);

      // The failed operation must not latch: a later restart still runs.
      coreAction.restartCompleter = null;
      await coreAction.restartCore();
      expect(coreAction.lifecycleRestartCount, 2);
      expect(container.read(coreStatusProvider), CoreStatus.connected);
    });

    test(
      'startCore leaves status and initCore to the superseding operation',
      () async {
        final container = ProviderContainer(
          overrides: [coreActionProvider.overrideWith(_TestCoreAction.new)],
        );
        addTearDown(container.dispose);
        final coreAction =
            container.read(coreActionProvider.notifier) as _TestCoreAction;
        coreAction.startResult = const CoreLifecycleResult(
          revision: 1,
          outcome: CoreLifecycleOutcome.superseded,
        );

        await coreAction.startCore();

        expect(coreAction.initCoreCount, 0);
        expect(container.read(coreStatusProvider), CoreStatus.connecting);
      },
    );

    test('startCore treats a coalesced outcome as applied', () async {
      final container = ProviderContainer(
        overrides: [coreActionProvider.overrideWith(_TestCoreAction.new)],
      );
      addTearDown(container.dispose);
      final coreAction =
          container.read(coreActionProvider.notifier) as _TestCoreAction;
      coreAction.startResult = const CoreLifecycleResult(
        revision: 1,
        outcome: CoreLifecycleOutcome.coalesced,
      );

      await coreAction.startCore();

      expect(coreAction.initCoreCount, 1);
      expect(container.read(coreStatusProvider), CoreStatus.connected);
    });

    test(
      'restartCore leaves status and initCore to the superseding operation',
      () async {
        final container = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(coreMocks().controller),
            coreActionProvider.overrideWith(_TestCoreAction.new),
            setupActionProvider.overrideWith(_TestSetupAction.new),
          ],
        );
        addTearDown(container.dispose);
        final coreAction =
            container.read(coreActionProvider.notifier) as _TestCoreAction;
        final setupAction =
            container.read(setupActionProvider.notifier) as _TestSetupAction;
        coreAction.restartCompleter = Completer<CoreLifecycleResult>()
          ..complete(
            const CoreLifecycleResult(
              revision: 1,
              outcome: CoreLifecycleOutcome.superseded,
            ),
          );

        final applied = await coreAction.restartCore();

        expect(applied, isFalse);
        expect(coreAction.initCoreCount, 0);
        expect(container.read(coreStatusProvider), CoreStatus.connecting);
        expect(setupAction.setRunningCount, 0);
        expect(setupAction.applyProfileCount, 0);
      },
    );

    test('restartCore treats a coalesced outcome as applied', () async {
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(coreMocks().controller),
          coreActionProvider.overrideWith(_TestCoreAction.new),
          setupActionProvider.overrideWith(_TestSetupAction.new),
        ],
      );
      addTearDown(container.dispose);
      final coreAction =
          container.read(coreActionProvider.notifier) as _TestCoreAction;
      coreAction.restartCompleter = Completer<CoreLifecycleResult>()
        ..complete(
          const CoreLifecycleResult(
            revision: 1,
            outcome: CoreLifecycleOutcome.coalesced,
          ),
        );

      await coreAction.restartCore();

      expect(coreAction.initCoreCount, 1);
      expect(container.read(coreStatusProvider), CoreStatus.connected);
    });
  });

  group('SetupAction', () {
    group('rapid status changes', () {
      test('updates runtime and traffic while core start is pending', () async {
        final startCompleter = Completer<bool>();
        final container = ProviderContainer(
          overrides: [
            initProvider.overrideWithBuild((_, _) => true),
            commonActionProvider.overrideWith(_RaceCommonAction.new),
            setupActionProvider.overrideWith(_RaceSetupAction.new),
          ],
        );
        addTearDown(container.dispose);
        final action =
            container.read(setupActionProvider.notifier) as _RaceSetupAction;
        final commonAction =
            container.read(commonActionProvider.notifier) as _RaceCommonAction;
        action.startCompleter = startCompleter;

        final startFuture = action.setRunning(true);
        final initialRunTime = container.read(runTimeProvider)!;
        await Future<void>.delayed(const Duration(milliseconds: 1100));

        expect(container.read(runTimeProvider), greaterThan(initialRunTime));
        expect(commonAction.trafficFeeds.last, TrafficFeed.everySecond);

        startCompleter.complete(true);
        await startFuture;

        expect(action.transitions, [true]);
        await action.setRunning(false);
        expect(commonAction.trafficFeeds.last, TrafficFeed.off);
      });

      test('serializes listener changes while latest start owns UI', () async {
        final stopCompleter = Completer<bool>();
        final container = ProviderContainer(
          overrides: [
            initProvider.overrideWithBuild((_, _) => true),
            commonActionProvider.overrideWith(_RaceCommonAction.new),
            setupActionProvider.overrideWith(_RaceSetupAction.new),
          ],
        );
        addTearDown(container.dispose);
        final action =
            container.read(setupActionProvider.notifier) as _RaceSetupAction;
        await action.setRunning(true);
        action.transitions.clear();
        action.applyProfileDebounceCount = 0;
        action.stopCompleter = stopCompleter;

        final stopFuture = action.setRunning(false);
        await Future<void>.delayed(Duration.zero);
        expect(action.transitions, [false]);

        final startFuture = action.setRunning(true);

        expect(container.read(runTimeProvider), isNotNull);

        stopCompleter.complete(true);
        await Future.wait([stopFuture, startFuture]);

        expect(action.transitions, [false, true]);
        expect(container.read(runTimeProvider), isNotNull);
        expect(container.read(isStartProvider), isTrue);
        expect(action.applyProfileDebounceCount, 1);
        expect(action.resetCoreTrafficCount, 0);

        await action.setRunning(false);
      });

      test('newer stop prevents stale start continuation', () async {
        final startCompleter = Completer<bool>();
        final container = ProviderContainer(
          overrides: [
            initProvider.overrideWithBuild((_, _) => true),
            commonActionProvider.overrideWith(_RaceCommonAction.new),
            setupActionProvider.overrideWith(_RaceSetupAction.new),
            // Bypassing private addresses computes the routes in an isolate,
            // which outlasts the zero delay below.
            networkSettingProvider.overrideWithBuild(
              (_, _) => const NetworkProps(bypassPrivateRoute: false),
            ),
          ],
        );
        addTearDown(container.dispose);
        final action =
            container.read(setupActionProvider.notifier) as _RaceSetupAction;
        action.startCompleter = startCompleter;

        final startFuture = action.setRunning(true);
        await Future<void>.delayed(Duration.zero);
        expect(action.transitions, [true]);

        final stopFuture = action.setRunning(false);
        expect(container.read(runTimeProvider), isNull);

        startCompleter.complete(true);
        await Future.wait([startFuture, stopFuture]);

        expect(action.transitions, [true, false]);
        expect(container.read(runTimeProvider), isNull);
        expect(container.read(isStartProvider), isFalse);
        expect(action.applyProfileDebounceCount, 0);
        expect(action.resetCoreTrafficCount, 1);
      });

      test('skips an intermediate stop when a newer start is queued', () async {
        final startCompleter = Completer<bool>();
        final container = ProviderContainer(
          overrides: [
            initProvider.overrideWithBuild((_, _) => true),
            commonActionProvider.overrideWith(_RaceCommonAction.new),
            setupActionProvider.overrideWith(_RaceSetupAction.new),
          ],
        );
        addTearDown(container.dispose);
        final action =
            container.read(setupActionProvider.notifier) as _RaceSetupAction;
        action.startCompleter = startCompleter;

        final firstStart = action.setRunning(true);
        while (action.transitions.isEmpty) {
          await Future<void>.delayed(Duration.zero);
        }
        final stop = action.setRunning(false);
        final latestStart = action.setRunning(true);

        startCompleter.complete(true);
        await Future.wait([firstStart, stop, latestStart]);

        expect(action.transitions, [true, true]);
        expect(container.read(isStartProvider), isTrue);
        expect(action.applyProfileDebounceCount, 1);
        expect(action.resetCoreTrafficCount, 0);

        await action.setRunning(false);
      });

      test('stale initialization cannot start after a newer stop', () async {
        final container = ProviderContainer(
          overrides: [
            initProvider.overrideWithBuild((_, _) => true),
            commonActionProvider.overrideWith(_RaceCommonAction.new),
            setupActionProvider.overrideWith(_InitializingSetupAction.new),
          ],
        );
        addTearDown(container.dispose);
        final action =
            container.read(setupActionProvider.notifier)
                as _InitializingSetupAction;

        final start = action.setRunning(true, initialize: true);
        final stop = action.setRunning(false);
        await stop;

        expect(action.transitions, [false]);
        expect(container.read(isStartProvider), isFalse);

        action.continueInitialization();
        await start;

        expect(action.transitions, [false]);
        expect(container.read(isStartProvider), isFalse);
      });

      test(
        'keeps suspended startup local until the listener resumes',
        () async {
          final container = ProviderContainer(
            overrides: [
              initProvider.overrideWithBuild((_, _) => true),
              suspendProvider.overrideWithValue(true),
              commonActionProvider.overrideWith(_RaceCommonAction.new),
              setupActionProvider.overrideWith(_RaceSetupAction.new),
            ],
          );
          addTearDown(container.dispose);
          final action =
              container.read(setupActionProvider.notifier) as _RaceSetupAction;

          await action.setRunning(true);

          expect(action.transitions, isEmpty);
          expect(container.read(isStartProvider), isTrue);
          expect(action.applyProfileDebounceCount, 1);

          await action.setRunning(false);
          expect(action.transitions, [false]);
        },
      );
    });

    test(
      'restarts core after newly granting admin during config update',
      () async {
        late _AuthorizationSetupAction setupAction;
        late _TestCoreAction coreAction;
        final container = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(coreMocks().controller),
            setupActionProvider.overrideWith(() {
              setupAction = _HandoffSetupAction([AuthorizeCode.success]);
              return setupAction;
            }),
            coreActionProvider.overrideWith(() {
              coreAction = _TestCoreAction();
              return coreAction;
            }),
          ],
        );
        addTearDown(container.dispose);
        container
            .read(patchClashConfigProvider.notifier)
            .update((state) => state.copyWith.tun(enable: true));
        container.read(setupActionProvider);
        container.read(coreActionProvider);

        await setupAction.updateConfig();

        expect(setupAction.authorizationRequestCount, 1);
        expect(container.read(tunAuthorizationStateProvider), isA<TunGrant>());
        expect(coreAction.lifecycleRestartCount, 1);
      },
    );

    test(
      'a config Core rejects on the handoff path reports failure, not success',
      () async {
        late _AuthorizationSetupAction setupAction;
        late _TestCoreAction coreAction;
        final container = ProviderContainer(
          overrides: [
            coreHandlerProvider.overrideWithValue(coreMocks().controller),
            currentProfileProvider.overrideWithValue(null),
            setupActionProvider.overrideWith(() {
              setupAction = _AuthorizationSetupAction([AuthorizeCode.success]);
              return setupAction;
            }),
            coreActionProvider.overrideWith(() {
              coreAction = _TestCoreAction()
                ..restartResult = const CoreLifecycleResult(
                  revision: 1,
                  outcome: CoreLifecycleOutcome.superseded,
                );
              return coreAction;
            }),
          ],
        );
        addTearDown(container.dispose);
        container
            .read(patchClashConfigProvider.notifier)
            .update((state) => state.copyWith.tun(enable: true));
        container.read(setupActionProvider);
        container.read(coreActionProvider);

        final succeeded = await setupAction.applyProfile(force: true);

        expect(coreAction.lifecycleRestartCount, 1);
        expect(succeeded, isFalse);
      },
    );

    test('a restart whose apply needs TUN authorization asks before it '
        'restarts the Core, so it never waits on itself', () async {
      late _HandoffSetupAction setupAction;
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(coreMocks().controller),
          coreActionProvider.overrideWith(_TestCoreAction.new),
          setupActionProvider.overrideWith(() {
            setupAction = _HandoffSetupAction([AuthorizeCode.success]);
            return setupAction;
          }),
        ],
      );
      addTearDown(container.dispose);
      container
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith.tun(enable: true));
      container.read(setupActionProvider);
      final coreAction =
          container.read(coreActionProvider.notifier) as _TestCoreAction;

      final applied = await coreAction.restartCore().timeout(
        const Duration(seconds: 5),
      );

      expect(applied, isTrue);
      expect(setupAction.authorizationRequestCount, 1);
      expect(coreAction.lifecycleRestartCount, 1);
      expect(container.read(tunAuthorizationStateProvider), isA<TunGrant>());
    });

    test('reopens authorization and propagates a failed restart', () async {
      late _AuthorizationSetupAction setupAction;
      final container = ProviderContainer(
        overrides: [
          coreHandlerProvider.overrideWithValue(coreMocks().controller),
          currentProfileProvider.overrideWithValue(null),
          setupActionProvider.overrideWith(() {
            setupAction = _AuthorizationSetupAction([AuthorizeCode.success]);
            return setupAction;
          }),
          coreActionProvider.overrideWith(_FailingRestartCoreAction.new),
        ],
      );
      addTearDown(container.dispose);
      container
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith.tun(enable: true));
      container.read(setupActionProvider);
      container.read(coreActionProvider);

      await expectLater(
        setupAction.applyProfile(force: true),
        throwsA(same(_restartFailure)),
      );

      expect(container.read(tunAuthorizationStateProvider), isA<TunUnasked>());
    });

    test('asks once while an authorization request is pending', () async {
      final pending = Completer<AuthorizeCode>();
      late _AuthorizationSetupAction setupAction;
      final container = ProviderContainer(
        overrides: [
          setupActionProvider.overrideWith(() {
            setupAction = _AuthorizationSetupAction([], pending: pending);
            return setupAction;
          }),
        ],
      );
      addTearDown(container.dispose);
      container.read(setupActionProvider);

      final first = setupAction.requestAdmin(true);
      expect(container.read(tunAuthorizationStateProvider), isA<TunAsking>());

      expect(await setupAction.requestAdmin(true), isNull);
      expect(setupAction.authorizationRequestCount, 1);

      pending.complete(AuthorizeCode.success);
      expect(await first, isNotNull);
    });

    test('a failed authorization leaves system DNS off and the tun setting '
        'on', () async {
      TestWidgetsFlutterBinding.ensureInitialized();
      loadAppLocalizations(const Locale('en'));
      late _AuthorizationSetupAction setupAction;
      final container = ProviderContainer(
        overrides: [
          setupActionProvider.overrideWith(() {
            setupAction = _AuthorizationSetupAction([AuthorizeCode.error]);
            return setupAction;
          }),
        ],
      );
      addTearDown(container.dispose);
      container
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith.tun(enable: true));
      container.read(setupActionProvider);

      expect(await setupAction.requestAdmin(true), isNull);

      expect(container.read(patchClashConfigProvider).tun.enable, isTrue);
      expect(
        await setupAction.requestAdmin(
          container.read(patchClashConfigProvider).tun.enable,
        ),
        isNull,
      );
      expect(setupAction.authorizationRequestCount, 1);
    });
  });
}

class _BootSetup extends SetupAction {
  @override
  Future<void> initStatus() async {}
}

class _BootUpdate extends UpdateAction {
  @override
  Future<void> settle() async {}
}

class _BootResources extends ResourcesAction {
  @override
  Future<void> autoUpdate() async {}
}

class _TestCoreAction extends CoreAction {
  int lifecycleRestartCount = 0;
  int initCoreCount = 0;
  Completer<CoreLifecycleResult>? restartCompleter;
  Completer<CoreLifecycleResult>? startCompleter;
  CoreLifecycleResult startResult = _restartResult;
  CoreLifecycleResult restartResult = _restartResult;

  @override
  Future<void> initCore() async {
    initCoreCount++;
  }

  @override
  Future<CoreLifecycleResult> startLifecycle() {
    return startCompleter?.future ?? Future.value(startResult);
  }

  @override
  Future<CoreLifecycleResult> restartLifecycle() {
    lifecycleRestartCount++;
    return restartCompleter?.future ?? Future.value(restartResult);
  }
}

class _ApplyRecordingSetupAction extends SetupAction {
  int applyCount = 0;

  @override
  void applyProfileDebounce({bool silence = false, bool force = false}) {
    applyCount++;
  }
}

class _TestSetupAction extends SetupAction {
  int setRunningCount = 0;
  int applyProfileCount = 0;
  bool setRunningResult = true;
  Completer<void>? firstApplyStarted;
  Completer<void>? firstApplyCompleter;

  @override
  Future<bool> setRunning(bool running, {bool initialize = false}) async =>
      true;

  @override
  Future<SetupResult> runSetup({
    bool silence = false,
    bool force = false,
    Future<void> Function()? preloadInvoke,
    CoreRestart? restart,
  }) async {
    if (preloadInvoke != null) {
      setRunningCount++;
      return setRunningResult ? SetupResult.applied : SetupResult.failed;
    }
    applyProfileCount++;
    if (applyProfileCount == 1) {
      firstApplyStarted?.complete();
      await firstApplyCompleter?.future;
    }
    return SetupResult.applied;
  }
}

const _restartResult = CoreLifecycleResult(
  revision: 1,
  outcome: CoreLifecycleOutcome.applied,
);

class _FailingRestartCoreAction extends _TestCoreAction {
  @override
  Future<CoreLifecycleResult> restartLifecycle() async {
    throw _restartFailure;
  }
}

final _restartFailure = Exception('restart failed');

class _AuthorizationSetupAction extends SetupAction {
  final List<AuthorizeCode> authorizationResults;
  final Completer<AuthorizeCode>? pending;
  int authorizationRequestCount = 0;

  _AuthorizationSetupAction(this.authorizationResults, {this.pending});

  @override
  Future<AuthorizeCode> authorizeCore() async {
    final index = authorizationRequestCount++;
    final pending = this.pending;
    if (pending != null) {
      return pending.future;
    }
    return authorizationResults[index];
  }
}

class _HandoffSetupAction extends _AuthorizationSetupAction {
  _HandoffSetupAction(super.authorizationResults);

  @override
  Future<SetupResult> runSetup({
    bool silence = false,
    bool force = false,
    Future<void> Function()? preloadInvoke,
    CoreRestart? restart,
  }) async {
    final grant = await requestAdmin(
      ref.read(patchClashConfigProvider).tun.enable,
    );
    return grant == null ? SetupResult.applied : SetupResult.failed;
  }
}

class _RaceSetupAction extends SetupAction {
  int applyProfileDebounceCount = 0;
  int resetCoreTrafficCount = 0;
  final transitions = <bool>[];
  Completer<bool>? startCompleter;
  Completer<bool>? stopCompleter;

  @override
  void applyProfileDebounce({bool silence = false, bool force = false}) {
    applyProfileDebounceCount++;
  }

  @override
  Future<void> setListening(bool running) async {
    transitions.add(running);
    await (running ? startCompleter : stopCompleter)?.future;
  }

  @override
  void resetCoreTraffic() {
    resetCoreTrafficCount++;
  }
}

class _InitializingSetupAction extends _RaceSetupAction {
  final _initializationCompleter = Completer<void>();

  void continueInitialization() {
    _initializationCompleter.complete();
  }

  @override
  Future<SetupResult> runSetup({
    bool silence = false,
    bool force = false,
    Future<void> Function()? preloadInvoke,
    CoreRestart? restart,
  }) async {
    await _initializationCompleter.future;
    await preloadInvoke?.call();
    return SetupResult.applied;
  }
}

class _RaceCommonAction extends CommonAction {
  final trafficFeeds = <TrafficFeed>[];

  @override
  void setTrafficFeed(TrafficFeed feed) {
    trafficFeeds.add(feed);
  }
}

class _RecordingSetup extends SetupAction {
  final running = <bool>[];

  @override
  Future<bool> setRunning(bool running, {bool initialize = false}) async {
    this.running.add(running);
    return true;
  }
}
