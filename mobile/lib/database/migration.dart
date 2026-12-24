import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter/foundation.dart';
import 'package:path/path.dart';
import 'package:prism_ui/color.dart';

import 'backup.dart';
import 'database.dart';

part 'migration_legacy.dart';

typedef MigrationTransform =
    Future<MigrationData> Function(Map<String, Object?> configMap);

interface class MigrationStore {
  const MigrationStore();

  /// False when the backing store could not be opened at all, as opposed to a
  /// store that opened but holds nothing.
  Future<bool> get isAvailable => preferences.isInit;

  Future<Map<String, Object?>?> getConfigMap() => preferences.getConfigMap();

  Future<int> getVersion() => preferences.getVersion();

  Future<Map<String, Object?>?> getClashConfigMap() =>
      preferences.getClashConfigMap();

  Future<void> restore(MigrationData data) async {
    if (data.snapshot case final snapshot?) {
      await database.restore(snapshot);
    }
  }

  Future<bool> saveConfig(Config config) => preferences.saveConfig(config);

  Future<void> clearClashConfig() => preferences.clearClashConfig();

  Future<void> setVersion(int version) => preferences.setVersion(version);

  Future<int> getUpgradeVersion() => preferences.getUpgradeVersion();

  Future<void> setUpgradeVersion(int version) =>
      preferences.setUpgradeVersion(version);
}

class Migration {
  final MigrationStore _store;
  final MigrationTransform _migrateV0;

  Migration({required MigrationStore store, MigrationTransform? migrateV0})
    : _store = store,
      _migrateV0 = migrateV0 ?? oldToNowTask;

  static const currentVersion = 1;

  /// One-off setting changes for upgrades, apart from [currentVersion], which
  /// backups carry and an older app refuses when it is newer than its own.
  static const upgradeVersion = 9;

  static const Map<int, Config Function(Config config)> _upgrades = {
    1: _resetThemeColors,
    2: _keepGlassLook,
    3: _followSystemColors,
    4: _turnOffSidebarBlur,
    5: _fixFormerDefaultHosts,
    6: _followDefaultColor,
    7: _adoptBloomStatusCard,
    8: _followIconColor,
    9: _dropSystemRed,
  };

  Future<Config> run() async {
    final configMap = await _store.getConfigMap();
    final config = await _migrate(configMap);
    return _upgrade(config, installed: configMap != null);
  }

  Future<Config> _upgrade(Config config, {required bool installed}) async {
    final from = await _store.getUpgradeVersion();
    if (from >= upgradeVersion) {
      return config;
    }
    var upgraded = config;
    if (installed) {
      for (var version = from + 1; version <= upgradeVersion; version++) {
        upgraded = _upgrades[version]!(upgraded);
      }
    }
    if (upgraded != config && !await _store.saveConfig(upgraded)) {
      return config;
    }
    await _store.setUpgradeVersion(upgradeVersion);
    return upgraded;
  }

  Future<Config> _migrate(Map<String, Object?>? configMap) async {
    var oldVersion = await _store.getVersion();
    Config? config;
    if (oldVersion > currentVersion) {
      throw StateError(
        'Local data version $oldVersion is newer than $currentVersion.',
      );
    }
    if (oldVersion == currentVersion) {
      if (configMap != null && _isV0(configMap)) {
        try {
          config = Config.strictFromJson(configMap);
        } catch (_) {
          oldVersion = 0;
        }
      } else {
        config = Config.realFromJson(configMap);
      }
      if (config != null) {
        final storedDavPassword = _getStoredDavPassword(configMap);
        final hasPlainTextDavPassword =
            storedDavPassword != null &&
            storedDavPassword == config.davProps?.password;
        if (hasPlainTextDavPassword && !await _store.saveConfig(config)) {
          throw StateError('Failed to obfuscate the legacy WebDAV password');
        }
        return config;
      }
    }

    MigrationData data = MigrationData(configMap: configMap);
    var shouldClearClashConfig = false;
    if (oldVersion == 0) {
      final clashConfigMap = await _store.getClashConfigMap();
      if (_isV0(configMap) && configMap != null) {
        final legacyConfigMap = Map<String, Object?>.from(configMap);
        if (clashConfigMap != null) {
          legacyConfigMap['patchClashConfig'] = clashConfigMap;
          shouldClearClashConfig = true;
        }
        data = await _migrateV0(legacyConfigMap);
      } else if (clashConfigMap != null) {
        final currentConfigMap = Map<String, Object?>.from(
          configMap ?? const {},
        );
        currentConfigMap.putIfAbsent('patchClashConfig', () => clashConfigMap);
        data = MigrationData(configMap: currentConfigMap);
        shouldClearClashConfig = true;
      }
    }

    config = Config.realFromJson(data.configMap);
    await _store.restore(data);
    if (!await _store.saveConfig(config)) {
      // An unopenable store is reported later by the corrupt-cache dialog,
      // which offers a reset; failing here would hide that path.
      if (await _store.isAvailable) {
        throw StateError('Failed to save migrated preferences');
      }
      return config;
    }
    if (shouldClearClashConfig) {
      await _store.clearClashConfig();
    }
    await _store.setVersion(currentVersion);
    return config;
  }
}

Config _resetThemeColors(Config config) => config.copyWith(
  themeProps: config.themeProps.copyWith(
    primaryColor: defaultPrimaryColor,
    primaryColors: defaultPrimaryColors,
    colorStyle: ColorStyle.vivid,
  ),
);

// The standard glass became the ultra tier when a lighter standard joined it.
Config _keepGlassLook(Config config) =>
    config.themeProps.liquidGlass == LiquidGlassMode.standard
    ? config.copyWith(
        themeProps: config.themeProps.copyWith(
          liquidGlass: LiquidGlassMode.ultra,
        ),
      )
    : config;

const _formerSystemColors = {
  0xFFAF52DE: 0xFFCB30E0,
  0xFFFF3B30: 0xFFFF383C,
  0xFFFF9500: 0xFFFF8D28,
};

// Every preset but blue moved to iOS 27's system color; one picked before moves.
Config _followSystemColors(Config config) {
  final theme = config.themeProps;
  return config.copyWith(
    themeProps: theme.copyWith(
      primaryColor:
          _formerSystemColors[theme.primaryColor] ?? theme.primaryColor,
      primaryColors: [
        ...{
          for (final color in theme.primaryColors)
            _formerSystemColors[color] ?? color,
        },
      ],
    ),
  );
}

const _formerDefaultColor = 0xFF007AFF;
const _formerDefaultColors = [
  _formerDefaultColor,
  0xFFCB30E0,
  0xFFFF2D55,
  0xFFFF383C,
  0xFFFF8D28,
  0xFFFFCC00,
  0xFF34C759,
  0xFF8E8E93,
];

// Themes left at the former defaults follow; the others gain the preset.
Config _followDefaultColor(Config config) {
  final theme = config.themeProps;
  final colors = theme.primaryColors;
  final untouched =
      theme.primaryColor == _formerDefaultColor &&
      intListEquality.equals(colors, _formerDefaultColors);
  return config.copyWith(
    themeProps: theme.copyWith(
      primaryColor: untouched ? defaultPrimaryColor : theme.primaryColor,
      primaryColors: colors.contains(defaultPrimaryColor)
          ? colors
          : [defaultPrimaryColor, ...colors],
    ),
  );
}

const _formerIconColor = 0xFFF04D13;

Config _followIconColor(Config config) {
  final theme = config.themeProps;
  int follow(int color) =>
      color == _formerIconColor ? defaultPrimaryColor : color;
  return config.copyWith(
    themeProps: theme.copyWith(
      primaryColor: switch (theme.primaryColor) {
        final color? => follow(color),
        null => null,
      },
      primaryColors: [...theme.primaryColors.map(follow).toSet()],
    ),
  );
}

const _systemRed = 0xFFFF383C;

Config _dropSystemRed(Config config) {
  final theme = config.themeProps;
  final picked = theme.primaryColor == _systemRed;
  final colors = {...theme.primaryColors}..remove(_systemRed);
  return config.copyWith(
    themeProps: theme.copyWith(
      primaryColor: picked ? defaultPrimaryColor : theme.primaryColor,
      primaryColors: [
        if (picked && !colors.contains(defaultPrimaryColor))
          defaultPrimaryColor,
        ...colors,
      ],
    ),
  );
}

// The 0.9.6 pre-releases stored their default, classic, picked or not.
Config _adoptBloomStatusCard(Config config) =>
    config.copyWith.appSettingProps(statusCardStyle: StatusCardStyle.bloom);

// Releases stored sidebar blur on while its switch stayed hidden.
Config _turnOffSidebarBlur(Config config) =>
    config.copyWith(themeProps: config.themeProps.copyWith(sidebarBlur: false));

// Wrong former defaults, which stored lists keep as the user's own entries.
final _formerBypassDefaults = {
  '172.2*': [for (var i = 0; i < 10; i++) '172.2$i.*'],
};
const _formerFakeIpFilterDefaults = {
  'dns.msftnsci.com': ['dns.msftncsi.com'],
  'www.msftnsci.com': ['www.msftncsi.com'],
};

Config _fixFormerDefaultHosts(Config config) {
  final dns = config.patchClashConfig.dns;
  return config.copyWith(
    networkProps: config.networkProps.copyWith(
      bypassDomain: _replacing(
        config.networkProps.bypassDomain,
        _formerBypassDefaults,
      ),
    ),
    patchClashConfig: config.patchClashConfig.copyWith(
      dns: dns.copyWith(
        fakeIpFilter: _replacing(dns.fakeIpFilter, _formerFakeIpFilterDefaults),
      ),
    ),
  );
}

List<String> _replacing(List<String> hosts, Map<String, List<String>> former) {
  if (!hosts.any(former.containsKey)) {
    return hosts;
  }
  final added = <String>{};
  return [
    for (final host in hosts)
      ...switch (former[host]) {
        null => [host],
        final replacements => [
          for (final replacement in replacements)
            if (!hosts.contains(replacement) && added.add(replacement))
              replacement,
        ],
      },
  ];
}

bool _isV0(Map<String, Object?>? configMap) =>
    configMap?['proxiesStyle'] != null;

String? _getStoredDavPassword(Map<String, Object?>? configMap) {
  final dav = configMap?['davProps'] ?? configMap?['dav'];
  if (dav is! Map) {
    return null;
  }
  final password = dav['password'];
  return password is String && password.isNotEmpty ? password : null;
}

final migration = Migration(store: const MigrationStore());
