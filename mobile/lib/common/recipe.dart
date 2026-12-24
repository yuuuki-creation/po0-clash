import 'dart:io';

import 'package:collection/collection.dart';
import 'package:fl_clash/common/mitm_module_file.dart';
import 'package:fl_clash/common/mitm_network.dart';
import 'package:fl_clash/common/path.dart';
import 'package:fl_clash/common/string.dart';
import 'package:fl_clash/common/task.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter/foundation.dart';

enum PatchOp { replace, merge, delete, fill, prepend, append }

String pointerOf(List<String> segments) => segments
    .map((segment) => '/${segment.replaceAll('~', '~0').replaceAll('/', '~1')}')
    .join();

/// The Core reads a missing value as null.
@immutable
final class PatchCondition {
  const PatchCondition.equals(this.path, this.value) : equal = true;

  const PatchCondition.isNot(this.path, this.value) : equal = false;

  final List<String> path;
  final Object? value;
  final bool equal;

  Map<String, Object?> toJson() => {
    'path': pointerOf(path),
    equal ? 'is' : 'is-not': value,
  };
}

@immutable
final class PatchEntry {
  const PatchEntry.replace(this.path, this.value, {this.condition})
    : op = PatchOp.replace;

  const PatchEntry.merge(this.path, Map<String, Object?> this.value)
    : op = PatchOp.merge,
      condition = null;

  const PatchEntry.delete(this.path, {this.condition})
    : op = PatchOp.delete,
      value = null;

  const PatchEntry.fill(this.path, {this.condition})
    : op = PatchOp.fill,
      value = null;

  const PatchEntry.prepend(this.path, List<Object?> this.value)
    : op = PatchOp.prepend,
      condition = null;

  const PatchEntry.append(this.path, List<Object?> this.value, {this.condition})
    : op = PatchOp.append;

  final PatchOp op;
  final List<String> path;
  final Object? value;
  final PatchCondition? condition;

  Map<String, Object?> toJson() => {
    'op': op.name,
    'path': pointerOf(path),
    if (op != PatchOp.delete && op != PatchOp.fill) 'value': value,
    'if': ?condition?.toJson(),
  };
}

/// With no candidate defined and no [otherwise], the Core drops the rule or
/// key that holds it.
Map<String, Object?> outboundRef(
  List<String> candidates, {
  String? otherwise,
}) => {'outbound': candidates, 'otherwise': ?otherwise};

const matchOutbound = 'match';

@immutable
final class Recipe {
  const Recipe({
    required this.source,
    this.inbounds = true,
    this.system = true,
    this.script,
    this.providers,
    this.hostEffects = true,
    this.patch = const [],
  });

  final String source;
  final bool inbounds;
  final bool system;
  final String? script;
  final String? providers;
  final bool hostEffects;
  final List<PatchEntry> patch;

  Map<String, Object?> toJson() => {
    'source': {
      'path': source,
      if (!inbounds) 'inbounds': false,
      if (!system) 'system': false,
    },
    'script': ?script,
    'providers': ?providers,
    if (!hostEffects) 'host-effects': false,
    if (patch.isNotEmpty) 'patch': [for (final entry in patch) entry.toJson()],
  };

  Recipe withPatch(List<PatchEntry> patch, {required bool hostEffects}) =>
      Recipe(
        source: source,
        inbounds: inbounds,
        system: system,
        script: script,
        providers: providers,
        hostEffects: hostEffects,
        patch: patch,
      );

  @override
  bool operator ==(Object other) =>
      other is Recipe &&
      const DeepCollectionEquality().equals(toJson(), other.toJson());

  @override
  int get hashCode => const DeepCollectionEquality().hash(toJson());
}

/// A bound script whose file is gone still goes to the Core, which refuses it,
/// so the profile never runs as if it had none.
Future<Recipe> sourceRecipeOf({
  required int profileId,
  required ProfileType type,
  required bool trustInbounds,
  required int? scriptId,
}) async {
  final script = scriptId == null
      ? null
      : await appPath.getScriptPath('$scriptId');
  return Recipe(
    source: await appPath.getProfilePath('$profileId'),
    inbounds: type != ProfileType.url || trustInbounds,
    system: type != ProfileType.url,
    script: script == null || await readTextFileTask(script) == ''
        ? null
        : script,
    providers: await appPath.getProfileProvidersPath(profileId),
  );
}

typedef TransparentPorts = ({bool redir, bool tproxy});

/// redir needs the original-destination lookup, tproxy IP_TRANSPARENT.
TransparentPorts transparentPortsOf(String os) =>
    (redir: os != 'windows', tproxy: os == 'linux' || os == 'android');

final transparentPorts = transparentPortsOf(Platform.operatingSystem);

Map<String, Object?> inboundConfigOf(
  PatchClashConfig config, {
  required List<String> authentication,
  required TransparentPorts transparent,
}) => {
  'mixed-port': config.mixedPort,
  'port': config.port,
  'socks-port': config.socksPort,
  'redir-port': transparent.redir ? config.redirPort : 0,
  'tproxy-port': transparent.tproxy ? config.tproxyPort : 0,
  'allow-lan': config.allowLan,
  // A profile's skip-auth-prefixes could exempt loopback from authentication.
  'authentication': authentication,
  'skip-auth-prefixes': const <String>[],
};

/// What a profile whose own DNS is not on resolves with, as
/// ClashMetaForAndroid gives one (`patchDns` in its `process.go`).
const Map<String, Object?> defaultDnsSection = {
  'enable': true,
  'enhanced-mode': 'fake-ip',
  'fake-ip-range': '28.0.0.0/8',
  'fake-ip-filter': [
    '+.stun.*.*',
    '+.stun.*.*.*',
    '+.stun.*.*.*.*',
    '+.stun.*.*.*.*.*',
    'lens.l.google.com',
    '*.n.n.srv.nintendo.net',
    '+.stun.playstation.net',
    'xbox.*.*.microsoft.com',
    '*.*.xboxlive.com',
    '*.msftncsi.com',
    '*.msftconnecttest.com',
    '*.mcdn.bilivideo.cn',
    'WORKGROUP',
  ],
  'nameserver': [
    '223.5.5.5',
    '119.29.29.29',
    '8.8.4.4',
    '1.0.0.1',
    'system://',
  ],
};

@immutable
final class PatchInputs {
  const PatchInputs({
    required this.patchConfig,
    this.overrides = const ProfileOverrides(),
    this.bypassPrivateRoute = false,
    required this.appendSystemDns,
    this.os,
    this.addedRules = const [],
    required this.defaultUA,
    this.authentication = const [],
    this.exitTargets = const {},
    this.mitmModules = const [],
    this.tailscale = defaultTailscale,
  });

  final PatchClashConfig patchConfig;
  final ProfileOverrides overrides;
  final bool bypassPrivateRoute;
  final bool appendSystemDns;

  /// `Platform.operatingSystem` of the Core the config is for; null is this one.
  final String? os;
  final List<Rule> addedRules;
  final String defaultUA;
  final List<String> authentication;
  final Map<String, String> exitTargets;
  final List<MitmModuleSource> mitmModules;
  final Tailscale tailscale;
}

List<PatchEntry> recipePatchOf(PatchInputs data) {
  final os = data.os ?? Platform.operatingSystem;
  return [
    ..._generalEntries(data, os),
    ..._tunEntries(data),
    ..._snifferEntries(data.overrides),
    ..._mitmEntries(data),
    const PatchEntry.replace(['profile', 'store-selected'], false),
    PatchEntry.replace(['geox-url'], data.patchConfig.geoXUrl.raw),
    PatchEntry.replace([
      'global-ua',
    ], data.patchConfig.globalUa ?? data.defaultUA),
    if (data.patchConfig.hosts.isNotEmpty)
      PatchEntry.merge(
        ['hosts'],
        {
          for (final MapEntry(:key, :value) in data.patchConfig.hosts.entries)
            key: value.splitByMultipleSeparators,
        },
      ),
    ..._dnsAndNtpEntries(data),
    ..._ruleEntries(data),
    ..._meshEntries(data),
  ];
}

Iterable<PatchEntry> _replaceEach(
  List<String> parent,
  Map<String, Object?> values,
) => [
  for (final MapEntry(:key, :value) in values.entries)
    PatchEntry.replace([...parent, key], value),
];

/// Each picked key replaces its value whole, a policy map included, but the
/// fields of [nested] are picked one by one, so each replaces only its own.
Iterable<PatchEntry> _overrideEntries(
  String section,
  Map<String, Object?> override, {
  String? nested,
}) => [
  for (final MapEntry(:key, :value) in override.entries)
    if (key == nested && value is Map<String, Object?>)
      ..._replaceEach([section, key], value)
    else
      PatchEntry.replace([section, key], value),
];

Iterable<PatchEntry> _generalEntries(PatchInputs data, String os) {
  final config = data.patchConfig;
  // Android shows neither row, yet its Core binds and marks every dial with
  // them, so values restored from a desktop backup would fail each dial there.
  final outboundRows = os != 'android';
  return [
    ...switch (outboundRows
        ? config.interfaceNameMode
        : InterfaceNameMode.clear) {
      InterfaceNameMode.clear => [
        const PatchEntry.replace(['interface-name'], ''),
      ],
      InterfaceNameMode.follow => const <PatchEntry>[],
      InterfaceNameMode.custom => [
        PatchEntry.replace(['interface-name'], config.interfaceName),
      ],
    },
    ..._replaceEach(const [], config.generalOverrideJson),
    PatchEntry.replace(['log-level'], config.logLevel.name),
    PatchEntry.replace(['keep-alive-interval'], config.keepAliveInterval),
    PatchEntry.replace(['keep-alive-idle'], config.keepAliveIdle),
    PatchEntry.replace(['disable-keep-alive'], config.disableKeepAlive),
    PatchEntry.replace(['routing-mark'], outboundRows ? config.routingMark : 0),
    ..._replaceEach(
      const [],
      inboundConfigOf(
        config,
        authentication: data.authentication,
        transparent: transparentPortsOf(os),
      ),
    ),
    PatchEntry.replace(['find-process-mode'], config.findProcessMode.name),
    PatchEntry.replace(['mode'], config.mode.name),
    PatchEntry.replace(['geo-auto-update'], config.geoAutoUpdate),
    PatchEntry.replace(['geo-update-interval'], config.geoUpdateInterval),
  ];
}

Iterable<PatchEntry> _tunEntries(PatchInputs data) {
  final overrides = data.overrides;
  // With auto-route always on and no auto-detect-interface, only interface-name
  // keeps the core's own outbound out of the TUN. A profile's dns-hijack may
  // leave other resolvers unhijacked, so only a picked key replaces any:53.
  return [
    const PatchEntry.replace(['tun', 'dns-hijack'], defaultDnsHijack),
    ..._replaceEach([
      'tun',
    ], overrides.tun.overrideJson(overrides.tunOverrideKeys)),
    ..._replaceEach(['tun'], data.patchConfig.tun.coreJson),
    const PatchEntry.replace(['tun', 'auto-detect-interface'], true),
    if (data.bypassPrivateRoute)
      const PatchEntry.append([
        'tun',
        'route-exclude-address',
      ], privateRouteAddress),
  ];
}

Iterable<PatchEntry> _snifferEntries(ProfileOverrides overrides) =>
    _overrideEntries(
      'sniffer',
      overrides.sniffer.overrideJson(overrides.snifferOverrideKeys),
      nested: SnifferOverrideKey.sniffSection,
    );

Iterable<PatchEntry> _mitmEntries(PatchInputs data) {
  final mitm = data.patchConfig.mitm;
  final modules = data.mitmModules;
  final policies = <String>{for (final module in modules) ...module.policies};
  final network = MitmNetwork.merge(
    modules
        .where((module) => module.text != null)
        .map((module) => MitmNetwork.fromCoreJson(module.network)),
  );
  return [
    PatchEntry.replace(
      ['mitm'],
      {
        ...mitm.coreJson(MitmRules(hostname: mitm.hostname)),
        if (mitm.enable) ...{
          'modules': [
            for (final module in modules)
              {
                'name': module.name,
                if (module.text case final text?)
                  'text': text
                else ...{
                  'path': module.path,
                  'enabled': false,
                },
                if (module.arguments.isNotEmpty) 'arguments': module.arguments,
                if (module.attachments.isNotEmpty)
                  'attachments': module.attachments,
              },
          ],
          'module-language': mitmModuleLanguage,
        },
        if (policies.isNotEmpty)
          'module-policy': {
            for (final policy in policies)
              policy: data.exitTargets[policy] ?? _defaultExit(policy),
          },
      },
    ),
    ..._mitmTunEntries(network),
  ];
}

/// Added to an empty route list, a module's routes would route nothing else, so
/// they join only a list the TUN already routes.
Iterable<PatchEntry> _mitmTunEntries(MitmNetwork network) {
  const routes = ['tun', 'route-address'];
  const excluded = ['tun', 'route-exclude-address'];
  final edit = network.routeExcludeAddress;
  return [
    if (network.routeAddress.isNotEmpty) ...[
      const PatchEntry.delete(
        routes,
        condition: PatchCondition.equals(routes, <Object?>[]),
      ),
      PatchEntry.append(
        routes,
        network.routeAddress,
        condition: const PatchCondition.isNot(routes, null),
      ),
    ],
    if (edit?.replacement case final replacement?)
      PatchEntry.replace(excluded, replacement)
    else if (edit != null) ...[
      if (edit.before.isNotEmpty) PatchEntry.prepend(excluded, edit.before),
      if (edit.after.isNotEmpty) PatchEntry.append(excluded, edit.after),
    ],
  ];
}

/// The Core refuses DNS that is on with no nameserver, so an emptied list
/// counts as not picked.
Set<DnsOverrideKey> _sentDnsKeys(ProfileOverrides overrides) => {
  for (final key in overrides.dnsOverrideKeys)
    if (key != DnsOverrideKey.nameserver || overrides.dns.nameserver.isNotEmpty)
      key,
};

Iterable<PatchEntry> _dnsAndNtpEntries(PatchInputs data) {
  final overrides = data.overrides;
  final dnsKeys = _sentDnsKeys(overrides);
  final replacesServers = dnsKeys.contains(DnsOverrideKey.nameserver);
  const servers = ['dns', 'nameserver'];
  const enabled = PatchCondition.equals(['dns', 'enable'], true);
  const append = PatchEntry.append(servers, ['system://'], condition: enabled);
  return [
    if (data.appendSystemDns && !replacesServers) ...[
      const PatchEntry.fill(servers, condition: enabled),
      append,
    ],
    const PatchEntry.replace(
      ['dns'],
      defaultDnsSection,
      condition: PatchCondition.isNot(['dns', 'enable'], true),
    ),
    ..._overrideEntries(
      'dns',
      overrides.dns.overrideJson(dnsKeys),
      nested: DnsOverrideKey.fallbackFilterSection,
    ),
    if (data.appendSystemDns && replacesServers) append,
    ..._overrideEntries(
      'ntp',
      overrides.ntp.overrideJson(overrides.ntpOverrideKeys),
    ),
  ];
}

/// A mapped exit goes out as the bare name, which the Core's load refuses when
/// the profile lacks it. One left on default goes to a group of its name, else
/// to the source's last MATCH target; mihomo sends DIRECT what no rule matches.
Map<String, Object?> _defaultExit(String exit) =>
    outboundRef([exit], otherwise: matchOutbound);

Object _ruleItem(Rule rule, Map<String, String> targets) {
  final exit = rule.ruleTarget;
  if (!rule.customExit || exit == null) {
    return rule.rawValue;
  }
  if (targets[exit] case final target?) {
    return rule.copyWith(ruleTarget: target, customExit: false).rawValue;
  }
  return {
    'rule': [
      rule.ruleAction.value,
      if (rule.realContent case final content? when content.isNotEmpty) content,
    ].join(','),
    ..._defaultExit(exit),
    if (rule.ruleAction.hasParams && (rule.src || rule.noResolve))
      'params': [if (rule.src) 'src', if (rule.noResolve) 'no-resolve'],
  };
}

Iterable<PatchEntry> _ruleEntries(PatchInputs data) {
  final rules = [
    for (final rule in data.addedRules)
      if (data.tailscale.enable ||
          (rule.customExit
                  ? data.exitTargets[rule.ruleTarget]
                  : rule.ruleTarget) !=
              tailscaleOutbound)
        _ruleItem(rule, data.exitTargets),
  ];
  return [
    if (rules.isNotEmpty) PatchEntry.prepend(['rules'], rules),
  ];
}

Iterable<PatchEntry> _meshEntries(PatchInputs data) {
  final tailscale = data.tailscale;
  if (!tailscale.enable) {
    return const [
      PatchEntry.delete(['mesh']),
    ];
  }
  final dialer = data.overrides.tailscaleDialerProxy;
  return [
    PatchEntry.replace(
      ['mesh'],
      {
        'tailscale': {...tailscale.coreJson(), 'dialer-proxy': ?dialer},
      },
    ),
  ];
}
