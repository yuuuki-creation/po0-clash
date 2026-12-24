// ignore_for_file: constant_identifier_names

import 'dart:io';
import 'dart:math';

import 'package:collection/collection.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter/widgets.dart';

import 'layout.dart';
import 'system.dart';

/// Subscription servers match it in the User-Agent and the Helper accepts a
/// Core socket only under a directory of this name.
const appName = 'po0-clash';

/// The status card's glow while su is granted stays off until the card shows
/// something that needs root again.
const suAccessGlowShown = false;

const appHelperService = 'Po0ClashHelperService';
const coreManifestName = 'manifest.json';
const browserUa =
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36';
const packageName = 'com.follow.clash';
const po0AppId = 'io.github.yuuukicreation.po0clash';
final unixSocketPath = _privateSocketPath();
final windowsPipeName = '\\\\.\\pipe\\Po0ClashCore_${_randomId()}';
const helperPort = 47890;
const helperServiceKey =
    'SYSTEM\\CurrentControlSet\\Services\\$appHelperService';
const helperPortKey = '$helperServiceKey\\Runtime';
const helperPortValue = 'Port';
const helperSocketPath = '/run/flclash/helper.sock';
const helperUnitName = 'flclash-helper.service';
const helperUnitPath = '/etc/systemd/system/$helperUnitName';
const linuxUrlHandlerDesktopId = 'flclash-url-handler.desktop';
const helperProtocolVersionHeader = 'x-flclash-helper-protocol';
final helperProtocolVersion = Platform.isWindows ? '10' : '7';
const maxTextScale = 1.4;
const minTextScale = 0.8;

const developerBuild = bool.fromEnvironment('DEVELOPER');

const disclaimerVersion = 1;

String _privateSocketPath() {
  final runtime = Platform.environment['XDG_RUNTIME_DIR'];
  final String base;
  if (Platform.isLinux) {
    base = runtime != null && RegExp(r'^/run/user/\d{1,10}$').hasMatch(runtime)
        ? runtime
        : '/tmp';
  } else {
    base = runtime == null || runtime.isEmpty
        ? Directory.systemTemp.path
        : runtime;
  }
  return '$base/$appName/${_randomId()}.sock';
}

String _randomId() {
  final random = Random.secure();
  return List.generate(
    16,
    (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0'),
  ).join();
}

/// Depends on [context]'s text scaler, so the caller rebuilds when the system
/// font scale changes.
double systemTextScaleOf(BuildContext context) {
  MediaQuery.textScalerOf(context);
  return WidgetsBinding.instance.platformDispatcher.textScaleFactor;
}

/// Milliseconds one manual delay test may take. The Core uses the longest
/// health-check timeout the config declares for the address instead, so a probe
/// can outlast the guard below.
const delayTestTimeoutOptions = [500, 1000, 2000, 5000, 8000];

const defaultDelayTestTimeout = 8000;

const delayTestGuardDuration = Duration(seconds: 30);

const delayTimedOutValue = -1;

const probeTimeoutDuration = Duration(seconds: 10);

/// Spans a config load, whose providers, rule sets and url-test picks land
/// over a few seconds, so a route moving with each costs one probe more.
const probeThrottleDuration = Duration(seconds: 5);

/// Covers a burst of route changes: a network switch reports more than once,
/// a launch applies the config and starts the listeners back to back, and
/// groups re-pick one after another.
const probeMoveSettleDuration = Duration(milliseconds: 300);

/// How long after a failure that came back early a watched probe target is
/// asked the once more that confirms it.
const probeConfirmDelay = Duration(seconds: 1);

const downloadTimeoutDuration = Duration(seconds: 20);

/// A healthy source answers within a second; past this the outbound is down.
const outboundIpTimeoutDuration = Duration(seconds: 6);

/// Each test in flight holds one of the 200 requests the Core admits at once.
const maxConcurrentDelayTests = 32;
const maxConcurrentImports = 4;
const maxConcurrentIconLoads = 8;

/// The largest well an app's icon fills: a desktop detail header's.
const appIconExtent = 52.0;

const renderThrottleDuration = Duration(milliseconds: 300);
const defaultUpdateDuration = Duration(days: 1);
const MMDB = 'GEOIP.metadb';
const ASN = 'ASN.mmdb';
const GEOSITE = 'GEOSITE.dat';

final double kHeaderHeight = getWindowHeaderHeight(
  isDesktop: system.isDesktop,
  isMacOS: system.isMacOS,
);
const profilesDirectoryName = 'profiles';

/// Under [profilesDirectoryName]: the source FlClash writes for a profile that
/// has no file of its own, named by the profile's id or [emptySourceName].
const profileSourcesDirectoryName = 'sources';
const emptySourceName = 'empty';
const coreTempDirectoryName = 'temp';
const providersDirectoryName = 'providers';
const proxiesProviderDirectoryName = 'proxies';
const rulesProviderDirectoryName = 'rules';

/// The Core reads the CA here, and map-local files only from [mitmResourcesDirectoryName].
const mitmDirectoryName = 'mitm';
const mitmModulesDirectoryName = 'modules';
const mitmResourcesDirectoryName = 'resources';

const localhost = '127.0.0.1';
const clashConfigKey = 'clash_config';
const configKey = 'config';
const systemDnsRecordKey = 'system_dns_record';
const bootRecordKey = 'boot_record';
const sharedStateKey = 'sharedState';
const hostCredentialKey = 'host_credential';
const repository = 'yuuuki-creation/po0-clash';
const maxMobileWidth = 600;
const maxLaptopWidth = 840;
const defaultTestUrl = 'https://www.gstatic.com/generate_204';

const shareLinkSchemes = {
  'hysteria',
  'hysteria2',
  'hy2',
  'hysteria2+realm',
  'hy2+realm',
  'tuic',
  'trojan',
  'vless',
  'vmess',
  'ss',
  'ssr',
  'socks',
  'socks5',
  'socks5h',
  'anytls',
  'mierus',
};

const stringListEquality = ListEquality<String>();
const intListEquality = ListEquality<int>();
const ruleListEquality = ListEquality<Rule>();
const scriptListEquality = ListEquality<Script>();
const mitmModuleListEquality = ListEquality<MitmModule>();
const profileListEquality = ListEquality<Profile>();
const proxyGroupsEquality = ListEquality<ProxyGroup>();
const customProxiesEquality = ListEquality<CustomProxy>();
const clashProviderListEquality = ListEquality<ClashProvider>();
const iconSetListEquality = ListEquality<IconSet>();
const hotKeyActionListEquality = ListEquality<HotKeyAction>();
const stringAndStringMapEntryListEquality =
    ListEquality<MapEntry<String, String>>();
const keyboardModifierListEquality = SetEquality<KeyboardModifier>();

const proxiesListStoreKey = PageStorageKey<String>('proxies_list');
const toolsStoreKey = PageStorageKey<String>('tools');
const profilesStoreKey = PageStorageKey<String>('profiles');

const defaultPrimaryColor = 0xFFF44847;

const maxLogsLength = 1024;
const maxRequestsLength = 2000;
const maxDnsQueriesLength = 1024;
const pausedMaxLogsLength = maxLogsLength * 2;
const pausedMaxDnsQueriesLength = maxDnsQueriesLength * 2;

const trafficSampleLength = 30;

// The app's own red, then iOS 27's system colors but the deeper blue of
// earlier iOS, in the order of the macOS accent colors, without the system red
// that looks the same as the app's.
const defaultPrimaryColors = [
  defaultPrimaryColor,
  0xFF007AFF,
  0xFFCB30E0,
  0xFFFF2D55,
  0xFFFF8D28,
  0xFFFFCC00,
  0xFF34C759,
  0xFF8E8E93,
];

const scriptTemplate = '''
const main = (config) => {
  return config;
}''';

const backupDatabaseName = 'database.sqlite';
const configJsonName = 'config.json';
