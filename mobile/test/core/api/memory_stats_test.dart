import 'package:fl_clash/core/api/dto.dart';
import 'package:fl_clash/core/api/mapping.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('optional memory fields map independently and ignore future keys', () {
    final stats = memoryOf(
      CoreStats.fromJson({
        'rss': 123,
        'future': true,
        'rules': {
          'programEstimatedBytes': 0,
          'providerCount': 1,
          'providerEstimatedBytes': 2,
        },
        'mitm': {'cachedLeafCount': 3, 'cachedLeafDerBytes': 4},
        'connections': {'recordEstimatedBytes': 5, 'udpStateEstimatedBytes': 6},
        'dns': {
          'cacheEntries': 7,
          'cacheStorageEstimatedBytes': 8,
          'fakeIpV4': {'used': 0, 'limit': 9},
          'fakeIpV6': {'used': 0, 'limit': 10},
          'fakeIpStorageEstimatedBytes': 11,
        },
        'geo': {
          'ipSourceBytes': 12,
          'asnSourceBytes': 13,
          'siteEstimatedBytes': 14,
          'siteCount': 15,
        },
        'process': {
          'rssAnonBytes': 16,
          'rssFileBytes': 17,
          'rssShmemBytes': 18,
          'physicalFootprintBytes': 19,
          'privateCommitBytes': 20,
          'nativeHeapInUseBytes': 21,
          'nativeHeapReservedBytes': 22,
        },
      }),
    );
    expect(stats.programEstimatedBytes, 0);
    expect(stats.providerCount, 1);
    expect(stats.providerEstimatedBytes, 2);
    expect(stats.cachedLeafCount, 3);
    expect(stats.cachedLeafDerBytes, 4);
    expect(stats.recordEstimatedBytes, 5);
    expect(stats.udpStateEstimatedBytes, 6);
    expect(stats.cacheEntries, 7);
    expect(stats.cacheStorageEstimatedBytes, 8);
    expect(stats.fakeIpV4, (used: 0, limit: 9));
    expect(stats.fakeIpV6, (used: 0, limit: 10));
    expect(stats.fakeIpStorageEstimatedBytes, 11);
    expect(stats.ipSourceBytes, 12);
    expect(stats.asnSourceBytes, 13);
    expect(stats.siteEstimatedBytes, 14);
    expect(stats.siteCount, 15);
    expect(stats.rssAnonBytes, 16);
    expect(stats.rssFileBytes, 17);
    expect(stats.rssShmemBytes, 18);
    expect(stats.physicalFootprintBytes, 19);
    expect(stats.privateCommitBytes, 20);
    expect(stats.nativeHeapInUseBytes, 21);
    expect(stats.nativeHeapReservedBytes, 22);
  });

  test('unavailable estimates and incomplete budgets stay absent', () {
    final stats = memoryOf(
      CoreStats.fromJson({
        'rss': 123,
        'rules': {
          'mainTableBytes': 7,
          'programEstimatedBytes': -1,
          'future': 5,
        },
        'dns': {
          'fakeIpV4': {'used': 0},
          'fakeIpV6': null,
        },
        'geo': null,
      }),
    );
    expect(stats.mainTableBytes, 7);
    expect(stats.programEstimatedBytes, isNull);
    expect(stats.rssAnonBytes, isNull);
    expect(stats.siteCount, isNull);
    expect(stats.fakeIpV4, isNull);
    expect(stats.fakeIpV6, isNull);
  });

  test('RSS-only answers have no estimated components', () {
    final old = memoryOf(CoreStats.fromJson({'rss': 12, 'heap-inuse': 9}));
    expect(old.rss, 12);
    expect(old.captureBytes, isNull);
    expect(old.sharedIdleBytes, isNull);
    expect(old.connections, isNull);
    expect(old.tun, isNull);
  });

  test('zero survives mapping, invalid numbers and partial budgets do not', () {
    final stats = memoryOf(
      CoreStats.fromJson({
        'rss': 100,
        'sharedIdleBytes': 0,
        'mitm': {
          'captureBytes': {'used': 9, 'limit': 3},
          'bodyBytes': {'used': 1},
        },
        'scripts': {
          'quickJsBytes': {'used': 0, 'limit': 8},
          'quickJsSlots': {'used': -1, 'limit': 1},
          'jqSlots': {'used': 0, 'limit': 4},
          'jqTreeBytes': {'used': 0, 'limit': 0},
        },
        'dns': {
          'mainCache': {'used': 2, 'limit': 3},
        },
        'rules': {'mainTableBytes': 7, 'mainCount': 1},
        'tailscale': {'goBytes': 5},
        'connections': {'udpFlows': 0, 'natSlots': 2.0, 'open': -1},
        'tun': {'rxPackets': 0, 'tcpActive': 4},
        'runtime': {'workers': 3, 'globalQueueDepth': 0},
      }),
    );
    expect(stats.sharedIdleBytes, 0);
    expect(stats.bodyBytes, isNull);
    expect(stats.captureBytes, (used: 9, limit: 3));
    expect(stats.quickJsBytes, (used: 0, limit: 8));
    expect(stats.quickJsSlots, isNull);
    expect(stats.jqSlots, (used: 0, limit: 4));
    expect(stats.jqTreeBytes, (used: 0, limit: 0));
    expect(stats.mainCache, (used: 2, limit: 3));
    expect(stats.mainTableBytes, 7);
    expect(stats.mainCount, 1);
    expect(stats.goBytes, 5);
    expect(stats.connections, (udpFlows: 0, natSlots: null, open: null));
    expect(stats.tun?.rxPackets, 0);
    expect(stats.tun?.tcpActive, 4);
    expect(stats.tun?.udpSessions, isNull);
    expect(stats.runtime?.globalQueueDepth, 0);
    expect(stats.runtime?.workers, 3);
    expect(() => CoreStats.fromJson({'rss': -1}), throwsFormatException);
    expect(() => CoreStats.fromJson({'rss': 1e30}), throwsFormatException);
  });
}
