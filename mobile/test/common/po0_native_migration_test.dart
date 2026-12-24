import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/po0_native_migration.dart';
import 'package:fl_clash/common/po0_whitelist.dart';
import 'package:fl_clash/database/database.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/app_paths.dart';
import '../helpers/database.dart';
import '../helpers/preferences.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late Directory home;
  const config = Config(themeProps: defaultThemeProps);
  const whitelist = {
    'enabled': true,
    'entries': [
      {'id': 'a', 'value': 'pgnfw_example', 'kind': 'po0'},
    ],
  };
  setUp(() async {
    home = await Directory.systemTemp.createTemp('po0-import');
    addTearDown(() => home.delete(recursive: true));
    await useAppPaths(home);
    await mockPreferences();
    useTestDatabase();
    await File('${home.path}/.po0-migrated-v9').create();
  });

  test(
    'imports Tauri subscriptions despite its marker and leaves other files untouched',
    () async {
      final dir = await Directory('${home.path}/profiles').create();
      final existing = await File('${dir.path}/1.yaml').writeAsString('keep');
      await File('${dir.path}/cache.yaml').writeAsString('rules: []');
      final index = await File('${home.path}/profiles.yaml').writeAsString('''
current: b
items:
- {uid: a, type: remote, url: 'https://example.org/a'}
- {uid: b, type: remote, file: cache.yaml, url: 'https://example.org/b'}
- {uid: c, type: merge, file: Merge.yaml}
''');
      final saved = await Po0NativeMigration.runOnce(() async => config, null);
      expect(saved.currentProfileId, 3);
      expect(await existing.readAsString(), 'keep');
      expect(await File('${dir.path}/3.yaml').readAsString(), 'rules: []');
      await index.writeAsString(
        '- {uid: d, type: local}\n',
        mode: FileMode.append,
      );
      await Po0NativeMigration.runOnce(() async => saved, null);
      expect(await database.profilesDao.query().get(), hasLength(2));
    },
  );

  test(
    'retries a failed import from a separate Windows data directory',
    () async {
      final old = await Directory(
        '${home.path}/old/core',
      ).create(recursive: true);
      final settings = await File(
        '${old.path}/settings.json',
      ).writeAsString('{');
      await Po0NativeMigration.runOnce(
        () async => config,
        null,
        legacyHome: old.parent.path,
      );
      await settings.writeAsString(
        jsonEncode({
          'profiles': [
            {
              'id': 'sub',
              'kind': 'subscription',
              'url': 'https://example.org/sub',
            },
          ],
          'whitelist': whitelist,
        }),
      );
      final saved = await Po0NativeMigration.runOnce(
        () async => config,
        null,
        legacyHome: old.parent.path,
      );
      expect(saved.currentProfileId, 1);
      expect(
        (await database.profilesDao.query().get()).single.url,
        'https://example.org/sub',
      );
      final service = Po0WhitelistService.instance;
      await service.reloadFromDisk();
      expect(service.enabled, isTrue);
      expect(service.entries.single.value, 'pgnfw_example');
    },
  );
  test(
    'an empty desktop index falls back to native data and preserves newer whitelist edits',
    () async {
      await File('${home.path}/profiles.yaml').writeAsString('items: []');
      final file = await File(
        '${home.path}/po0_whitelist.json',
      ).writeAsString(jsonEncode(whitelist));
      final core = await Directory('${home.path}/core').create();
      await File('${core.path}/settings.json').writeAsString(
        jsonEncode({
          'profiles': [
            {'id': 'sub', 'url': 'https://example.org/one'},
          ],
          'whitelist': {'enabled': false, 'entries': []},
        }),
      );
      await Po0NativeMigration.runOnce(() async => config, null);
      expect(
        (await database.profilesDao.query().get()).single.url,
        'https://example.org/one',
      );
      expect(jsonDecode(await file.readAsString()), whitelist);
    },
  );
  test(
    'Android v5 and v6.1 import both switches and tokens before preferences are rewritten',
    () async {
      final stored = <String, Object?>{
        'po0FirewallProps': {
          'enable': false,
          'ggyEnable': true,
          'pollSeconds': 25,
          'tokens': 'pgnfw_first,pgnfw_second',
          'tokenEntries': [
            {'name': 'home', 'token': 'pgnfw_first'},
          ],
          'ggyEntries': [
            {
              'name': 'work',
              'token': 'https://www.guguyun.com/f/whitelist?token=example',
            },
          ],
        },
      };
      await Po0NativeMigration.runOnce(() async {
        stored.clear();
        return config;
      }, stored);
      final service = Po0WhitelistService.instance;
      await service.reloadFromDisk();
      expect(service.enabled, isTrue);
      expect(service.entries, hasLength(3));
      expect(service.entries.first.name, 'home');
      expect(service.entries.first.intervalSecs, 25);
      expect(service.entries[1].kind, Po0WhitelistKind.ggy);
    },
  );

  test(
    'Android native profiles can store any profile kind as text links',
    () async {
      final core = await Directory('${home.path}/core').create();
      final dir = await Directory('${core.path}/profiles').create();
      const links = 'trojan://test@example.org:443#Example';
      for (final id in ['remote', 'manual', 'file']) {
        await File('${dir.path}/$id.txt').writeAsString(links);
      }
      await File('${core.path}/settings.json').writeAsString(
        jsonEncode({
          'currentProfile': 'manual',
          'profiles': [
            {
              'id': 'remote',
              'kind': 'subscription',
              'name': 'A',
              'url': 'https://example.org/sub',
              'manualUpdate': true,
              'updateHours': 8,
              'selections': {'group': 'proxy'},
            },
            {'id': 'manual', 'kind': 'links', 'name': 'B'},
            {'id': 'file', 'kind': 'file', 'name': 'C'},
          ],
          'whitelist': {
            'enabled': true,
            'entries': [
              {
                'id': 'v7',
                'value': 'https://www.guguyun.com/f/whitelist?token=first',
              },
              {
                'id': 'v86',
                'value': 'pgnfw_second',
                'slot': 2,
                'intervalSecs': 15,
              },
              {'id': 'v87', 'kind': 'ggy', 'value': 'third'},
            ],
          },
        }),
      );
      final saved = await Po0NativeMigration.runOnce(() async => config, null);
      expect(saved.currentProfileId, 2);
      final profiles = await database.profilesDao.query().get();
      expect(profiles, hasLength(3));
      expect(profiles.first.autoUpdate, isFalse);
      expect(profiles.first.autoUpdateDuration, const Duration(hours: 8));
      expect(profiles.first.selectedMap, {'group': 'proxy'});
      for (final profile in profiles) {
        final file = 'po0-nodes-${profile.id}.links';
        expect(await File('${home.path}/profiles/$file').readAsString(), links);
        expect(
          await File('${home.path}/profiles/${profile.id}.yaml').readAsString(),
          contains(file),
        );
      }
      final service = Po0WhitelistService.instance;
      await service.reloadFromDisk();
      expect(service.entries.map((e) => e.kind), [
        Po0WhitelistKind.ggy,
        Po0WhitelistKind.po0,
        Po0WhitelistKind.ggy,
      ]);
      expect(service.entries[1].slot, 2);
      expect(service.entries[1].intervalSecs, 15);
    },
  );

  test(
    'Windows reads Tauri files in Roaming and merges missing native subscriptions by URL',
    () async {
      final roaming = await Directory('${home.path}/roaming').create();
      final desktop = await Directory('${roaming.path}/profiles').create();
      await File(
        '${desktop.path}/po0-nodes.links',
      ).writeAsString('trojan://test@example.org:443#A');
      await File('${roaming.path}/profiles.yaml').writeAsString('''
current: b
items:
- {uid: a, type: remote, name: edited, url: 'https://example.org/a'}
- {uid: b, type: local, file: po0-nodes.yaml, name: manual}
''');
      await File(
        '${roaming.path}/po0_whitelist.json',
      ).writeAsString(jsonEncode(whitelist));
      final core = await Directory(
        '${roaming.path}/core/profiles',
      ).create(recursive: true);
      await File('${core.path}/a.yaml').writeAsString('rules: []');
      await File('${core.parent.path}/settings.json').writeAsString(
        jsonEncode({
          'currentProfile': 'a',
          'profiles': [
            {'id': 'a', 'name': 'old', 'url': 'https://example.org/a'},
            {'id': 'c', 'name': 'third', 'url': 'https://example.org/c'},
          ],
        }),
      );
      final saved = await Po0NativeMigration.runOnce(
        () async => config,
        null,
        legacyHome: roaming.path,
      );
      expect(saved.currentProfileId, 2);
      expect((await database.profilesDao.query().get()).map((e) => e.label), [
        'edited',
        'manual',
        'third',
      ]);
      expect(
        await File('${home.path}/profiles/1.yaml').readAsString(),
        'rules: []',
      );
      expect(
        await File('${home.path}/profiles/po0-nodes-2.links').exists(),
        isTrue,
      );
      expect(
        jsonDecode(
          await File('${home.path}/po0_whitelist.json').readAsString(),
        ),
        whitelist,
      );
    },
  );
  test(
    'a missing local file retries without duplicating or replacing the current subscription',
    () async {
      final core = await Directory(
        '${home.path}/core/profiles',
      ).create(recursive: true);
      await File('${core.parent.path}/settings.json').writeAsString(
        jsonEncode({
          'profiles': [
            {'id': 'a', 'url': 'https://example.org/one'},
            {'id': 'b', 'name': 'local', 'kind': 'file'},
          ],
        }),
      );
      final first = await Po0NativeMigration.runOnce(() async => config, null);
      expect(first.currentProfileId, 1);
      expect(await database.profilesDao.query().get(), hasLength(1));
      await File('${core.path}/b.yaml').writeAsString('rules: []');
      final next = await Po0NativeMigration.runOnce(() async => first, null);
      expect(next.currentProfileId, 1);
      expect(await database.profilesDao.query().get(), hasLength(2));
      expect(
        await File('${home.path}/profiles/2.yaml').readAsString(),
        'rules: []',
      );
    },
  );
}
