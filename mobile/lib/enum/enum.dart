// ignore_for_file: constant_identifier_names

import 'dart:io';

import 'package:fl_clash/common/context.dart';
import 'package:fl_clash/common/system.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:freezed_annotation/freezed_annotation.dart';
import 'package:prism_ui/prism_ui.dart';

enum SupportPlatform {
  Windows,
  MacOS,
  Linux,
  Android;

  static SupportPlatform get currentPlatform {
    if (system.isWindows) {
      return SupportPlatform.Windows;
    } else if (system.isMacOS) {
      return SupportPlatform.MacOS;
    } else if (Platform.isLinux) {
      return SupportPlatform.Linux;
    } else if (system.isAndroid) {
      return SupportPlatform.Android;
    }
    throw UnsupportedError('Unsupported platform: ${Platform.operatingSystem}');
  }
}

const desktopPlatforms = [
  SupportPlatform.Linux,
  SupportPlatform.MacOS,
  SupportPlatform.Windows,
];

enum GroupName { GLOBAL }

enum TrafficFeed { off, everySecond, changesOnly }

/// Why a dial failed, spelled as the Core sends it. `handshake`: the path to the
/// target opened but the exchange over it failed.
enum ConnectionFailureKind {
  timeout,
  refused,
  unreachable,
  dns,
  handshake,
  other,
}

enum GroupType {
  @JsonValue('select')
  Selector('select'),
  @JsonValue('url-test')
  URLTest('url-test'),
  @JsonValue('fallback')
  Fallback('fallback'),
  @JsonValue('load-balance')
  LoadBalance('load-balance'),
  @JsonValue('relay')
  Relay('relay'),
  @JsonValue('smart')
  Smart('smart');

  final String value;

  const GroupType(this.value);

  static GroupType parse(String type) {
    return switch (type.toLowerCase()) {
      'url-test' || 'urltest' => URLTest,
      'select' || 'selector' => Selector,
      'fallback' => Fallback,
      'load-balance' || 'loadbalance' => LoadBalance,
      'relay' => Relay,
      'smart' => Smart,
      String() => throw UnimplementedError(),
    };
  }

  /// The core refuses a relay group, so it stays parseable but unofferable.
  static List<GroupType> get selectableValues =>
      values.where((item) => item != Relay).toList();
}

enum LoadBalanceStrategy {
  @JsonValue('consistent-hashing')
  consistentHashing('consistent-hashing'),
  @JsonValue('round-robin')
  roundRobin('round-robin'),
  @JsonValue('sticky-sessions')
  stickySessions('sticky-sessions');

  final String value;

  const LoadBalanceStrategy(this.value);
}

enum IpVersion {
  dual('dual'),
  ipv4('ipv4'),
  ipv6('ipv6'),
  @JsonValue('ipv4-prefer')
  ipv4Prefer('ipv4-prefer'),
  @JsonValue('ipv6-prefer')
  ipv6Prefer('ipv6-prefer');

  final String value;

  const IpVersion(this.value);
}

extension GroupTypeExtension on GroupType {
  static List<String> get valueList =>
      GroupType.values.map((e) => e.toString().split('.').last).toList();

  bool get isComputedSelected {
    return [
      GroupType.URLTest,
      GroupType.Fallback,
      GroupType.Smart,
    ].contains(this);
  }

  static GroupType? getGroupType(String value) {
    final index = GroupTypeExtension.valueList.indexOf(value);
    if (index == -1) return null;
    return GroupType.values[index];
  }
}

enum DelayTestPhase { queued, running }

enum Mode { rule, global, direct }

enum ViewMode { mobile, laptop, desktop }

enum LogLevel { debug, info, warning, error, silent }

enum RecordTone { neutral, success, warning, error }

enum RecordFacetKind {
  network,
  rule,
  mitm,
  app,
  proxy,
  level,
  type,
  initiator,
  cache,
  rcode,
}

extension RecordToneExt on RecordTone {
  Color? accentColor(BuildContext context) {
    final colorScheme = Theme.of(context).colorScheme;
    return switch (this) {
      RecordTone.success => colorScheme.success,
      RecordTone.warning => colorScheme.warning,
      RecordTone.error => colorScheme.error,
      RecordTone.neutral => null,
    };
  }

  Color labelColor(BuildContext context) {
    final colorScheme = Theme.of(context).colorScheme;
    return switch (this) {
      RecordTone.neutral => colorScheme.onSurfaceVariant,
      RecordTone.success => colorScheme.onSuccessContainer,
      RecordTone.warning => colorScheme.onWarningContainer,
      RecordTone.error => colorScheme.onErrorContainer,
    };
  }

  Color labelContainerColor(BuildContext context) {
    final colorScheme = Theme.of(context).colorScheme;
    return switch (this) {
      RecordTone.neutral => context.raisedSurfaceLevel.colorOf(colorScheme),
      RecordTone.success => colorScheme.successContainer,
      RecordTone.warning => colorScheme.warningContainer,
      RecordTone.error => colorScheme.errorContainer,
    };
  }
}

enum TrafficUnit { B, KB, MB, GB, TB }

enum NavigationItemMode { mobile, desktop, more, moreFull }

enum ProxiesSortType { none, delay, name }

enum AccessControlMode { acceptSelected, rejectSelected }

enum AccessSortType { none, name, time }

enum ProfileType { file, url, custom }

enum ResultType {
  @JsonValue(0)
  success,
  @JsonValue(-1)
  error,
}

enum FindProcessMode { always, strict }

enum InterfaceNameMode { clear, follow, custom }

enum RestoreOption { all, onlyProfiles }

enum ProxiesType { tab, list }

enum ProxiesLayout { loose, standard, tight }

enum ProxyCardType { loose, standard, compact }

enum DnsMode {
  normal,
  @JsonValue('fake-ip')
  fakeIp,
  @JsonValue('redir-host')
  redirHost,
  hosts,
}

enum DnsCacheAlgorithm { lru, arc }

enum FakeIpFilterMode { blacklist, whitelist, rule }

mixin OverrideKey on Enum {
  String get path;

  String? get parent {
    final dot = path.indexOf('.');
    return dot < 0 ? null : path.substring(0, dot);
  }

  String get field => path.substring(path.indexOf('.') + 1);
}

@JsonEnum(valueField: 'path')
enum DnsOverrideKey with OverrideKey {
  enable('enable'),
  listen('listen'),
  listenRoutingMark('listen-routing-mark'),
  useHosts('use-hosts'),
  useSystemHosts('use-system-hosts'),
  ipv6('ipv6'),
  ipv6Timeout('ipv6-timeout'),
  respectRules('respect-rules'),
  preferH3('prefer-h3'),
  cacheAlgorithm('cache-algorithm'),
  cacheMaxSize('cache-max-size'),
  enhancedMode('enhanced-mode'),
  fakeIpRange('fake-ip-range'),
  fakeIpRange6('fake-ip-range6'),
  fakeIpFilter('fake-ip-filter'),
  fakeIpFilterMode('fake-ip-filter-mode'),
  fakeIpTtl('fake-ip-ttl'),
  defaultNameserver('default-nameserver'),
  nameserverPolicy('nameserver-policy'),
  nameserver('nameserver'),
  fallback('fallback'),
  fallbackLazyQuery('fallback-lazy-query'),
  proxyServerNameserver('proxy-server-nameserver'),
  proxyServerNameserverPolicy('proxy-server-nameserver-policy'),
  directNameserver('direct-nameserver'),
  directNameserverFollowPolicy('direct-nameserver-follow-policy'),
  fallbackFilterGeoip('fallback-filter.geoip'),
  fallbackFilterGeoipCode('fallback-filter.geoip-code'),
  fallbackFilterGeosite('fallback-filter.geosite'),
  fallbackFilterIpcidr('fallback-filter.ipcidr'),
  fallbackFilterDomain('fallback-filter.domain');

  const DnsOverrideKey(this.path);

  @override
  final String path;

  static const fallbackFilterSection = 'fallback-filter';

  /// What a subscription or file profile may override: nothing that names its
  /// groups or rule sets, which change with every update.
  static const normalProfileKeys = {
    listen,
    useHosts,
    useSystemHosts,
    ipv6,
    respectRules,
    preferH3,
    cacheAlgorithm,
    enhancedMode,
    fakeIpFilter,
    fakeIpFilterMode,
    defaultNameserver,
    nameserver,
    fallback,
    proxyServerNameserver,
    directNameserver,
  };
}

@JsonEnum(valueField: 'path')
enum NtpOverrideKey with OverrideKey {
  enable('enable'),
  server('server'),
  port('port'),
  interval('interval'),
  dialerProxy('dialer-proxy'),
  writeToSystem('write-to-system');

  const NtpOverrideKey(this.path);

  @override
  final String path;
}

@JsonEnum(valueField: 'path')
enum SnifferOverrideKey with OverrideKey {
  enable('enable'),
  overrideDest('override-destination'),
  forceDnsMapping('force-dns-mapping'),
  parsePureIp('parse-pure-ip'),
  forceDomain('force-domain'),
  skipDomain('skip-domain'),
  skipSrcAddress('skip-src-address'),
  skipDstAddress('skip-dst-address'),
  sniffHttp('sniff.HTTP'),
  sniffTls('sniff.TLS'),
  sniffQuic('sniff.QUIC');

  const SnifferOverrideKey(this.path);

  @override
  final String path;

  static const sniffSection = 'sniff';
}

/// Written over the profile's `tun` section, which Android's VPN never reads,
/// so these apply on desktop only, beside the keys of `Tun.coreJson`.
@JsonEnum(valueField: 'path')
enum TunOverrideKey with OverrideKey {
  mtu('mtu'),
  congestionController('congestion-controller'),
  strictRoute('strict-route'),
  routeAddress('route-address'),
  routeExcludeAddress('route-exclude-address'),
  dnsHijack('dns-hijack'),
  udpTimeout('udp-timeout'),
  disableIcmpForwarding('disable-icmp-forwarding'),
  includeInterface('include-interface'),
  excludeInterface('exclude-interface'),
  includeUid('include-uid'),
  excludeUid('exclude-uid'),
  excludeSrcPort('exclude-src-port'),
  excludeDstPort('exclude-dst-port');

  const TunOverrideKey(this.path);

  @override
  final String path;
}

/// Top-level profile keys, except `test-url`: the Core takes that one apart
/// as the URL of every group and provider that names none.
@JsonEnum(valueField: 'path')
enum GeneralOverrideKey with OverrideKey {
  testUrl('test-url'),
  unifiedDelay('unified-delay'),
  tcpConcurrent('tcp-concurrent'),
  ipv6('ipv6');

  const GeneralOverrideKey(this.path);

  @override
  final String path;
}

enum ExternalControllerStatus {
  @JsonValue('')
  close(''),
  @JsonValue('127.0.0.1:9090')
  open('127.0.0.1:9090');

  final String value;

  const ExternalControllerStatus(this.value);
}

enum KeyboardModifier {
  alt([PhysicalKeyboardKey.altLeft, PhysicalKeyboardKey.altRight]),
  capsLock([PhysicalKeyboardKey.capsLock]),
  control([PhysicalKeyboardKey.controlLeft, PhysicalKeyboardKey.controlRight]),
  fn([PhysicalKeyboardKey.fn]),
  meta([PhysicalKeyboardKey.metaLeft, PhysicalKeyboardKey.metaRight]),
  shift([PhysicalKeyboardKey.shiftLeft, PhysicalKeyboardKey.shiftRight]);

  final List<PhysicalKeyboardKey> physicalKeys;

  const KeyboardModifier(this.physicalKeys);
}

enum HotAction {
  start,
  view,
  mode,
  proxy,
  tun,
  ruleMode,
  globalMode,
  directMode,
  delayTest,
  updateProfiles,
  copyEnv,
  exit,
}

enum ProxiesIconStyle { filled, plain, hidden }

enum EditorFontSize {
  standard(16),
  large(18),
  extraLarge(20);

  final double value;

  const EditorFontSize(this.value);
}

enum AuthorizeCode { none, success, error, insecureInstallDir }

enum FunctionTag {
  scriptNotification,
  updateConfig,
  updateGroups,
  applyProfile,
  savePreferences,
  changeProxy,
  autoLaunch,
  logs,
  requests,
  dnsQueries,
  saveSharedFile,
  suspend,
  coreErrorNotifier,
  dialerLoopNotifier,
  reloadPackages,
  networkChange,
  configWarnings,
}

enum DashboardWidget {
  currentOutbound,
  networkSpeed,
  outboundMode,
  vpnButton(platforms: [SupportPlatform.Android]),
  networkTakeover(platforms: desktopPlatforms),
  serviceStatus,
  profiles,
  proxyGroups,
  connectionStats,
  intranetIp,
  memoryInfo,
  usageToday;

  final List<SupportPlatform> platforms;

  const DashboardWidget({this.platforms = SupportPlatform.values});
}

/// How [DashboardWidget.currentOutbound] looks: its backdrop and start button.
enum StatusCardStyle { classic, bloom }

enum UsagePeriod { day, week, month }

enum RequestsSegment { connections, http, dns }

/// A dashboard card's list, which the requests page can be opened on.
enum RequestsEntry { activeConnections, recentConnections, dns }

/// Each largest first: the newest, the most traffic, the fastest.
enum ConnectionOrder { time, total, speed }

enum DnsQueryInitiator { app, rule, direct, proxy, other }

enum ConnectionEndReason {
  local,
  remote,
  finished,
  timeout,
  reset,
  core,
  error,
  failed,
}

enum IpType { residential, mobile, business, hosting }

enum IpQualityLevel { good, normal, risky }

enum IpFlag { vpn, proxy, tor, abuser }

enum IpQualitySource {
  identMe('ident.me'),
  ipApiCom('ip-api.com'),
  ipQuery('ipquery.io'),
  ipLocate('iplocate.io'),
  proxyCheck('proxycheck.io'),
  ipApiIs('ipapi.is');

  const IpQualitySource(this.label);

  final String label;
}

enum IpQualitySourceStatus { noType, timeout, rateLimited, failed, ipMismatch }

enum GeoResource {
  @JsonValue('mmdb')
  MMDB,
  @JsonValue('asn')
  ASN,
  @JsonValue('geosite')
  GEOSITE;

  static GeoResource fromJson(String value) {
    return switch (value) {
      'mmdb' => GeoResource.MMDB,
      'asn' => GeoResource.ASN,
      'geo-site' || 'geosite' => GeoResource.GEOSITE,
      _ => throw ArgumentError.value(value, 'value', 'Invalid geo resource'),
    };
  }
}

extension GeoResourceExt on GeoResource {
  String get configKey {
    return switch (this) {
      GeoResource.MMDB => 'mmdb',
      GeoResource.ASN => 'asn',
      GeoResource.GEOSITE => 'geosite',
    };
  }

  String get updatingKey => 'geo_resource_$name';
}

enum PageLabel {
  dashboard,
  proxies,
  profiles,
  tools,
  logs,
  requests,
  resources,
  dns,
  usage,
  whitelist,
}

enum RuleAction {
  DOMAIN('DOMAIN'),
  DOMAIN_SUFFIX('DOMAIN-SUFFIX'),
  DOMAIN_KEYWORD('DOMAIN-KEYWORD'),
  DOMAIN_REGEX('DOMAIN-REGEX'),
  DOMAIN_WILDCARD('DOMAIN-WILDCARD'),
  GEOSITE('GEOSITE'),
  IP_CIDR('IP-CIDR'),
  IP_CIDR6('IP-CIDR6'),
  IP_SUFFIX('IP-SUFFIX'),
  IP_ASN('IP-ASN'),
  GEOIP('GEOIP'),
  SRC_GEOIP('SRC-GEOIP'),
  SRC_IP_ASN('SRC-IP-ASN'),
  SRC_IP_CIDR('SRC-IP-CIDR'),
  SRC_IP_SUFFIX('SRC-IP-SUFFIX'),
  DST_PORT('DST-PORT'),
  SRC_PORT('SRC-PORT'),
  IN_PORT('IN-PORT'),
  IN_TYPE('IN-TYPE'),
  IN_USER('IN-USER'),
  IN_NAME('IN-NAME'),
  REMATCH_NAME('REMATCH-NAME'),
  PROCESS_PATH('PROCESS-PATH'),
  PROCESS_PATH_REGEX('PROCESS-PATH-REGEX'),
  PROCESS_PATH_WILDCARD('PROCESS-PATH-WILDCARD'),
  PROCESS_NAME('PROCESS-NAME'),
  PROCESS_NAME_REGEX('PROCESS-NAME-REGEX'),
  PROCESS_NAME_WILDCARD('PROCESS-NAME-WILDCARD'),
  UID('UID'),
  NETWORK('NETWORK'),
  DSCP('DSCP'),
  RULE_SET('RULE-SET'),
  AND('AND'),
  OR('OR'),
  NOT('NOT'),
  SUB_RULE('SUB-RULE'),
  MATCH('MATCH');

  final String value;

  const RuleAction(this.value);

  static List<RuleAction> get addedRuleActions {
    return RuleAction.values
        .where(
          (item) => ![
            RuleAction.MATCH,
            RuleAction.RULE_SET,
            RuleAction.SUB_RULE,
          ].contains(item),
        )
        .toList();
  }
}

extension RuleActionExt on RuleAction {
  bool get hasParams => [
    RuleAction.GEOIP,
    RuleAction.IP_ASN,
    RuleAction.IP_CIDR,
    RuleAction.IP_CIDR6,
    RuleAction.IP_SUFFIX,
    RuleAction.RULE_SET,
  ].contains(this);

  bool get nestsRules => [
    RuleAction.AND,
    RuleAction.OR,
    RuleAction.NOT,
    RuleAction.SUB_RULE,
  ].contains(this);

  bool get hasCommaPayload => [
    RuleAction.AND,
    RuleAction.OR,
    RuleAction.NOT,
    RuleAction.SUB_RULE,
    RuleAction.DOMAIN_REGEX,
    RuleAction.PROCESS_NAME_REGEX,
    RuleAction.PROCESS_PATH_REGEX,
  ].contains(this);

  String getDesc(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    return switch (this) {
      RuleAction.DOMAIN => appLocalizations.ruleActionDomainDesc,
      RuleAction.DOMAIN_SUFFIX => appLocalizations.ruleActionDomainSuffixDesc,
      RuleAction.DOMAIN_KEYWORD => appLocalizations.ruleActionDomainKeywordDesc,
      RuleAction.DOMAIN_REGEX => appLocalizations.ruleActionDomainRegexDesc,
      RuleAction.DOMAIN_WILDCARD =>
        appLocalizations.ruleActionDomainWildcardDesc,
      RuleAction.GEOSITE => appLocalizations.ruleActionGeositeDesc,
      RuleAction.IP_CIDR => appLocalizations.ruleActionIpCidrDesc,
      RuleAction.IP_CIDR6 => appLocalizations.ruleActionIpCidr6Desc,
      RuleAction.IP_SUFFIX => appLocalizations.ruleActionIpSuffixDesc,
      RuleAction.IP_ASN => appLocalizations.ruleActionIpAsnDesc,
      RuleAction.GEOIP => appLocalizations.ruleActionGeoipDesc,
      RuleAction.SRC_GEOIP => appLocalizations.ruleActionSrcGeoipDesc,
      RuleAction.SRC_IP_ASN => appLocalizations.ruleActionSrcIpAsnDesc,
      RuleAction.SRC_IP_CIDR => appLocalizations.ruleActionSrcIpCidrDesc,
      RuleAction.SRC_IP_SUFFIX => appLocalizations.ruleActionSrcIpSuffixDesc,
      RuleAction.DST_PORT => appLocalizations.ruleActionDstPortDesc,
      RuleAction.SRC_PORT => appLocalizations.ruleActionSrcPortDesc,
      RuleAction.IN_PORT => appLocalizations.ruleActionInPortDesc,
      RuleAction.IN_TYPE => appLocalizations.ruleActionInTypeDesc,
      RuleAction.IN_USER => appLocalizations.ruleActionInUserDesc,
      RuleAction.IN_NAME => appLocalizations.ruleActionInNameDesc,
      RuleAction.REMATCH_NAME => appLocalizations.ruleActionRematchNameDesc,
      RuleAction.PROCESS_PATH => appLocalizations.ruleActionProcessPathDesc,
      RuleAction.PROCESS_PATH_REGEX =>
        appLocalizations.ruleActionProcessPathRegexDesc,
      RuleAction.PROCESS_PATH_WILDCARD =>
        appLocalizations.ruleActionProcessPathWildcardDesc,
      RuleAction.PROCESS_NAME => appLocalizations.ruleActionProcessNameDesc,
      RuleAction.PROCESS_NAME_REGEX =>
        appLocalizations.ruleActionProcessNameRegexDesc,
      RuleAction.PROCESS_NAME_WILDCARD =>
        appLocalizations.ruleActionProcessNameWildcardDesc,
      RuleAction.UID => appLocalizations.ruleActionUidDesc,
      RuleAction.NETWORK => appLocalizations.ruleActionNetworkDesc,
      RuleAction.DSCP => appLocalizations.ruleActionDscpDesc,
      RuleAction.RULE_SET => appLocalizations.ruleActionRuleSetDesc,
      RuleAction.AND => appLocalizations.ruleActionAndDesc,
      RuleAction.OR => appLocalizations.ruleActionOrDesc,
      RuleAction.NOT => appLocalizations.ruleActionNotDesc,
      RuleAction.SUB_RULE => appLocalizations.ruleActionSubRuleDesc,
      RuleAction.MATCH => appLocalizations.ruleActionMatchDesc,
    };
  }
}

enum ProxyFieldKind {
  text,
  secret,
  number,
  toggle,
  choice,
  list,
  map,
  certificate,
  privateKey,
}

/// A key of a proxy definition the form edits, at [path] since the core reads
/// transport, TLS and plugin settings from maps of their own.
enum ProxyField {
  username(['username']),
  password(['password'], ProxyFieldKind.secret),
  uuid(['uuid']),
  psk(['psk'], ProxyFieldKind.secret),
  key(['key'], ProxyFieldKind.secret),
  privateKey(['private-key'], ProxyFieldKind.secret),
  sshPrivateKey(['private-key'], ProxyFieldKind.privateKey),
  publicKey(['public-key']),
  ca(['ca'], ProxyFieldKind.certificate),
  openVpnCert.extra(['cert'], ProxyFieldKind.certificate),
  openVpnKey.extra(['key'], ProxyFieldKind.privateKey),
  tlsAuth.extra(['tls-auth'], ProxyFieldKind.privateKey),
  tlsCrypt.extra(['tls-crypt'], ProxyFieldKind.privateKey),
  tlsCryptV2.extra(['tls-crypt-v2'], ProxyFieldKind.privateKey),
  privateKeyPassphrase(['private-key-passphrase'], ProxyFieldKind.secret),
  preSharedKey(['pre-shared-key'], ProxyFieldKind.secret),
  authStr(['auth-str'], ProxyFieldKind.secret),
  token.extra(['token'], ProxyFieldKind.secret),
  hysteriaAuth.extra(['auth'], ProxyFieldKind.secret),
  userkey.extra(['userkey'], ProxyFieldKind.secret),
  cipher(['cipher'], ProxyFieldKind.choice),
  alterId(['alterId'], ProxyFieldKind.number),
  openVpnProto.extra(['proto'], ProxyFieldKind.choice),
  openVpnAuth.extra(['auth'], ProxyFieldKind.choice),
  protocol(['protocol'], ProxyFieldKind.choice),
  obfs(['obfs'], ProxyFieldKind.choice),
  transport(['transport'], ProxyFieldKind.choice),
  up(['up']),
  down(['down']),
  upSpeed.extra(['up-speed'], ProxyFieldKind.number),
  downSpeed.extra(['down-speed'], ProxyFieldKind.number),
  network(['network'], ProxyFieldKind.choice),
  flow(['flow'], ProxyFieldKind.choice),
  encryption.extra(['encryption']),
  packetEncoding.extra(['packet-encoding'], ProxyFieldKind.choice),
  xudp.extra(['xudp'], ProxyFieldKind.toggle),
  packetAddr.extra(['packet-addr'], ProxyFieldKind.toggle),
  globalPadding.extra(['global-padding'], ProxyFieldKind.toggle),
  authenticatedLength.extra(['authenticated-length'], ProxyFieldKind.toggle),
  wsPath(['ws-opts', 'path']),
  wsHost(['ws-opts', 'headers', 'Host']),
  wsHeaders(['ws-opts', 'headers'], ProxyFieldKind.map),
  wsMaxEarlyData(['ws-opts', 'max-early-data'], ProxyFieldKind.number),
  wsEarlyDataHeaderName(['ws-opts', 'early-data-header-name']),
  wsHttpUpgrade(['ws-opts', 'v2ray-http-upgrade'], ProxyFieldKind.toggle),
  wsHttpUpgradeFastOpen([
    'ws-opts',
    'v2ray-http-upgrade-fast-open',
  ], ProxyFieldKind.toggle),
  httpMethod(['http-opts', 'method']),
  httpPath(['http-opts', 'path'], ProxyFieldKind.list),
  httpHost(['http-opts', 'headers', 'Host'], ProxyFieldKind.list),
  httpHeaders(['http-opts', 'headers'], ProxyFieldKind.map),
  h2Host(['h2-opts', 'host'], ProxyFieldKind.list),
  h2Path(['h2-opts', 'path']),
  grpcServiceName(['grpc-opts', 'grpc-service-name']),
  grpcUserAgent.extra(['grpc-opts', 'grpc-user-agent']),
  grpcPingInterval.extra(['grpc-opts', 'ping-interval'], ProxyFieldKind.number),
  grpcMaxConnections.extra([
    'grpc-opts',
    'max-connections',
  ], ProxyFieldKind.number),
  grpcMinStreams.extra(['grpc-opts', 'min-streams'], ProxyFieldKind.number),
  grpcMaxStreams.extra(['grpc-opts', 'max-streams'], ProxyFieldKind.number),
  xhttpPath(['xhttp-opts', 'path']),
  xhttpHost(['xhttp-opts', 'host']),
  xhttpMode.extra(['xhttp-opts', 'mode'], ProxyFieldKind.choice),
  xhttpHeaders.extra(['xhttp-opts', 'headers'], ProxyFieldKind.map),
  xhttpNoGrpcHeader.extra([
    'xhttp-opts',
    'no-grpc-header',
  ], ProxyFieldKind.toggle),
  xhttpPaddingBytes.extra(['xhttp-opts', 'x-padding-bytes']),
  xhttpPaddingObfsMode.extra([
    'xhttp-opts',
    'x-padding-obfs-mode',
  ], ProxyFieldKind.toggle),
  xhttpPaddingKey.extra(['xhttp-opts', 'x-padding-key']),
  xhttpPaddingHeader.extra(['xhttp-opts', 'x-padding-header']),
  xhttpPaddingPlacement.extra(['xhttp-opts', 'x-padding-placement']),
  xhttpPaddingMethod.extra(['xhttp-opts', 'x-padding-method']),
  xhttpUplinkMethod.extra(['xhttp-opts', 'uplink-http-method']),
  xhttpSessionPlacement.extra(['xhttp-opts', 'session-placement']),
  xhttpSessionKey.extra(['xhttp-opts', 'session-key']),
  xhttpSessionTable.extra(['xhttp-opts', 'session-table']),
  xhttpSessionLength.extra(['xhttp-opts', 'session-length']),
  xhttpSeqPlacement.extra(['xhttp-opts', 'seq-placement']),
  xhttpSeqKey.extra(['xhttp-opts', 'seq-key']),
  xhttpUplinkDataPlacement.extra(['xhttp-opts', 'uplink-data-placement']),
  xhttpUplinkDataKey.extra(['xhttp-opts', 'uplink-data-key']),
  xhttpUplinkChunkSize.extra(['xhttp-opts', 'uplink-chunk-size']),
  xhttpMaxPostBytes.extra(['xhttp-opts', 'sc-max-each-post-bytes']),
  xhttpMinPostsInterval.extra(['xhttp-opts', 'sc-min-posts-interval-ms']),
  xhttpReuse.extra(['xhttp-opts', 'reuse-settings'], ProxyFieldKind.map),
  mkcpSeed(['mkcp-opts', 'seed'], ProxyFieldKind.secret),
  mkcpHeader(['mkcp-opts', 'header'], ProxyFieldKind.choice),
  mekyaUrl(['mekya-opts', 'url']),
  masqueNetwork.extra(['network'], ProxyFieldKind.choice),
  masqueUri.extra(['uri']),
  headers(['headers'], ProxyFieldKind.map),
  tls(['tls'], ProxyFieldKind.toggle),
  sni(['sni']),
  servername(['servername']),
  alpn(['alpn'], ProxyFieldKind.list),
  skipCertVerify(['skip-cert-verify'], ProxyFieldKind.toggle),
  disableSni.extra(['disable-sni'], ProxyFieldKind.toggle),
  fingerprint.extra(['fingerprint']),
  certificate.extra(['certificate'], ProxyFieldKind.certificate),
  clientPrivateKey.extra(['private-key'], ProxyFieldKind.privateKey),
  nameCertVerify.extra(['name-cert-verify']),
  clientFingerprint(['client-fingerprint'], ProxyFieldKind.choice),
  realityPublicKey(['reality-opts', 'public-key']),
  realityShortId(['reality-opts', 'short-id']),
  realityMlkem.extra([
    'reality-opts',
    'support-x25519mlkem768',
  ], ProxyFieldKind.toggle),
  ech.extra(['ech-opts', 'enable'], ProxyFieldKind.toggle),
  echConfig.extra(['ech-opts', 'config']),
  echQueryServerName.extra(['ech-opts', 'query-server-name']),
  shadowTlsPassword.extra([
    'shadow-tls-opts',
    'password',
  ], ProxyFieldKind.secret),
  shadowTlsVersion.extra(['shadow-tls-opts', 'version'], ProxyFieldKind.number),
  jlsUsername.extra(['jls-opts', 'username']),
  jlsPassword.extra(['jls-opts', 'password'], ProxyFieldKind.secret),
  plugin(['plugin'], ProxyFieldKind.choice),
  pluginMode(['plugin-opts', 'mode'], ProxyFieldKind.choice),
  pluginHost(['plugin-opts', 'host']),
  pluginPath(['plugin-opts', 'path']),
  pluginUsername(['plugin-opts', 'username']),
  pluginPassword(['plugin-opts', 'password'], ProxyFieldKind.secret),
  pluginVersion(['plugin-opts', 'version'], ProxyFieldKind.number),
  pluginVersionHint(['plugin-opts', 'version-hint'], ProxyFieldKind.choice),
  pluginRestlsScript(['plugin-opts', 'restls-script']),
  pluginKey(['plugin-opts', 'key'], ProxyFieldKind.secret),
  pluginCrypt(['plugin-opts', 'crypt'], ProxyFieldKind.choice),
  pluginTls(['plugin-opts', 'tls'], ProxyFieldKind.toggle),
  pluginMux(['plugin-opts', 'mux'], ProxyFieldKind.toggle),
  pluginSkipCertVerify([
    'plugin-opts',
    'skip-cert-verify',
  ], ProxyFieldKind.toggle),
  pluginFingerprint.extra(['plugin-opts', 'fingerprint']),
  pluginCertificate.extra([
    'plugin-opts',
    'certificate',
  ], ProxyFieldKind.certificate),
  pluginPrivateKey.extra([
    'plugin-opts',
    'private-key',
  ], ProxyFieldKind.privateKey),
  pluginNameCertVerify.extra(['plugin-opts', 'name-cert-verify']),
  pluginAlpn.extra(['plugin-opts', 'alpn'], ProxyFieldKind.list),
  pluginHeaders.extra(['plugin-opts', 'headers'], ProxyFieldKind.map),
  pluginHttpUpgrade.extra([
    'plugin-opts',
    'v2ray-http-upgrade',
  ], ProxyFieldKind.toggle),
  pluginHttpUpgradeFastOpen.extra([
    'plugin-opts',
    'v2ray-http-upgrade-fast-open',
  ], ProxyFieldKind.toggle),
  pluginEch.extra(['plugin-opts', 'ech-opts', 'enable'], ProxyFieldKind.toggle),
  pluginEchConfig.extra(['plugin-opts', 'ech-opts', 'config']),
  pluginEchQueryServerName.extra([
    'plugin-opts',
    'ech-opts',
    'query-server-name',
  ]),
  udpOverTcp(['udp-over-tcp'], ProxyFieldKind.toggle),
  udpOverTcpVersion.extra(['udp-over-tcp-version'], ProxyFieldKind.number),
  trojanSs.extra(['ss-opts', 'enabled'], ProxyFieldKind.toggle),
  trojanSsMethod(['ss-opts', 'method'], ProxyFieldKind.choice),
  trojanSsPassword(['ss-opts', 'password'], ProxyFieldKind.secret),
  protocolParam(['protocol-param']),
  obfsParam(['obfs-param']),
  obfsPassword(['obfs-password'], ProxyFieldKind.secret),
  obfsSecret(['obfs'], ProxyFieldKind.secret),
  obfsMode(['obfs-opts', 'mode'], ProxyFieldKind.choice),
  obfsHost(['obfs-opts', 'host']),
  obfsOptsUsername(['obfs-opts', 'username']),
  obfsOptsPassword(['obfs-opts', 'password'], ProxyFieldKind.secret),
  obfsOptsVersion(['obfs-opts', 'version'], ProxyFieldKind.number),
  obfsOptsAlpn.extra(['obfs-opts', 'alpn'], ProxyFieldKind.list),
  obfsOptsFingerprint.extra(['obfs-opts', 'fingerprint']),
  obfsOptsCertificate.extra([
    'obfs-opts',
    'certificate',
  ], ProxyFieldKind.certificate),
  obfsOptsPrivateKey.extra([
    'obfs-opts',
    'private-key',
  ], ProxyFieldKind.privateKey),
  obfsOptsNameCertVerify.extra(['obfs-opts', 'name-cert-verify']),
  obfsOptsSkipCertVerify.extra([
    'obfs-opts',
    'skip-cert-verify',
  ], ProxyFieldKind.toggle),
  version(['version'], ProxyFieldKind.number),
  reuse.extra(['reuse'], ProxyFieldKind.toggle),
  snellMode.extra(['mode'], ProxyFieldKind.choice),
  obfsMinPacketSize.extra(['obfs-min-packet-size'], ProxyFieldKind.number),
  obfsMaxPacketSize.extra(['obfs-max-packet-size'], ProxyFieldKind.number),
  ports(['ports']),
  hopInterval(['hop-interval']),
  obfsProtocol.extra(['obfs-protocol']),
  congestionController(['congestion-controller'], ProxyFieldKind.choice),
  udpRelayMode(['udp-relay-mode'], ProxyFieldKind.choice),
  cwnd.extra(['cwnd'], ProxyFieldKind.number),
  bbrProfile.extra(['bbr-profile'], ProxyFieldKind.choice),
  udpOverStream.extra(['udp-over-stream'], ProxyFieldKind.toggle),
  udpOverStreamVersion.extra([
    'udp-over-stream-version',
  ], ProxyFieldKind.number),
  fastOpen.extra(['fast-open'], ProxyFieldKind.toggle),
  serverIp.extra(['ip']),
  heartbeatInterval.extra(['heartbeat-interval'], ProxyFieldKind.number),
  requestTimeout.extra(['request-timeout'], ProxyFieldKind.number),
  handshakeTimeout.extra(['handshake-timeout'], ProxyFieldKind.number),
  keepAliveInterval.extra(['keep-alive-interval'], ProxyFieldKind.number),
  quicVersions.extra(['quic-versions'], ProxyFieldKind.list),
  maxUdpRelayPacketSize.extra([
    'max-udp-relay-packet-size',
  ], ProxyFieldKind.number),
  maxOpenStreams.extra(['max-open-streams'], ProxyFieldKind.number),
  maxDatagramFrameSize.extra([
    'max-datagram-frame-size',
  ], ProxyFieldKind.number),
  recvWindowConn.extra(['recv-window-conn'], ProxyFieldKind.number),
  recvWindow.extra(['recv-window'], ProxyFieldKind.number),
  initialStreamWindow.extra([
    'initial-stream-receive-window',
  ], ProxyFieldKind.number),
  maxStreamWindow.extra(['max-stream-receive-window'], ProxyFieldKind.number),
  quic(['quic'], ProxyFieldKind.toggle),
  quicCongestionControl(['quic-congestion-control'], ProxyFieldKind.choice),
  quicSessionReceiveWindow.extra([
    'quic-session-receive-window',
  ], ProxyFieldKind.number),
  streamReceiveWindow.extra(['stream-receive-window'], ProxyFieldKind.number),
  insecureConcurrency.extra(['insecure-concurrency'], ProxyFieldKind.number),
  initialConnectionWindow.extra([
    'initial-connection-receive-window',
  ], ProxyFieldKind.number),
  maxConnectionWindow.extra([
    'max-connection-receive-window',
  ], ProxyFieldKind.number),
  disableMtuDiscovery.extra(['disable-mtu-discovery'], ProxyFieldKind.toggle),
  udpMtu.extra(['udp-mtu'], ProxyFieldKind.number),
  realm.extra(['realm-opts', 'enable'], ProxyFieldKind.toggle),
  realmServerUrl(['realm-opts', 'server-url']),
  realmToken(['realm-opts', 'token'], ProxyFieldKind.secret),
  realmId(['realm-opts', 'realm-id']),
  realmStunServers.extra(['realm-opts', 'stun-servers'], ProxyFieldKind.list),
  realmSni.extra(['realm-opts', 'sni']),
  realmAlpn.extra(['realm-opts', 'alpn'], ProxyFieldKind.list),
  realmSkipCertVerify.extra([
    'realm-opts',
    'skip-cert-verify',
  ], ProxyFieldKind.toggle),
  realmFingerprint.extra(['realm-opts', 'fingerprint']),
  realmCertificate.extra([
    'realm-opts',
    'certificate',
  ], ProxyFieldKind.certificate),
  realmPrivateKey.extra([
    'realm-opts',
    'private-key',
  ], ProxyFieldKind.privateKey),
  realmNameCertVerify.extra(['realm-opts', 'name-cert-verify']),
  idleSessionCheckInterval.extra([
    'idle-session-check-interval',
  ], ProxyFieldKind.number),
  idleSessionTimeout.extra(['idle-session-timeout'], ProxyFieldKind.number),
  minIdleSession.extra(['min-idle-session'], ProxyFieldKind.number),
  clientMetadata.extra(['client-metadata']),
  disableReuse.extra(['disable-reuse'], ProxyFieldKind.toggle),
  portRange.extra(['port-range']),
  multiplexing.extra(['multiplexing'], ProxyFieldKind.choice),
  handshakeMode.extra(['handshake-mode'], ProxyFieldKind.choice),
  trafficPattern.extra(['traffic-pattern']),
  hostKey.extra(['host-key'], ProxyFieldKind.list),
  hostKeyAlgorithms.extra(['host-key-algorithms'], ProxyFieldKind.list),
  gostForward.extra(['forward'], ProxyFieldKind.toggle),
  gostMux.extra(['mux'], ProxyFieldKind.toggle),
  targetRematchName.extra(['target-rematch-name']),
  targetSubRule.extra(['target-sub-rule']),
  ip(['ip']),
  ipv6(['ipv6']),
  dns(['dns'], ProxyFieldKind.list),
  remoteDnsResolve(['remote-dns-resolve'], ProxyFieldKind.toggle),
  mtu(['mtu'], ProxyFieldKind.number),
  persistentKeepalive.extra(['persistent-keepalive'], ProxyFieldKind.number),
  refreshServerIpInterval.extra([
    'refresh-server-ip-interval',
  ], ProxyFieldKind.number),
  ipStackCongestion.extra([
    'ip-stack',
    'congestion-controller',
  ], ProxyFieldKind.choice),
  amneziaWg.extra(['amnezia-wg-option'], ProxyFieldKind.map),
  keyDirection.extra(['key-direction'], ProxyFieldKind.choice),
  compLzo.extra(['comp-lzo'], ProxyFieldKind.choice),
  dataCiphers.extra(['data-ciphers'], ProxyFieldKind.list),
  dataCiphersFallback.extra(['data-ciphers-fallback'], ProxyFieldKind.choice),
  ping.extra(['ping'], ProxyFieldKind.number),
  pingRestart.extra(['ping-restart'], ProxyFieldKind.number),
  tranWindow.extra(['tran-window'], ProxyFieldKind.number),
  peerInfo.extra(['peer-info'], ProxyFieldKind.map),
  tfo(['tfo'], ProxyFieldKind.toggle),
  mptcp(['mptcp'], ProxyFieldKind.toggle),
  interfaceName(['interface-name']),
  routingMark(['routing-mark'], ProxyFieldKind.number),
  ipVersion(['ip-version'], ProxyFieldKind.choice),
  smux.extra(['smux', 'enabled'], ProxyFieldKind.toggle),
  smuxProtocol.extra(['smux', 'protocol'], ProxyFieldKind.choice),
  smuxMaxConnections.extra(['smux', 'max-connections'], ProxyFieldKind.number),
  smuxMinStreams.extra(['smux', 'min-streams'], ProxyFieldKind.number),
  smuxMaxStreams.extra(['smux', 'max-streams'], ProxyFieldKind.number),
  smuxPadding.extra(['smux', 'padding'], ProxyFieldKind.toggle),
  smuxOnlyTcp.extra(['smux', 'only-tcp'], ProxyFieldKind.toggle),
  smuxStatistic.extra(['smux', 'statistic'], ProxyFieldKind.toggle),
  smuxBrutal.extra(['smux', 'brutal-opts', 'enabled'], ProxyFieldKind.toggle),
  smuxBrutalUp(['smux', 'brutal-opts', 'up']),
  smuxBrutalDown(['smux', 'brutal-opts', 'down']);

  final List<String> path;
  final ProxyFieldKind kind;

  /// Left for the user to add even when a choice makes it available.
  final bool onDemand;

  const ProxyField(this.path, [this.kind = ProxyFieldKind.text])
    : onDemand = false;

  const ProxyField.extra(this.path, [this.kind = ProxyFieldKind.text])
    : onDemand = true;
}

enum RulePayloadError { network, numberRange, dscpRange }

extension RulePayloadErrorExt on RulePayloadError {
  String getMessage(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    return switch (this) {
      RulePayloadError.network => appLocalizations.invalidNetworkContent,
      RulePayloadError.numberRange => appLocalizations.invalidRangeContent,
      RulePayloadError.dscpRange => appLocalizations.invalidDscpContent,
    };
  }
}

enum TailnetPhase {
  off,

  /// The network only runs while FlClash does.
  idle,
  connecting,
  suspended,
  needsLogin,
  needsApproval,
  connected,
  failed,
}

enum RuleTarget {
  DIRECT('DIRECT'),
  REJECT('REJECT'),
  REJECT_DROP('REJECT-DROP'),
  PASS('PASS'),
  PASS_RULE('PASS-RULE'),
  COMPATIBLE('COMPATIBLE');

  final String value;

  const RuleTarget(this.value);

  static final List<String> baseTargetNames = List.unmodifiable(
    RuleTarget.values.map((item) => item.value),
  );

  static final Set<String> baseTargets = Set.unmodifiable(baseTargetNames);

  /// The core adds GLOBAL only after it parses the groups, so a rule, a dialer
  /// or a DNS server may name it while a group may not.
  static final List<String> ruleTargetNames = List.unmodifiable([
    ...baseTargetNames,
    GroupName.GLOBAL.name,
  ]);

  static final Set<String> ruleTargets = Set.unmodifiable(ruleTargetNames);

  /// Surge's and Loon's REJECT variants, which the core takes as it takes
  /// REJECT though no picker offers them.
  static const rejectReplies = {
    'REJECT-NO-DROP',
    'REJECT-TINYGIF',
    'REJECT-IMG',
    'REJECT-DICT',
    'REJECT-ARRAY',
    'REJECT-200',
    'REJECT-VIDEO',
  };

  static final Set<String> builtinTargets = Set.unmodifiable({
    ...ruleTargetNames,
    ...rejectReplies,
  });
}

enum ProviderKind { proxy, rule }

enum RuleProviderBehavior { domain, ipcidr, classical }

enum RuleProviderFormat { yaml, text, mrs }

enum RestoreStrategy { compatible, override }

enum TabAnimation { slide, fade }

enum UpdateChannel { stable, pre }

enum LiquidGlassMode { none, standard, ultra }

enum Language { yaml, javaScript, json, ini, xml, text }

enum ScrollPositionCacheKey { proxiesTabList }

enum QueryTag { proxies, access }

enum LoadingTag {
  profiles,
  profilesRefresh,
  scripts,
  ruleProviders,
  iconSets,
  backup_restore,
  access,
  proxies,
  mitm,
}

/// The lists of `Mitm`, named by the Core's JSON keys.
enum MitmList {
  hostname('hostname'),
  urlRewrite('url-rewrite'),
  headerRewrite('header-rewrite'),
  bodyRewrite('body-rewrite'),
  mapLocal('map-local'),
  requestBodyMock('request-body-mock'),
  clientSourceAddress('client-source-address'),
  skipVerifyHostname('skip-server-cert-verify-hostname'),
  script('script');

  final String key;

  const MitmList(this.key);
}

enum MitmTrust { notGenerated, notInstalled, untrusted, ready }

enum MitmInstallOutcome { installed, untilReboot, prompted, saved }

/// [userStore]: only the user can take it out, in Android's settings.
/// [needsRoot]: Android's system store holds it and su was unavailable.
enum MitmRemoveOutcome { removed, userStore, needsRoot, failed }

enum CoreStatus { connecting, connected, disconnected }

enum UpdatingScope { core, local }

/// Why the Android service stopped, as reported by `ServiceStateMachine`.
enum ServiceFailure {
  vpnPermission('vpn_permission'),
  service('service'),
  tun('tun');

  final String code;

  const ServiceFailure(this.code);

  static ServiceFailure? fromCode(Object? code) =>
      values.where((it) => it.code == code).firstOrNull;
}
