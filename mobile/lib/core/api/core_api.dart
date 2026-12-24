import 'dart:async';

import 'package:collection/collection.dart';
import 'package:fl_clash/common/recipe.dart';
import 'package:fl_clash/enum/enum.dart';

import 'dto.dart';

sealed class ApplyProfile {
  const ApplyProfile();

  (String, JsonMap) get source;
}

/// The profile [recipe] makes; one that makes nothing loadable leaves the
/// built-in default, reported as rejected with why.
final class ComposeProfile extends ApplyProfile {
  final Recipe recipe;

  const ComposeProfile(this.recipe);

  @override
  (String, JsonMap) get source => ('compose', {'compose': recipe.toJson()});
}

/// The built-in default, for a profile the app could not build.
final class FallbackProfile extends ApplyProfile {
  final String reason;

  const FallbackProfile(this.reason);

  @override
  (String, JsonMap) get source => ('fallback', {'reason': reason});
}

/// The options `config.apply` and `config.patch` carry to the Core.
final class CoreOptionsArg {
  final String testUrl;
  final bool skipCertVerify;
  final int delayTestTimeout;
  final bool mitmCapture;

  const CoreOptionsArg({
    required this.testUrl,
    this.skipCertVerify = false,
    this.delayTestTimeout = 0,
    this.mitmCapture = false,
  });

  JsonMap toJson() => {
    'testUrl': testUrl,
    'skipCertVerify': skipCertVerify,
    'delayTestTimeout': delayTestTimeout,
    'mitmCapture': mitmCapture,
  };
}

final class TunPatchArg {
  final bool enable;
  final String? device;
  final bool? autoRoute;

  const TunPatchArg({required this.enable, this.device, this.autoRoute});

  JsonMap toJson() => {
    'enable': enable,
    'device': ?device,
    'autoRoute': ?autoRoute,
  };
}

final class ControllerCorsArg {
  final List<String> allowOrigins;
  final bool allowPrivateNetwork;

  const ControllerCorsArg({
    required this.allowOrigins,
    required this.allowPrivateNetwork,
  });

  JsonMap toJson() => {
    'allowOrigins': allowOrigins,
    'allowPrivateNetwork': allowPrivateNetwork,
  };
}

/// What a host-driven Core takes only from its host, never from a profile.
final class HostSettings {
  final String externalController;
  final String secret;
  final ControllerCorsArg externalControllerCors;
  final String hostCredential;

  const HostSettings({
    required this.externalController,
    required this.secret,
    required this.externalControllerCors,
    required this.hostCredential,
  });

  JsonMap toJson() => {
    'externalController': externalController,
    'secret': secret,
    'externalControllerCors': externalControllerCors.toJson(),
    'hostCredential': hostCredential,
  };
}

/// A field left null keeps the value in force.
final class ConfigPatch {
  final TunPatchArg? tun;
  final bool? allowLan;
  final int? mixedPort;
  final String? findProcessMode;
  final String? mode;
  final LogLevel? logLevel;
  final bool? ipv6;
  final bool? tcpConcurrent;
  final HostSettings? host;
  final bool? unifiedDelay;
  final List<String>? authentication;
  final bool? geoAutoUpdate;
  final int? geoUpdateInterval;
  final Map<String, String>? geoxUrl;
  final CoreOptionsArg? options;

  const ConfigPatch({
    this.tun,
    this.allowLan,
    this.mixedPort,
    this.findProcessMode,
    this.mode,
    this.logLevel,
    this.ipv6,
    this.tcpConcurrent,
    this.host,
    this.unifiedDelay,
    this.authentication,
    this.geoAutoUpdate,
    this.geoUpdateInterval,
    this.geoxUrl,
    this.options,
  });

  JsonMap toJson() => {
    'tun': ?tun?.toJson(),
    'allowLan': ?allowLan,
    'mixedPort': ?mixedPort,
    'findProcessMode': ?findProcessMode,
    'mode': ?mode,
    'logLevel': ?logLevel?.name,
    'ipv6': ?ipv6,
    'tcpConcurrent': ?tcpConcurrent,
    ...?host?.toJson(),
    'unifiedDelay': ?unifiedDelay,
    'authentication': ?authentication,
    'geoAutoUpdate': ?geoAutoUpdate,
    'geoUpdateInterval': ?geoUpdateInterval,
    if (geoxUrl != null && geoxUrl!.isNotEmpty) 'geoxUrl': geoxUrl,
    'options': ?options?.toJson(),
  };

  @override
  bool operator ==(Object other) =>
      other is ConfigPatch &&
      const DeepCollectionEquality().equals(toJson(), other.toJson());

  @override
  int get hashCode => const DeepCollectionEquality().hash(toJson());
}

sealed class ConnectionUpdate {
  const ConnectionUpdate();
}

/// The whole set, on subscribing and after a resync.
final class ConnectionsReset extends ConnectionUpdate {
  final ConnectionSnapshot snapshot;

  const ConnectionsReset(this.snapshot);
}

final class ConnectionsChanged extends ConnectionUpdate {
  final ConnectionDelta delta;

  const ConnectionsChanged(this.delta);
}

sealed class ProxyUpdate {
  const ProxyUpdate();
}

/// The whole listing, on subscribing and after a resync. One from the Core
/// decodes when [groups] is first read, which is left to the proxy worker.
abstract base class ProxiesReset extends ProxyUpdate {
  const ProxiesReset();

  ProxyGroupsDto get groups;
}

final class ProxiesChanged extends ProxyUpdate {
  final ProxyDelta delta;

  const ProxiesChanged(this.delta);
}

typedef SelectResult = ({bool changed, int seq});

/// The Core as the app sees it: typed methods and streams, no transport.
/// A method answers its result or throws a `CoreMethodException` for what the
/// Core reports or a Core out of reach, and a `TimeoutException` for no answer
/// (the call is cancelled in the Core first). A stream is subscribed when
/// listened to and unsubscribed when cancelled; pausing it withholds credit, so
/// the Core stops producing for it.
abstract interface class CoreApi {
  Future<void> init({required String home, int? sdkInt});

  Future<void> releaseMemory();

  Future<CoreStats> stats({StatsView? view});

  Future<CapabilitiesInfo> capabilities();

  Future<List<WarningInfo>> lastWarnings();

  Future<void> debugCrash();

  Future<EngineStatus> engineStatus();

  Stream<EngineStatus> watchEngineStatus();

  /// The tailnet as it stands, with traffic counters, which change without a
  /// [watchTailnet] event.
  Future<MeshStatus> tailnetStatus();

  Stream<MeshStatus> watchTailnet();

  Future<void> logoutTailnet();

  /// Asks for a new login link, which arrives through [watchTailnet].
  Future<void> loginTailnet();

  Future<MeshPingResult> pingPeer(String addr, {required Duration timeout});

  Future<void> startEngine();

  Future<void> stopEngine();

  /// With [generation], the apply is for that connection only.
  Future<ConfigApplyResult> applyConfig({
    required ApplyProfile profile,
    required Map<String, String> selection,
    required CoreOptionsArg options,
    required HostSettings host,
    required JsonMap tailscaleInbound,
    int? generation,
  });

  /// Answers the `seq` of the change it made, or of the last change when it
  /// made none. With [generation], the patch is for that connection only.
  Future<int> patchConfig(ConfigPatch patch, {int? generation});

  Future<GeneralStateDto> general();

  Future<TextOutput> decryptConfig(
    String profilePath,
    String key, {
    String? outputFile,
  });

  Future<ProfilePreview> previewProfile(Recipe recipe, {bool document = false});

  Future<void> clearEffect(int profileId);

  Stream<ProxyUpdate> watchProxies();

  Future<SelectResult> selectProxy(String group, String proxy);

  Future<JsonMap?> proxyDefinition(String name);

  Future<DelayResult> testDelay(
    String proxy, {
    String? url,
    int? timeout,
    Future<void>? abort,
  });

  Future<Map<int, String>> validateProxies(List<JsonMap> proxies);

  Future<Map<int, String>> validateFilters(List<String> filters);

  Future<List<JsonMap>> convertSubscription(String profilePath);

  Future<List<String>> encodeLinks(List<JsonMap> proxies);

  Future<List<List<JsonMap>>> decodeLinks(List<String> lines);

  Future<List<ProviderInfo>> providers();

  Future<ProviderInfo?> provider(String name);

  Future<void> updateProvider(String name);

  Future<void> sideLoadProvider(String name, String data);

  Future<TextOutput> dumpRuleSet(String profilePath, {String? outputFile});

  Future<Object?> ruleList();

  Future<RuleSetInfoDto> inspectRuleSet(String name, {String? url});

  Future<void> updateGeo(String kind);

  Stream<TrafficSample> watchTraffic({
    int? intervalMs,
    bool onlyProxy = false,
    bool changesOnly = false,
  });

  Future<void> resetTraffic();

  /// The traffic counted and not yet acked, the empty batch when there is none.
  /// A batch comes again until acked, and the first call starts the recording.
  /// It asks the session that is ready as it is called, and fails when there is
  /// none, rather than waiting for the next: what that session counts is for the
  /// settings of its time.
  Future<UsageBatch> takeUsage();

  /// The session [takeUsage] would ask, null while none is ready.
  int? get readySession;

  Future<void> ackUsage(int id);

  Future<void> stopUsage();

  Stream<ConnectionUpdate> watchConnections({
    int? maxBatchMs,
    bool counters = true,
  });

  Future<void> closeConnections({List<int>? ids});

  Future<void> resetNetwork();

  Future<void> updateNetwork({
    List<String>? dnsServers,
    bool interfaceChanged = false,
  });

  Future<void> clearDnsCache();

  Stream<List<LogEntry>> watchLogs({LogLevel level = LogLevel.debug});

  /// Each batch with how many queries the Core dropped before it, which a
  /// paused or slow reader loses past the Core's queue.
  Stream<({List<DnsEntry> entries, int dropped})> watchDns();

  Stream<RouteStampDto> watchRoute();

  Stream<List<CoreEventDto>> watchEvents({
    bool delays = false,
    bool state = false,
  });

  Future<OutboundIp> outboundIp(
    String proxy,
    List<String> urls, {
    String? reuse,
    required int timeout,
    Duration? guard,
  });

  Future<List<ServiceItem>> checkServices(
    String proxy,
    List<String> names, {
    required int timeout,
    Duration? guard,
  });

  Future<JsonMap?> mitmCertificate();

  Future<JsonMap> generateMitmCertificate();

  Future<JsonMap> validateMitm(JsonMap config);

  Future<String> issueMitmCertificate(String host);

  Future<Object?> runMitmScript(String name, {Duration? guard});

  Future<Object?> mitmExchanges(int connectionId);

  Future<MitmQueryAnswer> mitmQuery({
    MitmFilter filter = const MitmFilter(),
    int? before,
    int? limit,
    int? since,
    bool facets = false,
    int? rateFrom,
  });

  Future<Object?> mitmExchange(int id);

  Future<Object?> mitmBody(int id, {required bool response});

  /// [read] runs where the answer is decoded, which for a large module is
  /// another isolate, so it may only hold what an isolate can receive.
  Future<T> readMitmModule<T>(
    String text, {
    Map<String, String> arguments = const {},
    Map<String, String> attachments = const {},
    String language = '',
    required T Function(JsonMap answer) read,
  });

  Future<JsonMap> mitmModuleStatus();

  Future<void> fetchMitmModule({String? name});
}
