import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:path/path.dart' as p;

const _directHttpChannel = MethodChannel(
  'io.github.yuuukicreation.po0clash/direct_http',
);

const _po0Hosts = ['43.142.1.200', '124.221.69.228'];
const _po0Prefix = 'pgnfw_';
const _po0ApiPath = '/api/firewall/';
const _ggyEndpoint = 'https://www.guguyun.com/f/whitelist';
const _storeFileName = 'po0_whitelist.json';
const _ggyIntervalSecs = 11;

enum Po0WhitelistKind { po0, ggy }

class Po0WhitelistEntry {
  final String id;
  final String name;
  final String value;
  final Po0WhitelistKind kind;
  final int? slot;
  final int intervalSecs;

  bool? ok;
  String? ip;
  String? message;
  DateTime? updatedAt;
  DateTime? lastPolled;

  Po0WhitelistEntry({
    required this.id,
    required this.name,
    required this.value,
    required this.kind,
    this.slot,
    this.intervalSecs = 5,
  });

  String get label {
    final head = value.length <= 12 ? value : value.substring(0, 12);
    return '$head…';
  }

  int get effectiveIntervalSecs =>
      kind == Po0WhitelistKind.ggy ? _ggyIntervalSecs : intervalSecs.clamp(5, 3600);

  Map<String, dynamic> toJson() => {
        'id': id,
        'name': name,
        'value': value,
        'kind': kind.name,
        if (slot != null) 'slot': slot,
        'intervalSecs': effectiveIntervalSecs,
      };

  static Po0WhitelistEntry? fromJson(Map<String, dynamic> json) {
    final rawValue = (json['value'] as String? ?? '').trim();
    if (rawValue.isEmpty) return null;
    final kindStr = (json['kind'] as String? ?? '').toLowerCase();
    final hint = kindStr == 'ggy' ? Po0WhitelistKind.ggy : Po0WhitelistKind.po0;
    final parsed = Po0WhitelistService.parseSecret(rawValue, hint: hint);
    if (parsed == null) return null;
    final rawSlot = json['slot'];
    final slot = rawSlot is int && rawSlot >= 0 && rawSlot <= 4
        ? rawSlot
        : parsed.slot;
    final rawInterval = json['intervalSecs'];
    return Po0WhitelistEntry(
      id: (json['id'] as String? ?? '').isEmpty
          ? DateTime.now().microsecondsSinceEpoch.toString()
          : json['id'] as String,
      name: (json['name'] as String? ?? '').trim(),
      value: parsed.value,
      kind: parsed.kind,
      slot: parsed.kind == Po0WhitelistKind.po0 ? slot : null,
      intervalSecs: rawInterval is int ? rawInterval : 5,
    );
  }
}

class Po0WhitelistService extends ChangeNotifier {
  Po0WhitelistService._();

  static final Po0WhitelistService instance = Po0WhitelistService._();

  bool _enabled = false;
  final List<Po0WhitelistEntry> _entries = [];
  Timer? _timer;
  bool _polling = false;
  int _po0HostIndex = 0;

  bool get enabled => _enabled;
  List<Po0WhitelistEntry> get entries => List.unmodifiable(_entries);

  static ({Po0WhitelistKind kind, String value, int? slot})? parseSecret(
    String raw, {
    Po0WhitelistKind? hint,
  }) {
    final text = raw.trim();
    if (text.isEmpty) return null;
    if (text.startsWith(_po0Prefix) &&
        text.length > _po0Prefix.length &&
        !RegExp(r'[\s,|;、@]').hasMatch(text)) {
      return (kind: Po0WhitelistKind.po0, value: text, slot: null);
    }
    final po0Idx = text.indexOf(_po0ApiPath);
    if (po0Idx >= 0) {
      final rest = text.substring(po0Idx + _po0ApiPath.length);
      final qIdx = rest.indexOf('?');
      final pathPart = qIdx >= 0 ? rest.substring(0, qIdx) : rest;
      final keySegment = pathPart.split('/').first;
      final key = Uri.decodeComponent(keySegment);
      if (key.startsWith(_po0Prefix) && key.length > _po0Prefix.length) {
        int? slot;
        if (qIdx >= 0) {
          final params = Uri.splitQueryString(rest.substring(qIdx + 1));
          final parsed = int.tryParse(params['slot'] ?? '');
          if (parsed != null && parsed >= 0 && parsed <= 4) {
            slot = parsed;
          }
        }
        return (kind: Po0WhitelistKind.po0, value: key, slot: slot);
      }
    }
    if (text.contains('guguyun.com')) {
      final uri = Uri.tryParse(text);
      final token = uri?.queryParameters['token']?.trim() ?? '';
      if (token.isNotEmpty) {
        return (kind: Po0WhitelistKind.ggy, value: token, slot: null);
      }
    }
    if (hint == Po0WhitelistKind.ggy &&
        !RegExp(r'\s').hasMatch(text) &&
        !text.contains('://') &&
        !text.contains(RegExp(r'[?#/\\]'))) {
      return (kind: Po0WhitelistKind.ggy, value: text, slot: null);
    }
    return null;
  }

  static List<({Po0WhitelistKind kind, String value, int? slot})> parseManySecrets(
    String raw, {
    Po0WhitelistKind? hint,
  }) {
    final single = parseSecret(raw, hint: hint);
    if (single != null) return [single];
    return raw
        .split(RegExp(r'[\s,|;、]+'))
        .map((part) => parseSecret(part, hint: hint))
        .whereType<({Po0WhitelistKind kind, String value, int? slot})>()
        .toList();
  }

  Future<File> _storeFile() async {
    final home = await appPath.homeDirPath;
    return File(p.join(home, _storeFileName));
  }

  Future<void> init() async {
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
        _entries.clear();
        final list = raw['entries'];
        if (list is List) {
          for (final item in list) {
            if (item is Map<String, dynamic>) {
              final entry = Po0WhitelistEntry.fromJson(item);
              if (entry != null) _entries.add(entry);
            }
          }
        }
      }
    } catch (e) {
      commonPrint.log('po0 whitelist load failed: $e', logLevel: LogLevel.warning);
    }
    notifyListeners();
  }

  Future<void> saveToDisk() async {
    final file = await _storeFile();
    await file.parent.create(recursive: true);
    final payload = json.encode({
      'enabled': _enabled,
      'entries': _entries.map((e) => e.toJson()).toList(),
    });
    final tmp = File('${file.path}.tmp');
    await tmp.writeAsString(payload);
    await tmp.rename(file.path);
  }

  Future<void> setEnabled(bool value) async {
    _enabled = value;
    await saveToDisk();
    _restartTimer();
    notifyListeners();
    if (value) {
      unawaited(pollNow());
    }
  }

  Future<void> addEntry({
    required String name,
    required String rawValue,
    int? slot,
    int intervalSecs = 5,
  }) async {
    final parsed = parseSecret(rawValue);
    if (parsed == null) {
      throw const FormatException('Invalid po0 token or ggy whitelist URL');
    }
    if (_entries.any((e) => e.kind == parsed.kind && e.value == parsed.value)) {
      throw const FormatException('Whitelist entry already exists');
    }
    _entries.add(
      Po0WhitelistEntry(
        id: DateTime.now().microsecondsSinceEpoch.toString(),
        name: name.trim(),
        value: parsed.value,
        kind: parsed.kind,
        slot: parsed.kind == Po0WhitelistKind.po0 ? (slot ?? parsed.slot) : null,
        intervalSecs: intervalSecs,
      ),
    );
    await saveToDisk();
    _restartTimer();
    notifyListeners();
  }

  Future<void> removeEntry(String id) async {
    _entries.removeWhere((e) => e.id == id);
    await saveToDisk();
    notifyListeners();
  }

  void _restartTimer() {
    _timer?.cancel();
    _timer = null;
    if (!_enabled || _entries.isEmpty) return;
    _timer = Timer.periodic(const Duration(seconds: 2), (_) {
      unawaited(_pollDue());
    });
  }

  Future<void> _pollDue() async {
    if (_polling || !_enabled) return;
    final now = DateTime.now();
    final due = _entries.where((e) {
      final last = e.lastPolled;
      if (last == null) return true;
      return now.difference(last).inSeconds >= e.effectiveIntervalSecs;
    }).toList();
    if (due.isEmpty) return;
    _polling = true;
    try {
      for (final entry in due) {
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
      final raw = await _directHttpChannel.invokeMapMethod<String, dynamic>(
        'request',
        {
          'method': method,
          'url': uri.toString(),
          'timeoutMs': timeout.inMilliseconds,
        },
      );
      if (raw == null) {
        throw const HttpException('Empty response from Android direct HTTP');
      }
      return (
        status: (raw['status'] as num).toInt(),
        body: (raw['body'] as String?) ?? '',
      );
    }
    final client = HttpClient()
      ..connectionTimeout = timeout
      ..findProxy = (_) => 'DIRECT';
    try {
      final req = await client.openUrl(method, uri).timeout(timeout);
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
    if (status == 403 && body.toLowerCase().contains('pinned to another slot')) {
      final data = _tryJsonMap(body);
      final ip = data?['currentIp']?.toString();
      final msg =
          (data?['message'] ?? data?['msg'] ?? data?['error'] ?? 'Pinned to another slot')
              .toString();
      return (applied: true, disabled: false, ip: ip, message: msg);
    }
    final data = _tryJsonMap(body);
    if (data == null) {
      throw HttpException('HTTP $status: ${body.substring(0, body.length > 120 ? 120 : body.length)}');
    }
    final currentIp = data['currentIp']?.toString();
    if (status < 200 || status >= 300) {
      final msg =
          (data['message'] ?? data['msg'] ?? data['error'] ?? 'HTTP $status').toString();
      throw HttpException(msg);
    }
    final list = data['whitelist'];
    if (list is! List) {
      throw const FormatException('Unexpected po0 response');
    }
    if (data['enabled'] == false) {
      return (applied: false, disabled: true, ip: currentIp, message: 'Disabled on server');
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

  Future<void> _pollOne(Po0WhitelistEntry entry) async {
    entry.lastPolled = DateTime.now();
    try {
      if (entry.kind == Po0WhitelistKind.po0) {
        final queryResp = await _callPo0(entry, add: false);
        final parsed = _parsePo0(queryResp.status, queryResp.body);
        if (parsed.applied || parsed.disabled) {
          entry.ok = true;
          entry.ip = parsed.ip;
          entry.message = parsed.message;
          entry.updatedAt = DateTime.now();
          return;
        }
        final addResp = await _callPo0(entry, add: true);
        final added = _parsePo0(addResp.status, addResp.body);
        entry.ok = added.applied || added.disabled;
        entry.ip = added.ip;
        entry.message = added.message ?? 'Added';
        entry.updatedAt = DateTime.now();
      } else {
        final encoded = Uri.encodeComponent(entry.value);
        final resp = await _directRequest(
          'GET',
          Uri.parse('$_ggyEndpoint?token=$encoded'),
          const Duration(seconds: 10),
        );
        final root = _tryJsonMap(resp.body);
        if (root == null) {
          throw HttpException('HTTP ${resp.status}');
        }
        final data = root['data'] is Map ? root['data'] as Map : null;
        final cidr = data?['cidr']?.toString() ?? '';
        final apiStatus = (root['status'] ?? '200').toString();
        if (resp.status < 200 ||
            resp.status >= 300 ||
            apiStatus != '200' ||
            cidr.isEmpty) {
          final msg = (root['msg'] ?? root['message'] ?? 'HTTP ${resp.status}').toString();
          throw HttpException(msg);
        }
        final removed = data?['removed_cidr']?.toString() ?? '';
        entry.ok = true;
        entry.ip = cidr;
        entry.message =
            removed.isNotEmpty ? 'Whitelisted (evicted $removed)' : 'Whitelisted';
        entry.updatedAt = DateTime.now();
      }
    } catch (e) {
      entry.ok = false;
      entry.message = e.toString().replaceAll(entry.value, entry.label);
      entry.updatedAt = DateTime.now();
      commonPrint.log(
        'po0 whitelist poll failed (${entry.label}): ${entry.message}',
        logLevel: LogLevel.warning,
      );
    }
  }

  Map<String, dynamic>? _tryJsonMap(String body) {
    try {
      final decoded = json.decode(body);
      return decoded is Map<String, dynamic> ? decoded : null;
    } catch (_) {
      return null;
    }
  }
}
