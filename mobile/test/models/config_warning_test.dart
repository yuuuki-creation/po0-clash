import 'package:fl_clash/core/api/dto.dart';
import 'package:fl_clash/core/api/mapping.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

ConfigWarning _aboutNode(
  String name, {
  String statement = 'ws-path is ignored',
  String code = 'proxy_option',
  String key = 'ws-path',
}) => ConfigWarning(
  level: ConfigWarningLevel.warning,
  path: 'proxies.$name',
  message: '$name: $statement',
  code: code,
  key: key,
  subject: (kind: 'node', name: name),
);

void main() {
  group('grouped config warnings', () {
    test('put one statement about many nodes in one group', () {
      final first = _aboutNode('a');
      final other = _aboutNode('b', statement: 'ws-path differs');
      final colon = _aboutNode('c: d');

      expect([first, other, colon].grouped, [
        [first, colon],
        [other],
      ]);
    });

    test('keep apart what differs in code or key', () {
      final items = [
        _aboutNode('a'),
        _aboutNode('b', key: 'ws-headers'),
        _aboutNode('c', code: 'proxy_quarantined'),
      ];

      expect(items.grouped, hasLength(3));
    });

    test('leave one that names neither a key nor a subject alone', () {
      const plain = ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'rules[1]',
        message: 'rule script [pick] not found',
      );

      expect([plain, plain].grouped, hasLength(2));
    });
  });

  test('a warning keeps the key and subject the Core names', () {
    final warning = warningOf(
      WarningInfo.fromJson(const {
        'level': 'warning',
        'code': 'proxy_option',
        'path': 'proxies[0]',
        'message': 'w: ws-path is ignored',
        'key': 'ws-path',
        'subject': {'kind': 'node', 'name': 'w'},
      }),
    );

    expect(warning.code, 'proxy_option');
    expect(warning.key, 'ws-path');
    expect(warning.subject, (kind: 'node', name: 'w'));
    expect(warning.statement, 'ws-path is ignored');
  });
}
