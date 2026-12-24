import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/features/connection/http_requests.dart';
import 'package:fl_clash/models/models.dart';

const captureWindow = 100;

typedef CaptureQuality = ({int count, int? meanMs, double? fraction});

CaptureQuality dnsQuality(FixedList<DnsQuery> queries) {
  var cached = 0;
  var time = 0;
  final count = queries.length;
  for (var i = 0; i < count; i++) {
    final query = queries[i];
    if (query.cached) cached++;
    time += query.delay;
  }
  return (
    count: count,
    meanMs: count == 0 ? null : (time / count).round(),
    fraction: count == 0 ? null : cached / count,
  );
}

CaptureQuality httpQuality(List<MitmExchangeSummary> requests) {
  var finished = 0;
  var success = 0;
  var time = 0;
  for (final request in requests.reversed.take(captureWindow)) {
    if (request.pending) continue;
    finished++;
    if (!request.isFailed) success++;
    time += request.duration;
  }
  return (
    count: requests.length,
    meanMs: finished == 0 ? null : (time / finished).round(),
    fraction: finished == 0 ? null : success / finished,
  );
}

class HostTraffic {
  HostTraffic(this.host, this.exit);

  final String host;
  String? exit;
  int count = 0;
  int bytes = 0;
  bool decrypted = false;
  int _dialMicros = 0;
  int _dials = 0;

  int? get handshakeMs => _dials == 0
      ? null
      : (_dialMicros / _dials / Duration.microsecondsPerMillisecond).round();

  void _add(TrackerInfo info, String route) {
    if (exit != route) exit = null;
    count++;
    bytes += info.upload + info.download;
    decrypted |= info.metadata.mitm;
    if (info.timing case ConnectionTiming(
      :final dialStart?,
      :final dialEnd?,
    ) when dialEnd >= dialStart) {
      _dialMicros += dialEnd - dialStart;
      _dials++;
    }
  }
}

class RecentConnections {
  RecentConnections(ConnectionLog log) {
    for (final info in log.recentReversed(captureWindow)) {
      final exit = info.chains.firstOrNull ?? '';
      switch (exit) {
        case 'DIRECT':
          direct++;
        case 'REJECT' || 'REJECT-DROP':
          blocked++;
        default:
          other++;
      }
      final host = info.title.toLowerCase();
      if (host.isNotEmpty) {
        (_hosts[host] ??= HostTraffic(host, exit))._add(info, exit);
      }
    }
  }

  final _hosts = <String, HostTraffic>{};
  int direct = 0;
  int blocked = 0;
  int other = 0;
  int get count => direct + blocked + other;

  List<HostTraffic> ranked({required bool byTraffic}) =>
      _hosts.values.toList()..sort((a, b) {
        final order = byTraffic
            ? b.bytes.compareTo(a.bytes)
            : b.count.compareTo(a.count);
        return order != 0 ? order : a.host.compareTo(b.host);
      });
}
