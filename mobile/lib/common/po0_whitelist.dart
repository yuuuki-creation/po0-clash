import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:path/path.dart' as p;

const _directHttpChannel = MethodChannel('$po0AppId/direct_http');

const _po0Hosts = ['43.142.1.200', '124.221.69.228'];
const _po0Prefix = 'pgnfw_';
const _po0ApiPath = '/api/firewall/';
const _ggyEndpoint = 'https://www.guguyun.com/f/whitelist';
const _storeFileName = 'po0_whitelist.json';
const _ggyIntervalSecs = 11;
const _ggyTrafficIntervalSecs = 60;
const _ggyTimeout = Duration(seconds: 10);

enum Po0WhitelistKind { po0, ggy, ggyQuery, ggyTraffic }

typedef Po0ParsedSecret = ({
  Po0WhitelistKind kind,
  String value,
  int? slot,
  String? base,
});

class Po0TrafficUsage {
  final bool unlimited;
  final double? usedGb;
  final double? totalGb;
  final double? remainingGb;

  double? get left {
    if (unlimited) return null;
    final total = totalGb;
    final used = usedGb;
    return remainingGb ?? (total != null && used != null ? total - used : null);
  }

  double? get fraction {
    final total = totalGb;
    final remaining = left;
    if (total == null || total <= 0 || remaining == null) return null;
    return (remaining / total).clamp(0.0, 1.0);
  }

  const Po0TrafficUsage({
    required this.unlimited,
    this.usedGb,
    this.totalGb,
    this.remainingGb,
  });
}

class Po0GgyListed {
  final String cidr;
  final int? slot;

  const Po0GgyListed({required this.cidr, this.slot});
}

class Po0GgyQuerySnapshot {
  final int count;
  final int limit;
  final List<Po0GgyListed> listed;

  const Po0GgyQuerySnapshot({
    required this.count,
    required this.limit,
    required this.listed,
  });

  String summary() {
    final items = listed
        .map(
          (item) => item.slot == null
              ? item.cidr
              : '${item.cidr} (slot ${item.slot})',
        )
        .join(', ');
    final usage = limit > 0 ? '$count/$limit: ' : '';
    return '$usage$items';
  }
}

class Po0GgyWrite {
  final String? cidr;
  final String message;

  const Po0GgyWrite({required this.cidr, required this.message});
}

class Po0WhitelistEntry {
  final String id;
  String? parentId;

  String get input => kind == Po0WhitelistKind.po0
      ? value
      : Po0WhitelistService.ggyUrl(
          Po0WhitelistService.entryBase(this),
          value,
          null,
        );
  final String name;
  final String value;
  final Po0WhitelistKind kind;
  final int? slot;
  final int intervalSecs;
  final String? base;

  bool? ok;
  String? ip;
  String? message;
  DateTime? updatedAt;
  DateTime? lastPolled;
  Po0TrafficUsage? traffic;

  Po0WhitelistEntry({
    required this.id,
    this.parentId,
    required this.name,
    required this.value,
    required this.kind,
    this.slot,
    this.intervalSecs = 5,
    this.base,
  });

  String get label {
    final head = value.length <= 12 ? '••••' : value.substring(0, 12);
    return '$head…';
  }

  int get effectiveIntervalSecs => switch (kind) {
    Po0WhitelistKind.po0 => intervalSecs.clamp(5, 3600),
    Po0WhitelistKind.ggy || Po0WhitelistKind.ggyQuery => _ggyIntervalSecs,
    Po0WhitelistKind.ggyTraffic => _ggyTrafficIntervalSecs,
  };

  Map<String, dynamic> toJson() => {
    'id': id,
    if (parentId != null) 'parentId': parentId,
    'name': name,
    'value': value,
    'kind': kind.name,
    if (slot != null) 'slot': slot,
    'intervalSecs': effectiveIntervalSecs,
    if (base != null) 'base': base,
  };

  static Po0WhitelistEntry? fromJson(Map<String, dynamic> json) {
    final rawValue = (json['value'] as String? ?? '').trim();
    if (rawValue.isEmpty) return null;
    final kindStr = (json['kind'] as String? ?? '').trim();
    final hint = Po0WhitelistKind.values.firstWhere(
      (kind) => kind.name == kindStr,
      orElse: () => Po0WhitelistKind.po0,
    );
    final parsed = Po0WhitelistService.parseSecret(rawValue, hint: hint);
    if (parsed == null) return null;
    final kind = Po0WhitelistService._isBareKey(rawValue) ? hint : parsed.kind;
    final rawSlot = json['slot'];
    final storedSlot = rawSlot is int && rawSlot >= 0 && rawSlot <= 255
        ? rawSlot
        : null;
    final rawInterval = json['intervalSecs'];
    final rawBase = (json['base'] as String?)?.trim();
    return Po0WhitelistEntry(
      id: (json['id'] as String? ?? '').isEmpty
          ? DateTime.now().microsecondsSinceEpoch.toString()
          : json['id'] as String,
      parentId: json['parentId'] as String?,
      name: (json['name'] as String? ?? '').trim(),
      value: parsed.value,
      kind: kind,
      slot: switch (kind) {
        Po0WhitelistKind.po0 ||
        Po0WhitelistKind.ggy => storedSlot ?? parsed.slot,
        Po0WhitelistKind.ggyQuery || Po0WhitelistKind.ggyTraffic => null,
      },
      intervalSecs: rawInterval is int ? rawInterval : 5,
      base: rawBase == null || rawBase.isEmpty ? parsed.base : rawBase,
    );
  }
}

class Po0WhitelistService extends ChangeNotifier {
  Po0WhitelistService._();

  static final Po0WhitelistService instance = Po0WhitelistService._();

  bool _enabled = false;
  final List<Po0WhitelistEntry> _entries = [];
  final Map<String, String> _lastCidr = {};
  Timer? _timer;
  bool _polling = false;
  int _po0HostIndex = 0;

  bool get enabled => _enabled;
  List<Po0WhitelistEntry> get entries => List.unmodifiable(_entries);

  static bool _isPo0Token(String value) =>
      value.length > _po0Prefix.length &&
      value.startsWith(_po0Prefix) &&
      !RegExp(r'[\s,|;、@]').hasMatch(value);

  static bool _isBareKey(String value) =>
      value.isNotEmpty &&
      !RegExp(r'\s').hasMatch(value) &&
      !value.contains('://') &&
      !value.contains(RegExp(r'[?#/\\]'));

  static Po0ParsedSecret? _parsePo0Url(String text) {
    final po0Idx = text.indexOf(_po0ApiPath);
    if (po0Idx < 0) return null;
    final rest = text.substring(po0Idx + _po0ApiPath.length);
    final qIdx = rest.indexOf('?');
    final pathPart = qIdx >= 0 ? rest.substring(0, qIdx) : rest;
    final keySegment = pathPart.split('/').first;
    final key = Uri.decodeComponent(keySegment);
    if (!_isPo0Token(key)) return null;
    int? slot;
    if (qIdx >= 0) {
      final params = Uri.splitQueryString(rest.substring(qIdx + 1));
      final parsed = int.tryParse(params['slot'] ?? '');
      if (parsed != null && parsed >= 0 && parsed <= 4) {
        slot = parsed;
      }
    }
    return (kind: Po0WhitelistKind.po0, value: key, slot: slot, base: null);
  }

  static Po0ParsedSecret? _parseGgyUrl(String text) {
    final uri = Uri.tryParse(text);
    if (uri == null || uri.scheme != 'https' || uri.host.isEmpty) return null;
    final segments = uri.pathSegments.where((s) => s.isNotEmpty).toList();
    final kind = switch (segments) {
      [_, 'firewall', 'whitelist'] => Po0WhitelistKind.ggy,
      [_, 'firewall', 'whitelist', 'query'] => Po0WhitelistKind.ggyQuery,
      [_, 'traffic', 'query'] => Po0WhitelistKind.ggyTraffic,
      ['f', 'whitelist'] => Po0WhitelistKind.ggy,
      _ => null,
    };
    if (kind == null) return null;
    final token = uri.queryParameters['token'] ?? '';
    final at = token.lastIndexOf('@');
    final key = at >= 0 ? token.substring(0, at) : token;
    if (key.isEmpty || RegExp(r'\s').hasMatch(key)) return null;
    final tokenSlot = at >= 0 ? int.tryParse(token.substring(at + 1)) : null;
    final paramSlot = int.tryParse(uri.queryParameters['slot'] ?? '');
    final slot = paramSlot ?? tokenSlot;
    final path = uri.path.replaceFirst(RegExp(r'/+$'), '');
    return (
      kind: kind,
      value: key,
      slot: slot != null && slot >= 0 && slot <= 255 ? slot : null,
      base: '${uri.scheme}://${uri.authority}$path',
    );
  }

  static Po0ParsedSecret? _parseLegacyGgyUrl(String text) {
    if (!text.contains('guguyun.com')) return null;
    final idx = text.indexOf('?');
    if (idx < 0) return null;
    for (final pair in text.substring(idx + 1).split('&')) {
      if (!pair.startsWith('token=')) continue;
      final token = pair.substring('token='.length);
      if (token.isEmpty) return null;
      try {
        return (
          kind: Po0WhitelistKind.ggy,
          value: Uri.decodeComponent(token),
          slot: null,
          base: null,
        );
      } on FormatException {
        return null;
      }
    }
    return null;
  }

  static Po0ParsedSecret? parseSecret(String raw, {Po0WhitelistKind? hint}) {
    final text = raw.trim();
    if (text.isEmpty) return null;
    if (_isPo0Token(text)) {
      return (kind: Po0WhitelistKind.po0, value: text, slot: null, base: null);
    }
    final po0 = _parsePo0Url(text);
    if (po0 != null) return po0;
    final ggy = _parseGgyUrl(text);
    if (ggy != null) return ggy;
    final legacy = _parseLegacyGgyUrl(text);
    if (legacy != null) return legacy;
    if (hint != null && hint != Po0WhitelistKind.po0 && _isBareKey(text)) {
      return (kind: Po0WhitelistKind.ggy, value: text, slot: null, base: null);
    }
    return null;
  }

  static List<Po0ParsedSecret> parseManySecrets(
    String raw, {
    Po0WhitelistKind? hint,
  }) {
    final single = parseSecret(raw, hint: hint);
    if (single != null) return [single];
    return raw
        .split(RegExp(r'[\s,|;、]+'))
        .map((part) => parseSecret(part, hint: hint))
        .whereType<Po0ParsedSecret>()
        .toList();
  }

  static String entryBase(Po0WhitelistEntry entry) =>
      entry.base ?? _ggyEndpoint;

  static String linkScope(String base) {
    final uri = Uri.tryParse(base);
    if (uri == null || uri.host.isEmpty) return base;
    final segments = uri.pathSegments.where((s) => s.isNotEmpty);
    final first = segments.isEmpty ? '' : segments.first;
    return '${uri.scheme}://${uri.authority}/$first';
  }

  static String ggyUrl(String base, String key, int? slot) {
    final token = Uri.encodeComponent(key);
    return slot == null
        ? '$base?token=$token'
        : '$base?token=$token&slot=$slot';
  }

  static (int, int)? _parseCidr(String text) {
    final parts = text.split('/');
    if (parts.length != 2) return null;
    final prefix = int.tryParse(parts[1]);
    if (prefix == null || prefix < 0 || prefix > 32) return null;
    final octets = parts[0].split('.');
    if (octets.length != 4) return null;
    var addr = 0;
    for (final part in octets) {
      final value = int.tryParse(part);
      if (value == null || value < 0 || value > 255) return null;
      addr = (addr << 8) | value;
    }
    return (addr, prefix);
  }

  static bool cidrCovers(String outer, String inner) {
    final parsedOuter = _parseCidr(outer);
    final parsedInner = _parseCidr(inner);
    if (parsedOuter == null || parsedInner == null) return outer == inner;
    if (parsedOuter.$2 > parsedInner.$2) return false;
    final mask = parsedOuter.$2 == 0
        ? 0
        : (0xFFFFFFFF << (32 - parsedOuter.$2)) & 0xFFFFFFFF;
    return (parsedOuter.$1 & mask) == (parsedInner.$1 & mask);
  }

  /// A rotating entry only writes when its exit left the list; a slot entry also writes while
  /// the exit sits in the rotating pool, and leaves it alone once it is pinned to any slot.
  static bool needsWrite(
    int? slot,
    String? remembered,
    List<Po0GgyListed> listed,
  ) {
    if (remembered == null) return true;
    final covering = listed
        .where((item) => cidrCovers(item.cidr, remembered))
        .toList();
    if (covering.isEmpty) return true;
    if (slot == null) return false;
    final inOwnSlot = covering.any((item) => item.slot == slot);
    final pinned = covering.any((item) => item.slot != null);
    return !(inOwnSlot || pinned);
  }

  static Map<String, dynamic> _parseGgyRoot(int status, String body) {
    final root = _tryJsonMap(body);
    if (root == null) {
      throw HttpException(
        'HTTP $status: ${body.substring(0, body.length > 120 ? 120 : body.length)}',
      );
    }
    final apiStatus = (root['status'] ?? '200').toString();
    if (status < 200 || status >= 300 || apiStatus != '200') {
      throw HttpException(
        (root['msg'] ?? root['message'] ?? 'HTTP $status').toString(),
      );
    }
    return root;
  }

  static Po0GgyQuerySnapshot parseGgyQuery(int status, String body) {
    final root = _parseGgyRoot(status, body);
    final data = root['data'];
    if (data is! Map) {
      throw const FormatException('Unexpected ggy query response');
    }
    final listed = <Po0GgyListed>[];
    final entries = data['entries'];
    final ips = data['ips'];
    if (entries is List) {
      for (final item in entries) {
        if (item is! Map) continue;
        final cidr = item['cidr'];
        if (cidr is String && cidr.isNotEmpty) {
          final slot = item['slot'];
          listed.add(Po0GgyListed(cidr: cidr, slot: slot is int ? slot : null));
        }
      }
    } else if (ips is List) {
      for (final ip in ips) {
        if (ip is String && ip.isNotEmpty) {
          listed.add(Po0GgyListed(cidr: ip));
        }
      }
    }
    final count = data['count'];
    final limit = data['limit'];
    return Po0GgyQuerySnapshot(
      count: count is int ? count : listed.length,
      limit: limit is int ? limit : 0,
      listed: listed,
    );
  }

  static Po0GgyWrite parseGgyWrite(int status, String body) {
    final root = _parseGgyRoot(status, body);
    final data = root['data'];
    String? text(String name) {
      final value = data is Map ? data[name] : null;
      if (value == null) return null;
      final text = value.toString();
      return text.isEmpty ? null : text;
    }

    final action = text('action');
    final settled = action == 'exists' || action == 'covered';
    final cidr = text('cidr') ?? text('matched_cidr');
    if (cidr == null && !settled) {
      throw const FormatException('Unexpected ggy response');
    }
    final removed = text('removed_cidr');
    final message = settled ? 'Already whitelisted' : 'Whitelisted';
    return Po0GgyWrite(
      cidr: cidr,
      message: removed == null ? message : '$message (evicted $removed)',
    );
  }

  static Po0TrafficUsage parseGgyTraffic(int status, String body) {
    final root = _parseGgyRoot(status, body);
    final data = root['data'];
    if (data is! Map) {
      throw const FormatException('Unexpected ggy traffic response');
    }
    double? gb(String name, String kb) {
      final value = data[name];
      if (value is num) return value.toDouble();
      final transfer = data[kb];
      return transfer is num ? transfer / 1048576 : null;
    }

    final unlimited = data['unlimited'];
    return Po0TrafficUsage(
      unlimited: unlimited == true || unlimited == 1,
      usedGb: gb('used_gb', 'used_transfer'),
      totalGb: gb('total_gb', 'total_transfer'),
      remainingGb: gb('remaining_gb', 'remaining_transfer'),
    );
  }

  Future<File> _storeFile() async {
    final home = await appPath.homeDirPath;
    return File(p.join(home, _storeFileName));
  }

  bool Function()? _running;
  String? _proxy;
  List<PatchEntry> desktopPatch = const [];

  Future<void> init({required bool Function() running}) async {
    _running = running;
    if (Platform.isWindows || Platform.isMacOS) {
      final socket = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
      final port = socket.port;
      await socket.close();
      final user = generateRandomSecret(12);
      final password = generateRandomSecret(24);
      _proxy = 'PROXY $user:$password@127.0.0.1:$port';
      desktopPatch = [
        PatchEntry.append(
          ['listeners'],
          [
            {
              'name': 'po0-direct',
              'type': 'http',
              'listen': '127.0.0.1',
              'port': port,
              'proxy': 'DIRECT',
              'users': [
                {'username': user, 'password': password},
              ],
            },
          ],
        ),
        PatchEntry.append(
          ['tun', 'route-exclude-address'],
          [for (final host in _po0Hosts) '$host/32'],
        ),
        PatchEntry.prepend(
          ['rules'],
          [for (final host in _po0Hosts) 'IP-CIDR,$host/32,DIRECT,no-resolve'],
        ),
      ];
    }
    await reloadFromDisk();
    _restartTimer();
  }

  Future<void> reloadFromDisk() async {
    final file = await _storeFile();
    if (!await file.exists()) {
      notifyListeners();
      return;
    }
    try {
      final raw = json.decode(await file.readAsString());
      if (raw is Map<String, dynamic>) {
        _enabled = raw['enabled'] == true;
        _lastCidr.clear();
        _entries.clear();
        final list = raw['entries'];
        if (list is List) {
          for (final item in list) {
            if (item is Map<String, dynamic>) {
              final entry = Po0WhitelistEntry.fromJson(item);
              if (entry != null) _entries.add(entry);
            }
          }
          groupLegacy(_entries);
        }
      }
    } catch (e) {
      commonPrint.log(
        'po0 whitelist load failed: ${e.runtimeType}',
        logLevel: LogLevel.warning,
      );
    }
    notifyListeners();
  }

  Future<void> saveToDisk([
    List<Po0WhitelistEntry>? next,
    bool? enabled,
  ]) async {
    final file = await _storeFile();
    await file.parent.create(recursive: true);
    final payload = json.encode({
      'enabled': enabled ?? _enabled,
      'entries': (next ?? _entries).map((e) => e.toJson()).toList(),
    });
    final tmp = File('${file.path}.tmp');
    await tmp.writeAsString(payload);
    await tmp.rename(file.path);
  }

  Future<void> setEnabled(bool value) async {
    await saveToDisk(null, value);
    _enabled = value;
    _restartTimer();
    notifyListeners();
    if (value) {
      unawaited(pollNow());
    }
  }

  static void groupLegacy(List<Po0WhitelistEntry> entries) {
    for (final child in entries) {
      if (child.kind != Po0WhitelistKind.ggyQuery &&
          child.kind != Po0WhitelistKind.ggyTraffic) {
        continue;
      }
      final scope = linkScope(entryBase(child));
      final parents = entries.where(
        (e) =>
            e.kind == Po0WhitelistKind.ggy && linkScope(entryBase(e)) == scope,
      );
      if (child.parentId != null) {
        if (!parents.any((e) => e.id == child.parentId)) child.parentId = null;
        continue;
      }
      if (parents.length == 1 &&
          entries
                  .where(
                    (e) =>
                        e.kind == child.kind &&
                        linkScope(entryBase(e)) == scope,
                  )
                  .length ==
              1) {
        child.parentId = parents.single.id;
      }
    }
  }

  Po0WhitelistEntry? childOf(String id, Po0WhitelistKind kind) =>
      _entries.where((e) => e.parentId == id && e.kind == kind).firstOrNull;

  static List<Po0WhitelistEntry> editedEntries(
    List<Po0WhitelistEntry> entries, {
    required String id,
    required Po0WhitelistKind kind,
    required String name,
    required String rawValue,
    String query = '',
    String traffic = '',
    int? slot,
    int intervalSecs = 5,
  }) {
    final next = entries.where((e) => e.id != id && e.parentId != id).toList();
    final index = entries.indexWhere((e) => e.id == id);
    final group = <Po0WhitelistEntry>[];
    void append(String raw, Po0WhitelistKind expected) {
      final parsed = parseSecret(raw);
      if (parsed == null ||
          parsed.kind != expected ||
          (group.isNotEmpty &&
              linkScope(parsed.base!) != linkScope(entryBase(group.first)))) {
        throw const FormatException();
      }
      final chosen = group.isEmpty ? slot ?? parsed.slot : null;
      if (chosen != null &&
              (chosen < 0 ||
                  chosen > (expected == Po0WhitelistKind.po0 ? 4 : 255)) ||
          expected == Po0WhitelistKind.po0 &&
              (intervalSecs < 5 || intervalSecs > 3600)) {
        throw const FormatException();
      }
      final duplicates = next
          .where(
            (e) =>
                e.kind == expected &&
                e.value == parsed.value &&
                e.base == parsed.base,
          )
          .toList();
      if (duplicates.isNotEmpty) {
        if (group.isEmpty || duplicates.any((e) => e.parentId != null)) {
          throw StateError('duplicate');
        }
        next.removeWhere(duplicates.contains);
      }
      group.add(
        Po0WhitelistEntry(
          id: group.isEmpty ? id : '$id-${expected.name}',
          parentId: group.isEmpty ? null : id,
          name: name.trim(),
          value: parsed.value,
          kind: expected,
          slot: chosen,
          intervalSecs: intervalSecs,
          base: parsed.base,
        ),
      );
    }

    append(rawValue, kind);
    if (kind == Po0WhitelistKind.ggy) {
      if (query.trim().isNotEmpty) append(query, Po0WhitelistKind.ggyQuery);
      if (traffic.trim().isNotEmpty) {
        append(traffic, Po0WhitelistKind.ggyTraffic);
      }
    }
    next.insertAll(
      index < 0 ? next.length : index.clamp(0, next.length),
      group,
    );
    return next;
  }

  Future<void> replaceEntries(List<Po0WhitelistEntry> next) async {
    await saveToDisk(next);
    for (final entry in _entries) {
      if (!next.contains(entry)) _lastCidr.remove(entry.id);
    }
    _entries
      ..clear()
      ..addAll(next);
    _restartTimer();
    notifyListeners();
    unawaited(_pollDue(trafficOnly: !_enabled));
  }

  Future<void> removeEntry(String id) => replaceEntries(
    _entries.where((e) => e.id != id && e.parentId != id).toList(),
  );

  void _restartTimer() {
    _timer?.cancel();
    _timer = null;
    if (!_enabled || _entries.isEmpty) return;
    _timer = Timer.periodic(const Duration(seconds: 2), (_) {
      unawaited(_pollDue());
    });
  }

  Future<void> _pollDue({bool trafficOnly = false}) async {
    if (_polling || (!_enabled && !trafficOnly)) return;
    final now = DateTime.now();
    final due = _entries.where((e) {
      if (trafficOnly &&
          (e.kind != Po0WhitelistKind.ggyTraffic || e.lastPolled != null)) {
        return false;
      }
      if (e.kind == Po0WhitelistKind.ggyQuery && e.parentId != null) {
        return false;
      }
      final last = e.lastPolled;
      if (last == null) return true;
      return now.difference(last).inSeconds >= e.effectiveIntervalSecs;
    }).toList();
    if (due.isEmpty) return;
    _polling = true;
    try {
      for (final entry in due) {
        if (!_enabled && !trafficOnly) break;
        await _pollOne(entry);
      }
    } finally {
      _polling = false;
      notifyListeners();
    }
  }

  Future<void> pollNow() async {
    if (_polling) return;
    _polling = true;
    try {
      for (final entry in List<Po0WhitelistEntry>.from(_entries)) {
        await _pollOne(entry);
      }
    } finally {
      _polling = false;
      notifyListeners();
    }
  }

  Future<({int status, String body})> _directRequest(
    String method,
    Uri uri,
    Duration timeout,
  ) async {
    if (Platform.isAndroid) {
      final raw = await _directHttpChannel
          .invokeMapMethod<String, dynamic>('request', {
            'method': method,
            'url': uri.toString(),
            'timeoutMs': timeout.inMilliseconds,
          });
      if (raw == null) {
        throw const HttpException('Empty response from Android direct HTTP');
      }
      return (
        status: (raw['status'] as num).toInt(),
        body: (raw['body'] as String?) ?? '',
      );
    }
    final client =
        HttpOverrides.runWithHttpOverrides(
            () => HttpClient(),
            _DirectOverrides(),
          )
          ..connectionTimeout = timeout
          ..findProxy = (uri) {
            final proxy = _proxy;
            if (proxy == null || _running?.call() != true) return 'DIRECT';
            return _po0Hosts.contains(uri.host) ? '$proxy; DIRECT' : proxy;
          };
    try {
      final req = await client.openUrl(method, uri).timeout(timeout);
      req.followRedirects = false;
      final resp = await req.close().timeout(timeout);
      final body = await resp.transform(utf8.decoder).join().timeout(timeout);
      return (status: resp.statusCode, body: body);
    } finally {
      client.close(force: true);
    }
  }

  static bool _sameC24(String? a, String? b) {
    if (a == null || b == null || a.isEmpty || b.isEmpty) return false;
    if (a == b) return true;
    if (!a.endsWith('/24') && !b.endsWith('/24')) return false;
    final pa = a.replaceFirst('/24', '').split('.');
    final pb = b.replaceFirst('/24', '').split('.');
    return pa.length == 4 &&
        pb.length == 4 &&
        pa[0] == pb[0] &&
        pa[1] == pb[1] &&
        pa[2] == pb[2];
  }

  Future<({int status, String body})> _callPo0(
    Po0WhitelistEntry entry, {
    required bool add,
  }) async {
    final encoded = Uri.encodeComponent(entry.value);
    final start = _po0HostIndex % _po0Hosts.length;
    final timeout = Duration(seconds: add ? 20 : 5);
    final method = add ? 'POST' : 'GET';
    Object? lastErr;
    for (var attempt = 0; attempt < _po0Hosts.length; attempt++) {
      final idx = (start + attempt) % _po0Hosts.length;
      final host = _po0Hosts[idx];
      final base = 'https://$host$_po0ApiPath$encoded';
      final url = add
          ? (entry.slot != null ? '$base/add?slot=${entry.slot}' : '$base/add')
          : base;
      try {
        final resp = await _directRequest(method, Uri.parse(url), timeout);
        if (resp.status >= 500 || resp.status == 429) {
          lastErr = HttpException('HTTP ${resp.status}');
          continue;
        }
        _po0HostIndex = idx;
        return resp;
      } catch (e) {
        lastErr = e;
      }
    }
    if (lastErr is Exception) throw lastErr;
    if (lastErr is Error) throw lastErr;
    throw HttpException(lastErr?.toString() ?? 'po0 API unreachable');
  }

  ({bool applied, bool disabled, String? ip, String? message}) _parsePo0(
    int status,
    String body,
  ) {
    if (status == 403 &&
        body.toLowerCase().contains('pinned to another slot')) {
      final data = _tryJsonMap(body);
      final ip = data?['currentIp']?.toString();
      final msg =
          (data?['message'] ??
                  data?['msg'] ??
                  data?['error'] ??
                  'Pinned to another slot')
              .toString();
      return (applied: true, disabled: false, ip: ip, message: msg);
    }
    final data = _tryJsonMap(body);
    if (data == null) {
      throw HttpException(
        'HTTP $status: ${body.substring(0, body.length > 120 ? 120 : body.length)}',
      );
    }
    final currentIp = data['currentIp']?.toString();
    if (status < 200 || status >= 300) {
      final msg =
          (data['message'] ?? data['msg'] ?? data['error'] ?? 'HTTP $status')
              .toString();
      throw HttpException(msg);
    }
    final list = data['whitelist'];
    if (list is! List) {
      throw const FormatException('Unexpected po0 response');
    }
    if (data['enabled'] == false) {
      return (
        applied: false,
        disabled: true,
        ip: currentIp,
        message: 'Disabled on server',
      );
    }
    final listed = list.any((item) {
      final ip = item is Map ? item['ip']?.toString() : item?.toString();
      return _sameC24(ip, currentIp);
    });
    return (
      applied: listed,
      disabled: false,
      ip: currentIp,
      message: listed ? 'Whitelisted' : null,
    );
  }

  Future<void> _pollPo0(Po0WhitelistEntry entry) async {
    final queryResp = await _callPo0(entry, add: false);
    final parsed = _parsePo0(queryResp.status, queryResp.body);
    if (parsed.applied || parsed.disabled) {
      entry.ip = parsed.ip;
      entry.message = parsed.message;
      return;
    }
    if (!_entries.contains(entry)) return;
    final addResp = await _callPo0(entry, add: true);
    final added = _parsePo0(addResp.status, addResp.body);
    if (!added.applied && !added.disabled) {
      throw const HttpException('po0 add succeeded but IP not in whitelist');
    }
    entry.ip = added.ip;
    entry.message = added.message ?? 'Added';
  }

  Future<Po0GgyQuerySnapshot> _fetchGgyQuery(Po0WhitelistEntry query) async {
    final resp = await _directRequest(
      'GET',
      Uri.parse(ggyUrl(entryBase(query), query.value, null)),
      _ggyTimeout,
    );
    return parseGgyQuery(resp.status, resp.body);
  }

  Future<void> _pollGgy(Po0WhitelistEntry entry) async {
    final query = childOf(entry.id, Po0WhitelistKind.ggyQuery);
    final remembered = _lastCidr[entry.id];
    if (query != null) {
      try {
        final snapshot = await _fetchGgyQuery(query);
        query.ok = true;
        query.message = snapshot.summary();
        query.updatedAt = DateTime.now();
        if (!needsWrite(entry.slot, remembered, snapshot.listed)) {
          entry.ip = remembered;
          entry.message = 'Whitelisted';
          return;
        }
      } catch (e) {
        query.ok = false;
        query.message = e.toString().replaceAll(query.value, query.label);
        query.updatedAt = DateTime.now();
      }
    }
    if (!_entries.contains(entry)) return;
    final resp = await _directRequest(
      'GET',
      Uri.parse(ggyUrl(entryBase(entry), entry.value, entry.slot)),
      _ggyTimeout,
    );
    final written = parseGgyWrite(resp.status, resp.body);
    if (written.message.contains('(evicted ')) {
      commonPrint.log(
        'GGY ${entry.label}: ${written.message}',
        logLevel: LogLevel.warning,
      );
    }
    entry.ip = written.cidr;
    entry.message = written.message;
    if (_entries.contains(entry) && written.cidr != null) {
      _lastCidr[entry.id] = written.cidr!;
    }
  }

  Future<void> _pollGgyQuery(Po0WhitelistEntry entry) async {
    final snapshot = await _fetchGgyQuery(entry);
    entry.message = snapshot.summary();
  }

  Future<void> _pollGgyTraffic(Po0WhitelistEntry entry) async {
    final resp = await _directRequest(
      'GET',
      Uri.parse(ggyUrl(entryBase(entry), entry.value, null)),
      _ggyTimeout,
    );
    entry.traffic = parseGgyTraffic(resp.status, resp.body);
  }

  Future<void> _pollOne(Po0WhitelistEntry entry) async {
    if (!_entries.contains(entry) ||
        entry.kind == Po0WhitelistKind.ggyQuery && entry.parentId != null) {
      return;
    }
    entry.lastPolled = DateTime.now();
    try {
      switch (entry.kind) {
        case Po0WhitelistKind.po0:
          await _pollPo0(entry);
        case Po0WhitelistKind.ggy:
          await _pollGgy(entry);
        case Po0WhitelistKind.ggyQuery:
          await _pollGgyQuery(entry);
        case Po0WhitelistKind.ggyTraffic:
          await _pollGgyTraffic(entry);
      }
      entry.ok = true;
      entry.updatedAt = DateTime.now();
    } catch (e) {
      entry.ok = false;
      entry.message = e.toString().replaceAll(entry.value, entry.label);
      entry.updatedAt = DateTime.now();
      commonPrint.log(
        'po0 whitelist poll failed (${entry.label}): ${e.runtimeType}',
        logLevel: LogLevel.warning,
      );
    }
  }

  static Map<String, dynamic>? _tryJsonMap(String body) {
    try {
      final decoded = json.decode(body);
      return decoded is Map<String, dynamic> ? decoded : null;
    } catch (_) {
      return null;
    }
  }
}

class _DirectOverrides extends HttpOverrides {}
