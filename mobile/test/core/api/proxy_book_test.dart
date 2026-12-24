import 'package:fl_clash/core/core.dart';
import 'package:flutter_test/flutter_test.dart';

import '../../helpers/core_mocks.dart';

GroupInfo _group(String name, {String? now}) => GroupInfo(
  name: name,
  type: 'Selector',
  now: now,
  testUrl: '',
  hidden: false,
  icon: '',
  emptyFallback: '',
);

NodeInfo _node(String name, {String type = 'ss'}) =>
    NodeInfo(name: name, type: type);

void main() {
  late ProxyBook book;

  setUp(() {
    book = ProxyBook()
      ..apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['G'],
            groups: [_group('G', now: 'a')],
            nodes: [_node('a'), _node('b')],
          ),
        ),
      );
  });

  test('a change replaces what it names and keeps the rest', () {
    book.apply(
      ProxiesChanged(
        ProxyDelta(
          groups: [_group('G', now: 'b')],
          nodes: [_node('b', type: 'trojan')],
        ),
      ),
    );

    expect(book.order, ['G']);
    expect(book.groupOf('G')?.now, 'b');
    expect(book.nodeOf('a')?.type, 'ss');
    expect(book.nodeOf('b')?.type, 'trojan');
  });

  test('a change drops what it removes and takes a new order', () {
    book.apply(
      ProxiesChanged(
        ProxyDelta(
          order: const ['H', 'G'],
          groups: [_group('H')],
          removed: const ['a'],
        ),
      ),
    );

    expect(book.order, ['H', 'G']);
    expect(book.groupOf('G')?.now, 'a');
    expect(book.groupOf('H')?.now, isNull);
    expect(book.nodeOf('a'), isNull);
    expect(book.nodeOf('b')?.type, 'ss');
  });

  test('a name can turn from a node into a group', () {
    book.apply(
      ProxiesChanged(ProxyDelta(groups: [_group('a')], removed: const ['a'])),
    );

    expect(book.groupOf('G')?.now, 'a');
    expect(book.groupOf('a')?.name, 'a');
    expect(book.nodeOf('a'), isNull);
    expect(book.nodeOf('b')?.type, 'ss');
  });

  test('a Core with no config lists nothing and leaves nothing behind', () {
    book.apply(const DecodedProxiesReset(ProxyGroupsDto()));

    expect(book.order, isEmpty);
    expect(book.groupOf('G'), isNull);
    expect(book.nodeOf('a'), isNull);

    book.apply(
      ProxiesChanged(ProxyDelta(order: const ['H'], groups: [_group('H')])),
    );

    expect(book.order, ['H']);
    expect(book.groupOf('H')?.name, 'H');
    expect(book.groupOf('G'), isNull);
    expect(book.nodeOf('b'), isNull);
  });

  test('a snapshot replaces everything', () {
    book.apply(
      DecodedProxiesReset(
        ProxyGroupsDto(order: const ['H'], groups: [_group('H')]),
      ),
    );

    expect(book.order, ['H']);
    expect(book.groupOf('H')?.name, 'H');
    expect(book.groupOf('G'), isNull);
    expect(book.nodeOf('a'), isNull);
    expect(book.nodeOf('b'), isNull);
  });
}
