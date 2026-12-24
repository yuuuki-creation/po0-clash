import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/po0_whitelist.dart';
import 'package:fl_clash/database/database.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:path/path.dart' as p;
import 'package:yaml/yaml.dart';

class Po0NativeMigration {
  // Tauri also wrote .po0-migrated-v9 before Flutter used SQLite again.
  static const _markerName = '.po0-flutter-import-v9';

  static Future<Config> runOnce(
    Future<Config> Function() loadConfig,
    Map<String, Object?>? storedConfigMap, {
    String? legacyHome,
  }) async {
    final home = await appPath.homeDirPath;
    final marker = File(p.join(home, _markerName));
    if (await marker.exists()) return loadConfig();
    final roaming = Platform.environment['APPDATA'];
    final source =
        legacyHome ??
        (Platform.isWindows && roaming != null
            ? p.join(roaming, po0AppId)
            : home);
    final core = Directory(p.join(source, 'core'));
    final settings = File(p.join(core.path, 'settings.json'));
    Map<String, dynamic>? native;
    var complete = true;
    try {
      if (await settings.exists()) {
        native =
            jsonDecode(await settings.readAsString()) as Map<String, dynamic>;
      }
    } catch (e) {
      _logFailure(e);
      complete = false;
    }

    // The general preferences upgrade drops po0FirewallProps on its first save.
    try {
      await _importWhitelist(
        home,
        source,
        native?['whitelist'],
        storedConfigMap,
      );
    } catch (e) {
      _logFailure(e);
      complete = false;
    }
    var config = await loadConfig();
    final desktop = File(p.join(source, 'profiles.yaml'));
    try {
      if (await desktop.exists()) {
        final yaml = loadYaml(await desktop.readAsString()) as Map;
        final profiles = <Map<String, dynamic>>[];
        for (final item in yaml['items'] as List? ?? const []) {
          if (item['type'] != 'remote' && item['type'] != 'local') continue;
          profiles.add({
            'id': item['uid'],
            'name': item['name'],
            'kind': item['type'] == 'remote' ? 'subscription' : 'local',
            'url': item['url'],
            'file': item['file'],
          });
        }
        if (profiles.isNotEmpty) {
          final result = await _importProfiles(
            config,
            desktop.parent,
            profiles,
            yaml['current'],
          );
          config = result.config;
          complete = complete && result.complete;
        }
      }
    } catch (e) {
      _logFailure(e);
      complete = false;
    }
    try {
      if (native?['profiles'] case final List profiles
          when profiles.isNotEmpty) {
        final result = await _importProfiles(
          config,
          core,
          profiles.cast<Map<String, dynamic>>(),
          native?['currentProfile'],
        );
        config = result.config;
        complete = complete && result.complete;
      }
      if (complete) await marker.writeAsString('migrated\n');
    } catch (e) {
      _logFailure(e);
    }
    return config;
  }

  static void _logFailure(Object error) {
    commonPrint.log(
      'Po0NativeMigration failed: ${error.runtimeType}',
      logLevel: LogLevel.warning,
    );
  }

  static Future<void> _importWhitelist(
    String home,
    String source,
    Object? native,
    Map<String, Object?>? storedConfig,
  ) async {
    final target = File(p.join(home, 'po0_whitelist.json'));
    if (await target.exists()) return;
    final previous = File(p.join(source, 'po0_whitelist.json'));
    if (await previous.exists()) {
      await _writeWhitelist(
        target,
        jsonDecode(await previous.readAsString()) as Map,
      );
      return;
    }
    if (native is Map &&
        native['entries'] is List &&
        (native['entries'] as List).isNotEmpty) {
      await _writeWhitelist(target, native);
      return;
    }
    if (storedConfig != null) await _migrateFlutterWhitelist(storedConfig);
  }

  static Future<void> _writeWhitelist(File target, Map data) async {
    final tmp = File('${target.path}.import');
    await tmp.writeAsString(jsonEncode(data), flush: true);
    await tmp.rename(target.path);
  }

  static Future<({Config config, bool complete})> _importProfiles(
    Config config,
    Directory profileRoot,
    List<Map<String, dynamic>> nativeProfiles,
    Object? current,
  ) async {
    final profilesDir = Directory(await appPath.profilesPath);
    await profilesDir.create(recursive: true);
    final nativeProfilesDir = Directory(p.join(profileRoot.path, 'profiles'));

    final existingProfiles = await database.profilesDao.query().get();
    var nextId = existingProfiles.isEmpty
        ? 1
        : existingProfiles.map((e) => e.id).reduce((a, b) => a > b ? a : b) + 1;
    final imported = <Profile>[...existingProfiles];
    int? selectedProfileId =
        existingProfiles.any((item) => item.id == config.currentProfileId)
        ? config.currentProfileId
        : null;
    final currentNativeId = selectedProfileId == null
        ? current?.toString()
        : null;
    var missingLocal = false;
    for (final item in nativeProfiles) {
      final id = item['id']?.toString() ?? '';
      if (!_fileName(id)) continue;
      final name = (item['name']?.toString() ?? '').trim();
      final kind = (item['kind']?.toString() ?? 'subscription').toLowerCase();
      final url = (item['url']?.toString() ?? '').trim();

      final match = imported
          .where(
            (profile) => url.isNotEmpty
                ? profile.url == url
                : profile.url.isEmpty &&
                      name.isNotEmpty &&
                      profile.label == name,
          )
          .firstOrNull;
      final isRemote =
          kind == 'subscription' &&
          (url.startsWith('http://') || url.startsWith('https://'));
      final file = item['file'] as String? ?? '$id.yaml';
      if (!_fileName(file)) continue;
      if (match == null) {
        while (await File(p.join(profilesDir.path, '$nextId.yaml')).exists() ||
            await File(
              p.join(profilesDir.path, 'po0-nodes-$nextId.links'),
            ).exists()) {
          nextId++;
        }
      }
      final assignedId = match?.id ?? nextId++;
      final destYaml = File(p.join(profilesDir.path, '$assignedId.yaml'));
      if (!await destYaml.exists()) {
        await _copyProfile(nativeProfilesDir, id, file, assignedId, destYaml);
      }
      final cached = await destYaml.exists();
      if (!cached && !isRemote) {
        missingLocal = true;
        continue;
      }
      if (id == currentNativeId) selectedProfileId = assignedId;
      if (match != null) continue;
      final hours = item['updateHours'];
      final selections = item['selections'];
      imported.add(
        Profile(
          id: assignedId,
          type: isRemote ? ProfileType.url : ProfileType.file,
          label: name.isEmpty ? 'Profile $assignedId' : name,
          url: isRemote ? url : '',
          lastUpdateDate: cached ? await destYaml.lastModified() : null,
          autoUpdate: isRemote && item['manualUpdate'] != true,
          autoUpdateDuration: hours is int && hours > 0
              ? Duration(hours: hours)
              : defaultUpdateDuration,
          selectedMap: selections is Map<String, dynamic>
              ? selections.cast<String, String>()
              : const {},
        ),
      );
    }

    if (imported.length != existingProfiles.length) {
      await database.profilesDao.putAll([
        for (var i = existingProfiles.length; i < imported.length; i++)
          imported[i].toCompanion(i),
      ]);
    }

    selectedProfileId ??= imported.firstOrNull?.id;
    if (selectedProfileId != config.currentProfileId) {
      final updated = config.copyWith(currentProfileId: selectedProfileId);
      if (!await preferences.saveConfig(updated)) {
        throw StateError('Profile selection was not saved');
      }
      config = updated;
    }
    return (config: config, complete: !missingLocal);
  }

  static bool _fileName(String value) =>
      value.isNotEmpty &&
      value != '.' &&
      value != '..' &&
      !p.isAbsolute(value) &&
      p.basename(value) == value;

  static Future<void> _copyProfile(
    Directory source,
    String id,
    String file,
    int assignedId,
    File target,
  ) async {
    final yaml = File(p.join(source.path, file));
    final manual = file == 'po0-nodes.yaml';
    if (!manual && await yaml.exists()) {
      await yaml.copy(target.path);
      return;
    }
    // Native subscriptions, file imports and manual nodes can all contain share links.
    for (final name
        in manual ? ['po0-nodes.links'] : ['$id.txt', '$id.links']) {
      final links = File(p.join(source.path, name));
      if (!await links.exists()) continue;
      final local = File(
        p.join(target.parent.path, 'po0-nodes-$assignedId.links'),
      );
      if (!await local.exists()) await links.copy(local.path);
      await target.writeAsString(
        _renderManualNodesYaml(p.basename(local.path)),
      );
      return;
    }
  }

  static Future<void> _migrateFlutterWhitelist(
    Map<String, Object?> storedConfigMap,
  ) async {
    final props = storedConfigMap['po0FirewallProps'];
    if (props is! Map) return;
    final enabled = props['enable'] == true || props['ggyEnable'] == true;
    final pollSeconds = (props['pollSeconds'] is int)
        ? props['pollSeconds'] as int
        : 5;
    final entries = <Map<String, dynamic>>[];
    void add(String text, String name, Po0WhitelistKind hint) {
      for (final parsed in Po0WhitelistService.parseManySecrets(
        text,
        hint: hint,
      )) {
        if (entries.any(
          (e) => e['kind'] == parsed.kind.name && e['value'] == parsed.value,
        )) {
          continue;
        }
        entries.add({
          'id': 'fl6_${entries.length}',
          'name': name,
          'value': parsed.value,
          'kind': parsed.kind.name,
          if (parsed.slot != null) 'slot': parsed.slot,
          if (parsed.base != null) 'base': parsed.base,
          'intervalSecs': pollSeconds,
        });
      }
    }

    for (final spec in [
      ('tokenEntries', Po0WhitelistKind.po0),
      ('ggyEntries', Po0WhitelistKind.ggy),
    ]) {
      final list = props[spec.$1];
      if (list is! List) continue;
      for (final item in list.whereType<Map>()) {
        add(
          item['token']?.toString() ?? '',
          item['name']?.toString().trim() ?? '',
          spec.$2,
        );
      }
    }
    add(props['tokens']?.toString() ?? '', '', Po0WhitelistKind.po0);
    if (entries.isEmpty && !enabled) return;
    final home = await appPath.homeDirPath;
    await _writeWhitelist(File(p.join(home, 'po0_whitelist.json')), {
      'enabled': enabled,
      'entries': entries,
    });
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
