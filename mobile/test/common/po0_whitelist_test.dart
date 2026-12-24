import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/po0_whitelist.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  const base = 'https://www.guguyun.com/cany_tencentecs';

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
