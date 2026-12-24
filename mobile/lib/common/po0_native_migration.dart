import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/po0_whitelist.dart';
import 'package:fl_clash/database/database.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:path/path.dart' as p;

class Po0NativeMigration {
  static const _markerName = '.po0-migrated-v9';

  static Future<Config> runOnce(
    Config config,
    Map<String, Object?>? storedConfigMap,
  ) async {
    final home = await appPath.homeDirPath;
    final marker = File(p.join(home, _markerName));
    if (await marker.exists()) {
      return config;
    }

    var nextConfig = config;
    final coreDir = Directory(p.join(home, 'core'));
    final nativeSettingsFile = File(p.join(coreDir.path, 'settings.json'));

    try {
      final whitelist = File(p.join(home, 'po0_whitelist.json'));
      final roaming = Platform.environment['APPDATA'];
      if (Platform.isWindows && roaming != null && !await whitelist.exists()) {
        final previous = File(p.join(roaming, po0AppId, 'po0_whitelist.json'));
        if (await previous.exists()) await previous.copy(whitelist.path);
      }
      if (await nativeSettingsFile.exists()) {
        nextConfig = await _migrateFromNative(
          config,
          coreDir,
          nativeSettingsFile,
        );
      } else if (storedConfigMap != null && !await whitelist.exists()) {
        await _migrateFlutter6Whitelist(storedConfigMap);
      }
    } catch (e) {
      commonPrint.log(
        'Po0NativeMigration failed: $e',
        logLevel: LogLevel.warning,
      );
    }

    try {
      await marker.writeAsString('migrated\n');
    } catch (_) {}
    return nextConfig;
  }

  static Future<Config> _migrateFromNative(
    Config config,
    Directory coreDir,
    File settingsFile,
  ) async {
    final raw = json.decode(await settingsFile.readAsString());
    if (raw is! Map<String, dynamic>) return config;

    final profilesDir = Directory(await appPath.profilesPath);
    await profilesDir.create(recursive: true);
    final nativeProfilesDir = Directory(p.join(coreDir.path, 'profiles'));

    final existingProfiles = await database.profilesDao.query().get();
    var nextId = existingProfiles.isEmpty
        ? 1
        : existingProfiles.map((e) => e.id).reduce((a, b) => a > b ? a : b) + 1;
    final imported = <Profile>[...existingProfiles];
    int? selectedProfileId = config.currentProfileId;
    final currentNativeId = raw['currentProfile']?.toString();

    final nativeProfiles = raw['profiles'];
    if (nativeProfiles is List) {
      for (final item in nativeProfiles) {
        if (item is! Map<String, dynamic>) continue;
        final id = item['id']?.toString() ?? '';
        if (id.isEmpty) continue;
        final name = (item['name']?.toString() ?? '').trim();
        final kind = (item['kind']?.toString() ?? 'subscription').toLowerCase();
        final url = (item['url']?.toString() ?? '').trim();

        final alreadyExists = imported.any(
          (pItem) =>
              (url.isNotEmpty && pItem.url == url) ||
              (url.isEmpty && pItem.label == name && name.isNotEmpty),
        );
        if (alreadyExists) {
          if (id == currentNativeId) {
            final match = imported.firstWhere(
              (pItem) =>
                  (url.isNotEmpty && pItem.url == url) ||
                  (url.isEmpty && pItem.label == name),
            );
            selectedProfileId = match.id;
          }
          continue;
        }

        final assignedId = nextId++;
        final destYaml = File(p.join(profilesDir.path, '$assignedId.yaml'));

        if (kind == 'links' || kind == 'nodes') {
          final linksFile = File(p.join(nativeProfilesDir.path, '$id.links'));
          if (await linksFile.exists()) {
            final destLinks = File(
              p.join(profilesDir.path, 'po0-nodes-$assignedId.links'),
            );
            await linksFile.copy(destLinks.path);
            await destYaml.writeAsString(
              _renderManualNodesYaml('po0-nodes-$assignedId.links'),
            );
          }
        } else {
          final srcYaml = File(p.join(nativeProfilesDir.path, '$id.yaml'));
          if (await srcYaml.exists()) {
            await srcYaml.copy(destYaml.path);
          }
        }

        final isRemote =
            kind == 'subscription' &&
            (url.startsWith('http://') || url.startsWith('https://'));
        imported.add(
          Profile(
            id: assignedId,
            type: isRemote ? ProfileType.url : ProfileType.file,
            label: name.isEmpty ? 'Profile $assignedId' : name,
            url: isRemote ? url : '',
            lastUpdateDate: DateTime.now(),
            autoUpdateDuration: defaultUpdateDuration,
          ),
        );
        if (id == currentNativeId) {
          selectedProfileId = assignedId;
        }
      }
    }

    if (imported.length != existingProfiles.length) {
      await database.batch((batch) {
        database.profilesDao.setAllWithBatch(batch, imported);
      });
    }

    final wlRaw = raw['whitelist'];
    final whitelist = File(
      p.join(await appPath.homeDirPath, 'po0_whitelist.json'),
    );
    if (wlRaw is Map<String, dynamic> && !await whitelist.exists()) {
      final entries = <Map<String, dynamic>>[];
      final list = wlRaw['entries'];
      if (list is List) {
        for (final entry in list) {
          if (entry is Map<String, dynamic>) {
            entries.add(entry);
          }
        }
      }
      await whitelist.writeAsString(
        json.encode({'enabled': wlRaw['enabled'] == true, 'entries': entries}),
      );
    }

    if (selectedProfileId != config.currentProfileId) {
      final updated = config.copyWith(currentProfileId: selectedProfileId);
      await preferences.saveConfig(updated);
      return updated;
    }
    return config;
  }

  static Future<void> _migrateFlutter6Whitelist(
    Map<String, Object?> storedConfigMap,
  ) async {
    final props = storedConfigMap['po0FirewallProps'];
    if (props is! Map) return;
    final enabled = props['enable'] == true;
    final pollSeconds = (props['pollSeconds'] is int)
        ? props['pollSeconds'] as int
        : 5;
    final entries = <Map<String, dynamic>>[];
    var seq = 0;

    for (final spec in [
      ('tokenEntries', Po0WhitelistKind.po0),
      ('ggyEntries', Po0WhitelistKind.ggy),
    ]) {
      final list = props[spec.$1];
      if (list is! List) continue;
      for (final item in list) {
        if (item is! Map) continue;
        final token = (item['token']?.toString() ?? '').trim();
        final name = (item['name']?.toString() ?? '').trim();
        for (final parsed in Po0WhitelistService.parseManySecrets(
          token,
          hint: spec.$2,
        )) {
          if (!entries.any(
            (e) => e['kind'] == parsed.kind.name && e['value'] == parsed.value,
          )) {
            entries.add({
              'id': 'fl6_${seq++}',
              'name': name,
              'value': parsed.value,
              'kind': parsed.kind.name,
              if (parsed.slot != null) 'slot': parsed.slot,
              if (parsed.base != null) 'base': parsed.base,
              'intervalSecs': pollSeconds,
            });
          }
        }
      }
    }
    final legacyTokens = props['tokens']?.toString() ?? '';
    if (legacyTokens.trim().isNotEmpty) {
      for (final parsed in Po0WhitelistService.parseManySecrets(
        legacyTokens,
        hint: Po0WhitelistKind.po0,
      )) {
        if (!entries.any(
          (e) => e['kind'] == parsed.kind.name && e['value'] == parsed.value,
        )) {
          entries.add({
            'id': 'fl6_${seq++}',
            'name': '',
            'value': parsed.value,
            'kind': parsed.kind.name,
            if (parsed.slot != null) 'slot': parsed.slot,
            'intervalSecs': pollSeconds,
          });
        }
      }
    }

    if (entries.isEmpty && !enabled) return;
    final home = await appPath.homeDirPath;
    await File(
      p.join(home, 'po0_whitelist.json'),
    ).writeAsString(json.encode({'enabled': enabled, 'entries': entries}));
  }

  static String _renderManualNodesYaml(String linksFileName) =>
      '''
mixed-port: 7890
mode: rule
proxy-providers:
  po0-nodes:
    type: file
    path: ./profiles/$linksFileName
    health-check:
      enable: true
      url: https://www.gstatic.com/generate_204
      interval: 300
proxy-groups:
  - name: PROXY
    type: select
    proxies:
      - DIRECT
    use:
      - po0-nodes
rules:
  - MATCH,PROXY
''';
}
