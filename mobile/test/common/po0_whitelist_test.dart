import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/po0_whitelist.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/app_paths.dart';
import '../helpers/core_compose.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('edits replace the saved entry in place and survive a reload', () async {
    final root = await Directory.systemTemp.createTemp('whitelist');
    addTearDown(() => root.delete(recursive: true));
    await useAppPaths(root);
    final service = Po0WhitelistService.instance;
    await service.init(running: () => false);
    for (final name in ['before', 'after']) {
      await service.replaceEntries(
        Po0WhitelistService.editedEntries(
          service.entries,
          id: 'same',
          kind: Po0WhitelistKind.po0,
          name: name,
          rawValue: 'pgnfw_$name',
          slot: 3,
          intervalSecs: 41,
        ),
      );
    }
    await service.reloadFromDisk();
    final entry = service.entries.single;
    expect(entry.name, 'after');
    expect(entry.value, 'pgnfw_after');
    expect(entry.slot, 3);
    expect(entry.intervalSecs, 41);
    await service.removeEntry('same');
    await service.reloadFromDisk();
    expect(service.entries, isEmpty);
  });

  if (Platform.isMacOS || Platform.isWindows) {
    composedTest(
      'desktop routes whitelist calls through an authenticated direct listener',
      () async {
        final root = await Directory.systemTemp.createTemp('whitelist');
        addTearDown(() => root.delete(recursive: true));
        await useAppPaths(root);
        final service = Po0WhitelistService.instance;
        await service.init(running: () => false);
        final result = await composedByCore(
          {
            'rules': ['MATCH,REJECT'],
          },
          service.desktopPatch,
          inbounds: false,
        );
        final listener = (result['listeners'] as List).single;
        expect(listener['listen'], '127.0.0.1');
        expect(listener['proxy'], 'DIRECT');
        expect(listener['users'], hasLength(1));
        expect(
          result['tun']['route-exclude-address'],
          contains('124.221.69.228/32'),
        );
        expect(result['rules'].last, 'MATCH,REJECT');
      },
    );
  }

  const base = 'https://www.guguyun.com/cany_tencentecs';

  test('GGY edits keep the parent and its own traffic link across restart', () {
    List<Po0WhitelistEntry> save(
      List<Po0WhitelistEntry> entries,
      String id,
      String key,
    ) => Po0WhitelistService.editedEntries(
      entries,
      id: id,
      kind: Po0WhitelistKind.ggy,
      name: key,
      rawValue: '$base/firewall/whitelist?token=w$id',
      query: '$base/firewall/whitelist/query?token=q$id',
      traffic: '$base/traffic/query?token=t$key',
      slot: 2,
    );
    final initial = save(save([], '1', 'a'), '2', 'b');
    expect(() => save(initial, '1', 'b'), throwsStateError);
    final updated = save(initial, '1', 'c');
    final loaded = (jsonDecode(jsonEncode(updated)) as List)
        .map((e) => Po0WhitelistEntry.fromJson(e)!)
        .toList();
    Po0WhitelistService.groupLegacy(loaded);
    expect(loaded.where((e) => e.parentId == null).map((e) => e.name), [
      'c',
      'b',
    ]);
    expect(loaded.where((e) => e.parentId == '1').map((e) => e.value), [
      'q1',
      'tc',
    ]);
    expect(loaded.first.slot, 2);
    expect(loaded.last.effectiveIntervalSecs, 60);
    expect(loaded.first.effectiveIntervalSecs, 11);
  });

  test('legacy traffic is grouped only when unambiguous', () {
    final parent = Po0WhitelistEntry(
      id: 'a',
      name: '',
      value: 'w',
      kind: Po0WhitelistKind.ggy,
      base: '$base/firewall/whitelist',
    );
    final traffic = Po0WhitelistEntry(
      id: 't',
      name: '',
      value: 't',
      kind: Po0WhitelistKind.ggyTraffic,
      base: '$base/traffic/query',
    );
    final other = Po0WhitelistEntry(
      id: 'b',
      name: '',
      value: 'x',
      kind: Po0WhitelistKind.ggy,
      base: parent.base,
    );
    Po0WhitelistService.groupLegacy([parent, other, traffic]);
    expect(traffic.parentId, isNull);
    Po0WhitelistService.groupLegacy([parent, traffic]);
    expect(traffic.parentId, 'a');
  });

  test('rejects the wrong provider, po0 slot or interval', () {
    for (final (raw, slot, seconds) in [
      ('$base/firewall/whitelist?token=test', 0, 5),
      ('pgnfw_test', 5, 5),
      ('pgnfw_test', 1, 4),
    ]) {
      expect(
        () => Po0WhitelistService.editedEntries(
          [],
          id: '1',
          name: 'a',
          kind: Po0WhitelistKind.po0,
          rawValue: raw,
          slot: slot,
          intervalSecs: seconds,
        ),
        throwsFormatException,
      );
    }
  });

  test('remaining quota handles unlimited, missing and exhausted plans', () {
    expect(
      const Po0TrafficUsage(
        unlimited: true,
        totalGb: 1,
        remainingGb: 1,
      ).fraction,
      isNull,
    );
    expect(
      const Po0TrafficUsage(unlimited: false, totalGb: 1).fraction,
      isNull,
    );
    expect(
      const Po0TrafficUsage(
        unlimited: false,
        totalGb: 0,
        remainingGb: 0,
      ).fraction,
      isNull,
    );
    expect(
      const Po0TrafficUsage(unlimited: false, totalGb: 10, usedGb: 11).fraction,
      0,
    );
    expect(
      const Po0TrafficUsage(
        unlimited: false,
        totalGb: 10,
        remainingGb: 3,
      ).fraction,
      .3,
    );
  });

  test('ggy links are recognized by path', () {
    final whitelist = Po0WhitelistService.parseSecret(
      '$base/firewall/whitelist?token=ctecsfw_abc',
    );
    expect(whitelist?.kind, Po0WhitelistKind.ggy);
    expect(whitelist?.value, 'ctecsfw_abc');
    expect(whitelist?.slot, isNull);
    expect(whitelist?.base, '$base/firewall/whitelist');

    final slot = Po0WhitelistService.parseSecret(
      '$base/firewall/whitelist?token=ctecsfw_abc@2',
    );
    expect(slot?.value, 'ctecsfw_abc');
    expect(slot?.slot, 2);

    final slotParam = Po0WhitelistService.parseSecret(
      '$base/firewall/whitelist?token=ctecsfw_abc&slot=3',
    );
    expect(slotParam?.slot, 3);

    final query = Po0WhitelistService.parseSecret(
      '$base/firewall/whitelist/query?token=ctecsfw_q',
    );
    expect(query?.kind, Po0WhitelistKind.ggyQuery);

    final traffic = Po0WhitelistService.parseSecret(
      '$base/traffic/query?token=ctecstr_t',
    );
    expect(traffic?.kind, Po0WhitelistKind.ggyTraffic);

    final legacy = Po0WhitelistService.parseSecret(
      'https://www.guguyun.com/f/whitelist?token=abc',
    );
    expect(legacy?.kind, Po0WhitelistKind.ggy);
    expect(legacy?.base, 'https://www.guguyun.com/f/whitelist');

    final bare = Po0WhitelistService.parseSecret(
      'abc',
      hint: Po0WhitelistKind.ggy,
    );
    expect(bare?.kind, Po0WhitelistKind.ggy);
    expect(bare?.base, isNull);

    final unknown = Po0WhitelistService.parseSecret('$base/firewall?token=abc');
    expect(unknown?.kind, Po0WhitelistKind.ggy);
    expect(unknown?.base, isNull);

    expect(
      Po0WhitelistService.parseSecret(
        'https://example.com/ns/firewall?token=abc',
      ),
      isNull,
    );
    expect(
      Po0WhitelistService.parseSecret(
        'http://example.com/ns/firewall/whitelist?token=abc',
      ),
      isNull,
    );
  });

  test('po0 tokens and URLs keep their slot', () {
    final token = Po0WhitelistService.parseSecret('pgnfw_abc');
    expect(token?.kind, Po0WhitelistKind.po0);
    expect(token?.value, 'pgnfw_abc');

    final url = Po0WhitelistService.parseSecret(
      'https://124.221.69.228/api/firewall/pgnfw_abc/add?slot=1',
    );
    expect(url?.kind, Po0WhitelistKind.po0);
    expect(url?.value, 'pgnfw_abc');
    expect(url?.slot, 1);
  });

  test('requests keep the pasted endpoint', () {
    expect(
      Po0WhitelistService.ggyUrl('https://h/ns/firewall/whitelist', 'abc', 1),
      'https://h/ns/firewall/whitelist?token=abc&slot=1',
    );
    expect(
      Po0WhitelistService.linkScope('https://h:8443/ns/firewall/whitelist'),
      'https://h:8443/ns',
    );
    expect(
      Po0WhitelistService.linkScope('https://www.guguyun.com/f/whitelist'),
      'https://www.guguyun.com/f',
    );
  });

  test('a listed CIDR covers an exit only when it is at least as wide', () {
    expect(
      Po0WhitelistService.cidrCovers('198.51.100.0/24', '198.51.100.10/32'),
      isTrue,
    );
    expect(
      Po0WhitelistService.cidrCovers('198.51.100.10/32', '198.51.100.10/32'),
      isTrue,
    );
    expect(
      Po0WhitelistService.cidrCovers('198.51.100.10/32', '198.51.100.0/24'),
      isFalse,
    );
    expect(
      Po0WhitelistService.cidrCovers('198.51.100.0/24', '203.0.113.10/32'),
      isFalse,
    );
    expect(
      Po0WhitelistService.cidrCovers('0.0.0.0/0', '203.0.113.10/32'),
      isTrue,
    );
  });

  test('a rotating entry writes only when its exit left the list', () {
    const rotating = [Po0GgyListed(cidr: '203.0.113.10/32')];
    expect(Po0WhitelistService.needsWrite(null, null, rotating), isTrue);
    expect(
      Po0WhitelistService.needsWrite(null, '203.0.113.10/32', rotating),
      isFalse,
    );
    expect(
      Po0WhitelistService.needsWrite(null, '198.51.100.10/32', rotating),
      isTrue,
    );
    expect(
      Po0WhitelistService.needsWrite(null, '203.0.113.10/32', const []),
      isTrue,
    );
  });

  test('a slot entry leaves an exit pinned to any slot alone', () {
    const ownSlot = [Po0GgyListed(cidr: '198.51.100.0/24', slot: 0)];
    const pool = [Po0GgyListed(cidr: '198.51.100.0/24')];
    expect(
      Po0WhitelistService.needsWrite(0, '198.51.100.0/24', ownSlot),
      isFalse,
    );
    expect(
      Po0WhitelistService.needsWrite(1, '198.51.100.0/24', ownSlot),
      isFalse,
    );
    expect(
      Po0WhitelistService.needsWrite(1, '198.51.100.10/32', ownSlot),
      isFalse,
    );
    expect(Po0WhitelistService.needsWrite(0, '198.51.100.0/24', pool), isTrue);
    expect(
      Po0WhitelistService.needsWrite(null, '198.51.100.0/24', pool),
      isFalse,
    );
  });

  test('the query response lists the whitelist and its slots', () {
    final body = json.encode({
      'status': 200,
      'data': {
        'count': 2,
        'limit': 5,
        'ips': ['203.0.113.10/32', '198.51.100.0/24'],
        'entries': [
          {'cidr': '203.0.113.10/32', 'slot': null},
          {'cidr': '198.51.100.0/24', 'slot': 0},
        ],
      },
    });
    final snapshot = Po0WhitelistService.parseGgyQuery(200, body);
    expect(snapshot.count, 2);
    expect(snapshot.limit, 5);
    expect(snapshot.listed.length, 2);
    expect(snapshot.listed[1].slot, 0);
    expect(
      snapshot.summary(),
      '2/5: 203.0.113.10/32, 198.51.100.0/24 (slot 0)',
    );

    expect(
      () => Po0WhitelistService.parseGgyQuery(
        200,
        json.encode({'status': 400, 'msg': 'unavailable', 'data': []}),
      ),
      throwsA(isA<HttpException>()),
    );
  });

  test('the write response reports eviction and settled exits', () {
    final written = Po0WhitelistService.parseGgyWrite(
      200,
      json.encode({
        'status': 200,
        'data': {
          'cidr': '198.51.100.0/24',
          'action': 'slot_replace',
          'removed_cidr': '203.0.113.55/32',
        },
      }),
    );
    expect(written.cidr, '198.51.100.0/24');
    expect(written.message, 'Whitelisted (evicted 203.0.113.55/32)');

    final settled = Po0WhitelistService.parseGgyWrite(
      200,
      json.encode({
        'status': 200,
        'data': {
          'cidr': '',
          'action': 'covered',
          'matched_cidr': '198.51.100.0/24',
          'removed_cidr': '',
        },
      }),
    );
    expect(settled.cidr, '198.51.100.0/24');
    expect(settled.message, 'Already whitelisted');

    expect(
      () => Po0WhitelistService.parseGgyWrite(
        200,
        json.encode({
          'status': 200,
          'data': {'cidr': '', 'action': 'add'},
        }),
      ),
      throwsA(isA<FormatException>()),
    );
  });

  test('the traffic response carries gigabytes for both units', () {
    final usage = Po0WhitelistService.parseGgyTraffic(
      200,
      json.encode({
        'status': 200,
        'data': {
          'unlimited': false,
          'used_gb': 50,
          'remaining_gb': 950,
          'total_gb': 1000,
        },
      }),
    );
    expect(usage.unlimited, isFalse);
    expect(usage.usedGb, 50.0);
    expect(usage.totalGb, 1000.0);
    expect(usage.remainingGb, 950.0);

    final unlimited = Po0WhitelistService.parseGgyTraffic(
      200,
      json.encode({
        'status': 200,
        'data': {'unlimited': true, 'used_gb': 12.5, 'total_gb': null},
      }),
    );
    expect(unlimited.unlimited, isTrue);
    expect(unlimited.usedGb, 12.5);
    expect(unlimited.totalGb, isNull);

    final kbOnly = Po0WhitelistService.parseGgyTraffic(
      200,
      json.encode({
        'status': 200,
        'data': {
          'unlimited': false,
          'used_transfer': 1048576,
          'remaining_transfer': 2097152,
          'total_transfer': 3145728,
        },
      }),
    );
    expect(kbOnly.usedGb, 1.0);
    expect(kbOnly.totalGb, 3.0);
  });
}
