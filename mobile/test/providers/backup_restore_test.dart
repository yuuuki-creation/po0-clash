import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/dav_client.dart';
import 'package:fl_clash/database/backup.dart';
import 'package:fl_clash/database/database.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/state.dart' show mitmModuleSourcesOf;
import 'package:flutter/widgets.dart' show Locale;
import 'package:flutter_test/flutter_test.dart';
import 'package:path/path.dart';
import 'package:riverpod/riverpod.dart';

import '../helpers/app_paths.dart';
import '../helpers/core_mocks.dart';
import '../helpers/module_reads.dart';
import '../helpers/preferences.dart';

enum _Source { local, webDAV }

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late Directory home;
  late File archive;
  late File target;
  late ProviderContainer container;

  const bodyU = '#!name=U\n[MITM]\nskip-server-cert-verify = true';
  const bodyV = '#!name=V\n[MITM]\nskip-server-cert-verify = true';

  ProviderContainer moduleContainer() {
    final mocks = coreMocks();
    stubModuleReads(mocks.api, (text, _) {
      expect(text, anyOf(bodyU, bodyV));
      return moduleRead(
        asksConsent: true,
        meta: {'name': text == bodyU ? 'U' : 'V'},
      );
    });
    return ProviderContainer(
      overrides: [coreHandlerProvider.overrideWithValue(mocks.controller)],
    )..listen(configProvider, (_, _) {});
  }

  setUpAll(() async {
    await mockPreferences({'version': 1});
    loadAppLocalizations(const Locale('en'));
  });

  setUp(() async {
    home = await Directory.systemTemp.createTemp('backup-restore-');
    addTearDown(() => home.delete(recursive: true));
    await useAppPaths(home);
    archive = File(join(home.path, 'source.zip'));
    target = File(join(home.path, 'target.sqlite'));
    final previous = database;
    database = Database.onFile(target);
    addTearDown(() async {
      await database.close();
      database = previous;
    });
    container = moduleContainer();
    addTearDown(container.dispose);
  });

  Future<void> reopen() async {
    await database.close();
    database = Database.onFile(target);
  }

  Future<bool> restore(
    _Source source,
    RestoreOption option,
    RestoreStrategy strategy,
  ) async {
    container
        .read(appSettingProvider.notifier)
        .update((state) => state.copyWith(restoreStrategy: strategy));
    final action = container.read(backupActionProvider.notifier);
    if (source == _Source.local) {
      return action.restore(option, (_) async => archive.path);
    }
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final client = DAVClient(
      DAVProps(uri: 'http://127.0.0.1:${server.port}', user: ''),
    );
    server.listen((request) async {
      expect(request.method, 'GET');
      expect(request.uri.path, client.backupFile);
      await archive.openRead().pipe(request.response);
    });
    final overrides = HttpOverrides.current;
    HttpOverrides.global = null;
    try {
      return await action.restore(option, (downloadPath) async {
        await client.download(downloadPath);
        return downloadPath;
      });
    } finally {
      HttpOverrides.global = overrides;
      await server.close(force: true);
    }
  }

  for (final source in _Source.values) {
    for (final option in RestoreOption.values) {
      test(
        'negative version with empty database via ${source.name} ${option.name}',
        () async {
          final empty = join(home.path, 'empty.sqlite');
          await database.customStatement('VACUUM INTO ?', [empty]);
          await writeBackupArchive(
            archivePath: archive.path,
            configMap: const {
              'version': -1,
              'excludeSSIDs': ['incoming'],
            },
            databaseSnapshotPath: empty,
            homeDirPath: home.path,
            entries: const [],
          );
          const profile = Profile(
            id: 9,
            label: 'Target',
            autoUpdateDuration: Duration.zero,
          );
          await database.profilesDao.putAll([profile.toCompanion()]);
          final file = File(await appPath.getProfilePath('9'));
          await file.safeWriteAsString('kept');
          container.read(excludeSSIDsProvider.notifier).value = ['target'];
          MessageException? failure;
          try {
            await restore(source, option, RestoreStrategy.override);
          } on MessageException catch (error) {
            failure = error;
          }
          await reopen();
          expect(await database.profilesDao.query().get(), [profile]);
          expect(container.read(excludeSSIDsProvider), ['target']);
          expect(await file.readAsString(), 'kept');
          expect(failure?.message, currentAppLocalizations.invalidBackupFile);
        },
      );
    }
  }

  final trusted = MitmModule(
    id: 7,
    name: 'U',
    url: 'https://example.invalid/u',
    asksConsent: true,
    accepted: true,
    lastUpdateTime: DateTime(2026),
  );
  final untrusted = trusted.copyWith(
    name: 'V',
    url: 'https://example.invalid/v',
    enabled: false,
    accepted: null,
  );

  Future<File> backUpThenReplace(
    MitmModule? installed, {
    MitmModule? incoming,
  }) async {
    final module = incoming ?? trusted;
    final body = File(join(await appPath.mitmModulesDirPath, trusted.fileName));
    if (module.isRemote) await body.safeWriteAsString(bodyU);
    await database.mitmModulesDao.putAll([module.toCompanion()]);
    await container.read(backupActionProvider.notifier).backup((source) async {
      await File(source).copy(archive.path);
      return true;
    });
    if (installed == null) {
      await database.delete(database.mitmModules).go();
    } else {
      await database.mitmModulesDao.putAll([installed.toCompanion()]);
    }
    await body.safeWriteAsString(installed?.url == trusted.url ? bodyU : bodyV);
    return body;
  }

  Future<void> checkModule(File body, MitmModule expected, String? text) async {
    final installed = await database.mitmModulesDao.query().get();
    expect(installed.single, expected);
    final reader = moduleContainer();
    try {
      reader
          .read(patchClashConfigProvider.notifier)
          .update(
            (state) => state.copyWith(
              geoAutoUpdate: false,
              mitm: state.mitm.copyWith(enable: true),
            ),
          );
      final enabled = await reader
          .listen(enabledMitmModulesProvider.future, (_, _) {})
          .read();
      final source = mitmModuleSourcesOf(installed, enabled).single;
      expect(source.text != null, text == bodyU);
      expect(await body.exists() ? await body.readAsString() : null, text);
      if (source.text != null) {
        expect(enabled.single.details.read.meta.name, 'U');
      }
    } finally {
      reader.dispose();
    }
  }

  for (final source in _Source.values) {
    for (final option in RestoreOption.values) {
      for (final strategy in RestoreStrategy.values) {
        final mode = '${source.name} ${option.name} ${strategy.name}';
        test(
          'different remote source cannot inherit consent via $mode',
          () async {
            final body = await backUpThenReplace(untrusted);
            await checkModule(body, untrusted, bodyV);
            await restore(source, option, strategy);
            await checkModule(body, trusted, null);
            await reopen();
            await checkModule(body, trusted, null);
          },
        );
      }
    }
  }

  for (final strategy in RestoreStrategy.values) {
    test('same remote source keeps its body with ${strategy.name}', () async {
      final body = await backUpThenReplace(
        trusted.copyWith(enabled: false, accepted: false),
      );
      await restore(_Source.local, RestoreOption.all, strategy);
      await checkModule(body, trusted, bodyU);
      await reopen();
      await checkModule(body, trusted, bodyU);
    });

    test(
      'module rollback restores the prior body with ${strategy.name}',
      () async {
        final body = await backUpThenReplace(untrusted);
        await database.customStatement(
          "CREATE TRIGGER abort_restore BEFORE INSERT ON mitm_modules BEGIN SELECT RAISE(ABORT, 'stop restore'); END",
        );
        await expectLater(
          restore(_Source.webDAV, RestoreOption.onlyProfiles, strategy),
          throwsA(
            predicate((error) => error.toString().contains('stop restore')),
          ),
        );
        await checkModule(body, untrusted, bodyV);
        await reopen();
        await checkModule(body, untrusted, bodyV);
      },
    );
  }

  test('a missing local module cannot adopt a remote body', () async {
    final local = trusted.copyWith(url: null);
    final body = await backUpThenReplace(untrusted, incoming: local);
    await restore(_Source.local, RestoreOption.all, RestoreStrategy.override);
    await reopen();
    await checkModule(body, local, null);
  });

  for (final installed in [null, untrusted.copyWith(url: null)]) {
    test(
      'remote restore rejects a ${installed == null ? 'stray' : 'local'} body',
      () async {
        final body = await backUpThenReplace(installed);
        await restore(
          _Source.local,
          RestoreOption.onlyProfiles,
          RestoreStrategy.compatible,
        );
        await reopen();
        await checkModule(body, trusted, null);
      },
    );
  }
}
