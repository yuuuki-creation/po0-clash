import 'dart:async';
import 'dart:collection';
import 'dart:convert';

import 'package:fl_clash/core/api/core_client.dart';
import 'package:fl_clash/core/api/rpc_core_api.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:freezed_annotation/freezed_annotation.dart'
    show EqualUnmodifiableListView;

import '../../helpers/core_mocks.dart';
import 'fake_channel.dart';

GroupInfo _group(
  String name, {
  String type = 'Selector',
  String? now,
  List<String>? all,
  String testUrl = '',
  bool hidden = false,
  String icon = '',
}) => GroupInfo(
  name: name,
  type: type,
  now: now,
  all: all,
  testUrl: testUrl,
  hidden: hidden,
  icon: icon,
  emptyFallback: '',
);

NodeInfo _node(String name, {String type = 'ss', String? provider}) =>
    NodeInfo(name: name, type: type, provider: provider);

class _ThrowingGroupsDto extends ProxyGroupsDto {
  const _ThrowingGroupsDto();

  @override
  List<GroupInfo> get groups => throw const FormatException('bad groups dto');
}

class _ThrowingDelayMap extends MapBase<String, Map<String, int?>> {
  const _ThrowingDelayMap();

  @override
  Map<String, int?>? operator [](Object? key) =>
      throw StateError('delay map lookup failed');

  @override
  void operator []=(String key, Map<String, int?> value) {}

  @override
  void clear() {}

  @override
  Iterable<String> get keys => const [];

  @override
  Map<String, int?>? remove(Object? key) => null;
}

Future<List<Group>?> _build(
  ProxyWorker worker, {
  ProxiesSortType sortType = ProxiesSortType.none,
  DelayMap delayMap = const {},
  Map<String, String> selectedMap = const {},
  String defaultTestUrl = 'https://example.com/generate_204',
}) => worker.build(
  sortType: sortType,
  delayMap: delayMap,
  selectedMap: selectedMap,
  defaultTestUrl: defaultTestUrl,
);

/// The first update `proxy.watch` gives for an answer carrying [snapshot]
/// byte for byte.
Future<ProxyUpdate> _watched(String snapshot) async {
  final channel = FakeFrameChannel()..connect();
  final client = CoreClient(channel);
  addTearDown(() async {
    await client.close();
    await channel.close();
  });
  final first = RpcCoreApi(client).watchProxies().first;
  await Future<void>.delayed(Duration.zero);
  channel.answerHello();
  await Future<void>.delayed(Duration.zero);
  final id = channel.lastCall('proxy.watch')['id'];
  channel.pushRaw(
    utf8.encode(
      '{"jsonrpc":"2.0","id":$id,"result":{"sub":7,"snapshot":$snapshot}}',
    ),
  );
  return first.timeout(const Duration(seconds: 2));
}

void main() {
  late ProxyWorker worker;

  setUp(() {
    worker = ProxyWorker();
  });

  tearDown(() {
    worker.close();
  });

  test('decodes the listing the Core sent', () async {
    worker.apply(
      await _watched(
        json.encode({
          'order': ['G'],
          'groups': [
            {
              'name': 'G',
              'type': 'Selector',
              'now': 'a',
              'all': ['a'],
              'testUrl': '',
              'hidden': false,
              'icon': '',
              'emptyFallback': '',
            },
          ],
          'nodes': [
            {'name': 'a', 'type': 'ss'},
          ],
        }),
      ),
    );

    final groups = await _build(worker);

    expect(groups!.single.name, 'G');
    expect(groups.single.all.single.name, 'a');
  });

  test('the listing reaches the worker undecoded, and one it cannot read '
      'fails the worker', () async {
    final failure = Completer<Object>();
    worker.onFailed = failure.complete;

    final update = await _watched('{"order":[not json');
    expect(update, isA<ProxiesReset>());
    worker.apply(update);

    expect(
      await failure.future.timeout(const Duration(seconds: 2)),
      isA<FormatException>(),
    );
  });

  test(
    'converts, filters missing members, and sorts core proxy data',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Selector', 'Unknown'],
            groups: [
              _group(
                'Selector',
                now: 'Beta',
                all: const ['Zulu', 'Beta', 'missing'],
              ),
              _group('Unknown', type: 'Direct'),
            ],
            nodes: [
              _node('Direct', type: 'Direct'),
              _node('Zulu', type: 'Direct'),
              _node('Beta', type: 'Direct'),
            ],
          ),
        ),
      );

      final unsorted = await _build(worker, sortType: ProxiesSortType.none);
      expect(unsorted, hasLength(1));
      expect(unsorted!.single.name, 'Selector');
      expect(unsorted.single.all, isA<EqualUnmodifiableListView<Proxy>>());
      expect(identical(unsorted.single.all, unsorted.single.all), isTrue);
      expect(unsorted.single.all.map((proxy) => proxy.name), ['Zulu', 'Beta']);

      final byName = await _build(worker, sortType: ProxiesSortType.name);
      expect(byName!.single.all.map((proxy) => proxy.name), ['Beta', 'Zulu']);

      final byDelay = await _build(
        worker,
        sortType: ProxiesSortType.delay,
        delayMap: const {
          'https://example.com/generate_204': {'Zulu': 40, 'Beta': 180},
        },
      );
      expect(byDelay!.single.all.map((proxy) => proxy.name), ['Zulu', 'Beta']);

      final backToNone = await _build(worker, sortType: ProxiesSortType.none);
      expect(backToNone!.single.all.map((proxy) => proxy.name), [
        'Zulu',
        'Beta',
      ]);
    },
  );

  test(
    'owns ProxyBook in a separate isolate isolated from caller mutations',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Warm'],
            groups: [
              _group('Warm', all: const ['Beta']),
            ],
            nodes: [_node('Beta', type: 'Direct')],
          ),
        ),
      );
      expect(await _build(worker), hasLength(1));

      final members = ['Beta'];
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Selector'],
            groups: [_group('Selector', all: members)],
            nodes: [
              _node('Beta', type: 'Direct'),
              _node('Mutated', type: 'Direct'),
            ],
          ),
        ),
      );
      members.add('Mutated');

      final groups = await _build(worker);
      expect(groups!.single.all.map((proxy) => proxy.name), ['Beta']);
    },
  );

  test(
    'reports a build that answered with groups, not one that had none',
    () async {
      var built = 0;
      worker.onBuilt = () => built++;

      expect(await _build(worker), isNull);
      expect(built, 0);

      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(order: const ['G'], groups: [_group('G')]),
        ),
      );
      expect(await _build(worker), hasLength(1));
      expect(built, 1);
    },
  );

  test('returns null before any update and on empty Core reset', () async {
    expect(await _build(worker), isNull);

    worker.apply(
      DecodedProxiesReset(
        ProxyGroupsDto(
          order: const ['G'],
          groups: [
            _group('G', all: const ['a']),
          ],
          nodes: [_node('a')],
        ),
      ),
    );
    expect((await _build(worker))!.map((g) => g.name), ['G']);

    worker.apply(const DecodedProxiesReset(ProxyGroupsDto()));
    expect(await _build(worker), isNull);

    worker.apply(
      ProxiesChanged(
        ProxyDelta(
          order: const ['H'],
          groups: [
            _group('H', all: const ['b']),
          ],
          nodes: [_node('b')],
        ),
      ),
    );
    final recovered = await _build(worker);
    expect(recovered!.map((g) => g.name), ['H']);
    expect(recovered.single.all.map((p) => p.name), ['b']);
  });

  test(
    'incremental delta keeps untouched group and unchanged member list identical',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['BIG', 'SMALL'],
            groups: [
              _group(
                'BIG',
                now: 'b0',
                all: const ['b1', 'b0'],
                testUrl: 'https://probe.test',
              ),
              _group('SMALL', now: 's0', all: const ['s1', 's0']),
            ],
            nodes: [_node('b0'), _node('b1'), _node('s0'), _node('s1')],
          ),
        ),
      );
      final before = await _build(worker, sortType: ProxiesSortType.name);
      expect(before!.getGroup('BIG')!.all.map((p) => p.name), ['b0', 'b1']);

      worker.apply(
        ProxiesChanged(
          ProxyDelta(
            groups: [
              _group('SMALL', now: 's1', all: const ['s1', 's0']),
            ],
          ),
        ),
      );
      final afterSmall = await _build(worker, sortType: ProxiesSortType.name);
      expect(
        identical(afterSmall!.getGroup('BIG'), before.getGroup('BIG')),
        isTrue,
      );
      expect(afterSmall.getGroup('SMALL')!.now, 's1');
      expect(
        identical(
          afterSmall.getGroup('SMALL')!.all,
          before.getGroup('SMALL')!.all,
        ),
        isTrue,
      );

      worker.apply(
        ProxiesChanged(
          ProxyDelta(
            groups: [
              _group('BIG', now: null, all: const ['b1', 'b0'], testUrl: ''),
            ],
          ),
        ),
      );
      final afterBig = await _build(worker, sortType: ProxiesSortType.name);
      expect(
        identical(afterBig!.getGroup('SMALL'), afterSmall.getGroup('SMALL')),
        isTrue,
      );
      expect(afterBig.getGroup('BIG')!.now, isNull);
      expect(afterBig.getGroup('BIG')!.testUrl, isNull);
      expect(
        identical(
          afterBig.getGroup('BIG')!.all,
          afterSmall.getGroup('BIG')!.all,
        ),
        isTrue,
      );

      final delayBefore = await _build(
        worker,
        sortType: ProxiesSortType.delay,
        delayMap: const {
          'https://example.com/generate_204': {'b0': 20, 'b1': 90, 's0': 50},
        },
      );
      worker.apply(
        ProxiesChanged(
          ProxyDelta(
            groups: [
              _group('SMALL', now: 's0', all: const ['s1', 's0']),
            ],
          ),
        ),
      );
      final delayAfter = await _build(
        worker,
        sortType: ProxiesSortType.delay,
        delayMap: const {
          'https://example.com/generate_204': {'b0': 20, 'b1': 90, 's0': 50},
        },
      );
      expect(
        identical(delayAfter!.getGroup('BIG'), delayBefore!.getGroup('BIG')),
        isTrue,
      );
      expect(delayAfter.getGroup('SMALL')!.now, 's0');
    },
  );

  test(
    'propagates nested group changes, late nodes, removals, and re-added order',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Parent', 'Sub', 'Other'],
            groups: [
              _group('Parent', now: 'Sub', all: const ['Sub', 'Late']),
              _group('Sub', now: 'a', all: const ['a', 'b']),
              _group('Other', now: 'x', all: const ['x']),
            ],
            nodes: [_node('a'), _node('b'), _node('x')],
          ),
        ),
      );
      final initial = await _build(worker);
      expect(
        initial!.getGroup('Parent')!.all.map((p) => '${p.name}:${p.now}'),
        ['Sub:a'],
      );

      worker.apply(
        ProxiesChanged(
          ProxyDelta(
            groups: [
              _group('Sub', now: 'b', all: const ['a', 'b']),
            ],
            nodes: [_node('Late', type: 'trojan')],
          ),
        ),
      );
      final updated = await _build(worker);
      expect(
        identical(updated!.getGroup('Other'), initial.getGroup('Other')),
        isTrue,
      );
      expect(updated.getGroup('Parent')!.all.map((p) => '${p.name}:${p.now}'), [
        'Sub:b',
        'Late:null',
      ]);
      expect(updated.getGroup('Parent')!.all.last.type, 'trojan');

      worker.apply(
        const ProxiesChanged(ProxyDelta(order: ['Parent'], removed: ['Late'])),
      );
      final trimmed = await _build(worker);
      expect(trimmed!.map((g) => g.name), ['Parent']);
      expect(trimmed.single.all.map((p) => p.name), ['Sub']);

      worker.apply(
        const ProxiesChanged(ProxyDelta(order: ['Parent', 'Other'])),
      );
      final restored = await _build(worker);
      expect(restored!.map((g) => g.name), ['Parent', 'Other']);
      expect(restored.getGroup('Other')!.all.map((p) => p.name), ['x']);
    },
  );

  test(
    'processes interleaved apply and build requests in strict FIFO order',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['First'],
            groups: [
              _group('First', all: const ['a']),
            ],
            nodes: [_node('a')],
          ),
        ),
      );
      final first = _build(worker);
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Second'],
            groups: [
              _group('Second', all: const ['a']),
            ],
            nodes: [_node('a')],
          ),
        ),
      );
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Third'],
            groups: [
              _group('Third', all: const ['a']),
            ],
            nodes: [_node('a')],
          ),
        ),
      );
      final third = _build(worker);

      final results = await Future.wait([first, third]);
      expect(results[0]!.map((g) => g.name), ['First']);
      expect(results[1]!.map((g) => g.name), ['Third']);
    },
  );

  test(
    'close settles in-flight builds with null and makes further calls no-ops',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['G'],
            groups: [
              _group('G', all: const ['a']),
            ],
            nodes: [_node('a')],
          ),
        ),
      );
      final inFlight = _build(worker);
      worker.close();

      expect(await inFlight.timeout(const Duration(seconds: 2)), isNull);
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['After'],
            groups: [
              _group('After', all: const ['a']),
            ],
            nodes: [_node('a')],
          ),
        ),
      );
      expect(await _build(worker), isNull);
      worker.close();
    },
  );

  test(
    'apply error settles in-flight build, ignores deltas, and recovers on reset',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Initial'],
            groups: [
              _group('Initial', all: const ['a']),
            ],
            nodes: [_node('a')],
          ),
        ),
      );
      expect((await _build(worker))!.map((g) => g.name), ['Initial']);

      worker.apply(const DecodedProxiesReset(_ThrowingGroupsDto()));
      final inFlight = _build(worker);
      await expectLater(
        inFlight.timeout(const Duration(seconds: 2)),
        throwsA(isA<FormatException>()),
      );

      worker.apply(
        ProxiesChanged(
          ProxyDelta(
            order: const ['Partial'],
            groups: [
              _group('Partial', all: const ['p']),
            ],
            nodes: [_node('p')],
          ),
        ),
      );
      expect(await _build(worker), isNull);

      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Recovered'],
            groups: [
              _group('Recovered', all: const ['r']),
            ],
            nodes: [_node('r')],
          ),
        ),
      );
      final recovered = await _build(worker);
      expect(recovered!.map((g) => g.name), ['Recovered']);
      expect(recovered.single.all.map((p) => p.name), ['r']);
    },
  );

  test(
    'build error after reconcile preserves dirty state for the next build',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['Members', 'Meta'],
            groups: [
              _group('Members', now: 'a', all: const ['a']),
              _group('Meta', now: 'm0', all: const ['m0', 'm1']),
            ],
            nodes: [_node('a'), _node('b'), _node('m0'), _node('m1')],
          ),
        ),
      );
      final initial = await _build(worker, sortType: ProxiesSortType.name);
      expect(initial!.getGroup('Members')!.all.map((p) => p.name), ['a']);
      expect(initial.getGroup('Meta')!.now, 'm0');

      worker.apply(
        ProxiesChanged(
          ProxyDelta(
            groups: [
              _group('Members', now: 'a', all: const ['b', 'a']),
              _group('Meta', now: 'm1', all: const ['m0', 'm1']),
            ],
          ),
        ),
      );
      await expectLater(
        _build(
          worker,
          sortType: ProxiesSortType.delay,
          delayMap: const _ThrowingDelayMap(),
        ),
        throwsA(isA<StateError>()),
      );

      final next = await _build(worker, sortType: ProxiesSortType.name);
      expect(next!.getGroup('Members')!.all.map((p) => p.name), ['a', 'b']);
      expect(next.getGroup('Meta')!.now, 'm1');
    },
  );

  test(
    'an empty order delta keeps dirty marks for a later order restoration',
    () async {
      worker.apply(
        DecodedProxiesReset(
          ProxyGroupsDto(
            order: const ['A'],
            groups: [
              _group('A', now: 'n0', all: const ['n0']),
            ],
            nodes: [_node('n0'), _node('n1')],
          ),
        ),
      );
      expect((await _build(worker))!.single.all.map((p) => p.name), ['n0']);

      worker.apply(
        ProxiesChanged(
          ProxyDelta(
            order: const [],
            groups: [
              _group('A', now: 'n1', all: const ['n0', 'n1']),
            ],
          ),
        ),
      );
      expect(await _build(worker), isNull);

      worker.apply(const ProxiesChanged(ProxyDelta(order: ['A'])));
      final restored = await _build(worker);
      expect(restored!.single.now, 'n1');
      expect(restored.single.all.map((p) => p.name), ['n0', 'n1']);
    },
  );
}
