import 'dart:io';

import 'package:drift/drift.dart';
import 'package:drift/native.dart';
import 'package:fl_clash/database/usage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:path/path.dart' show basename;

UsageSample _sample(
  DateTime slot, {
  String app = 'browser',
  String domain = 'example.com',
  String host = 'a.example.com',
  String node = 'HK',
  bool direct = false,
  int up = 1,
  int down = 2,
}) {
  return UsageSample(
    slot: slot.toUtc(),
    app: app,
    domain: domain,
    host: host,
    node: node,
    direct: direct,
    up: up,
    down: down,
  );
}

class _CountBatches extends QueryInterceptor {
  var batches = 0;

  @override
  Future<void> runBatched(
    QueryExecutor executor,
    BatchedStatements statements,
  ) {
    batches++;
    return super.runBatched(executor, statements);
  }
}

class _FailsASlice extends QueryInterceptor {
  var batches = 0;
  var failing = true;

  @override
  Future<void> runBatched(
    QueryExecutor executor,
    BatchedStatements statements,
  ) {
    if (failing && ++batches == 2) {
      throw StateError('no disk');
    }
    return super.runBatched(executor, statements);
  }
}

void main() {
  test('the proxied percent rounds a half up and is 0 for nothing', () {
    expect(const UsageSum(proxyUp: 29, directUp: 171).proxyPercent, 15);
    expect(const UsageSum(proxyUp: 1, directUp: 2).proxyPercent, 33);
    expect(const UsageSum(proxyDown: 2, directDown: 1).proxyPercent, 67);
    expect(const UsageSum().proxyPercent, 0);
  });

  late UsageDatabase database;
  final first = DateTime(2026, 3, 1, 23, 45);
  final next = DateTime(2026, 3, 2, 0, 15);

  setUp(() {
    database = UsageDatabase(NativeDatabase.memory());
  });

  tearDown(() async {
    await database.close();
  });

  test('a batch that comes again is added once', () async {
    await database.ingest(1, [_sample(first), _sample(first)]);
    await database.ingest(1, [_sample(first)]);
    await database.ingest(2, [_sample(first, direct: true, node: 'Own')]);

    expect(await database.hours(20260301), {
      23: const UsageSum(proxyUp: 2, proxyDown: 4, directUp: 1, directDown: 2),
    });
    expect(await database.ranking(UsageDimension.node, 20260301, 20260301), [
      (name: 'HK', up: 2, down: 4),
      (name: 'DIRECT', up: 1, down: 2),
    ]);
  });

  test('days and rankings follow the local day of the slot', () async {
    await database.ingest(1, [
      _sample(first, app: '', up: 50),
      _sample(first),
      _sample(next, app: 'mail', domain: 'example.org', up: 9),
    ]);

    expect((await database.days(20260301, 20260302)).keys, [
      20260301,
      20260302,
    ]);
    expect(await database.ranking(UsageDimension.app, 20260301, 20260302), [
      (name: 'mail', up: 9, down: 2),
      (name: 'browser', up: 1, down: 2),
      (name: '', up: 50, down: 2),
    ]);
    expect(
      await database.ranking(
        UsageDimension.domain,
        20260301,
        20260302,
        within: (dimension: UsageDimension.app, name: 'mail'),
        limit: 5,
      ),
      [(name: 'example.org', up: 9, down: 2)],
    );
  });

  test('an item ranks what passed through it and sums its share', () async {
    await database.ingest(1, [
      _sample(first, up: 4),
      _sample(first, app: 'mail', domain: 'example.org', node: 'JP'),
      _sample(next, app: 'mail', node: 'JP', up: 7),
      _sample(next, app: 'mail', direct: true, down: 5),
      _sample(next, app: 'mail', node: 'JP', up: 3, down: 0),
    ]);
    const mail = (dimension: UsageDimension.app, name: 'mail');
    const japan = (dimension: UsageDimension.node, name: 'JP');

    expect(
      await database.ranking(
        UsageDimension.domain,
        20260301,
        20260302,
        within: japan,
      ),
      [
        (name: 'example.com', up: 10, down: 2),
        (name: 'example.org', up: 1, down: 2),
      ],
    );
    expect(
      await database.ranking(
        UsageDimension.node,
        20260302,
        20260302,
        within: mail,
      ),
      [(name: 'JP', up: 10, down: 2), (name: 'DIRECT', up: 1, down: 5)],
    );
    expect(await database.daysOf(mail, 20260301, 20260302), {
      20260301: const UsageSum(proxyUp: 1, proxyDown: 2),
      20260302: const UsageSum(
        proxyUp: 10,
        proxyDown: 2,
        directUp: 1,
        directDown: 5,
      ),
    });
    expect(await database.daysOf(japan, 20260302, 20260302), {
      20260302: const UsageSum(proxyUp: 10, proxyDown: 2),
    });
    expect(
      await database.daysOf(
        (dimension: UsageDimension.app, name: 'none'),
        20260301,
        20260302,
      ),
      isEmpty,
    );
  });

  test('history is anything ever stored', () async {
    expect(await database.recorded(), isFalse);

    await database.ingest(1, [_sample(DateTime(2026, 3, 1, 12))]);

    expect(await database.recorded(), isTrue);
  });

  test(
    'a search keeps the names holding every term, wildcards as text',
    () async {
      await database.ingest(1, [
        _sample(first, domain: 'mail.example.com', up: 3),
        _sample(first, domain: 'Maps.example.org', up: 2),
        _sample(first, domain: 'mail_box.example.net'),
        _sample(first, domain: 'mailxbox.example.net'),
        _sample(first, domain: '100%.example.net'),
        _sample(first, domain: '1000.example.net'),
        _sample(first, domain: r'back\slash.example'),
        _sample(first, domain: 'backslash.example'),
      ]);
      Future<List<String>> search(List<String> terms) async => [
        for (final row in await database.ranking(
          UsageDimension.domain,
          20260301,
          20260301,
          terms: terms,
        ))
          row.name,
      ];

      expect(await search(['ma', 'example']), [
        'mail.example.com',
        'Maps.example.org',
        'mail_box.example.net',
        'mailxbox.example.net',
      ]);
      expect(await search(['mail', 'net']), [
        'mail_box.example.net',
        'mailxbox.example.net',
      ]);
      expect(await search(['l_b']), ['mail_box.example.net']);
      expect(await search(['0%']), ['100%.example.net']);
      expect(await search([r'k\s']), [r'back\slash.example']);
    },
  );

  test('a finished day keeps only its largest host names', () async {
    await database.ingest(1, [
      _sample(first, host: 'big.example.com', up: 100),
      _sample(first, host: 'small.example.com'),
      _sample(first, host: 'tiny.example.com', down: 1),
    ]);

    await database.foldSmallHosts(20260301, keep: 1);

    expect(await database.ranking(UsageDimension.host, 20260301, 20260301), [
      (name: 'big.example.com', up: 100, down: 2),
      (name: '', up: 2, down: 3),
    ]);
    expect(await database.ranking(UsageDimension.domain, 20260301, 20260301), [
      (name: 'example.com', up: 102, down: 5),
    ]);
  });

  test('the first batch of a new day closes the days before it', () async {
    await database.ingest(1, [
      for (var index = 0; index <= usageHostsPerDay; index++)
        _sample(first, host: 'h$index.example.com', up: index),
    ]);
    Future<int> names() async => (await database.ranking(
      UsageDimension.host,
      20260301,
      20260301,
    )).length;
    expect(await names(), usageHostsPerDay + 1);

    await database.ingest(2, [_sample(next)]);

    final hosts = await database.ranking(
      UsageDimension.host,
      20260301,
      20260301,
    );
    expect(hosts, hasLength(usageHostsPerDay + 1));
    expect(hosts.last, (name: '', up: 0, down: 2));
  });

  test('a first write that spans days closes those before its last', () async {
    await database.ingestAll([
      (
        id: 1,
        samples: [
          for (var index = 0; index <= usageHostsPerDay; index++)
            _sample(first, host: 'h$index.example.com', up: index),
        ],
      ),
      (id: 2, samples: [_sample(next)]),
    ]);

    final hosts = await database.ranking(
      UsageDimension.host,
      20260301,
      20260301,
    );
    expect(hosts.last, (name: '', up: 0, down: 2));
  });

  test(
    'a batch of many entries is stored a slice at a time, and adds up',
    () async {
      final counting = _CountBatches();
      await database.close();
      database = UsageDatabase(NativeDatabase.memory().interceptWith(counting));
      final samples = [
        for (var i = 0; i < usageIngestSlice * 3 + 1; i++)
          _sample(first, domain: 'site${i % 7}.example.com', up: 1, down: 2),
      ];

      await database.ingest(1, samples);

      expect(counting.batches, 4);
      final hours = await database.hours(20260301);
      expect(
        hours.values.fold<int>(0, (sum, hour) => sum + hour.up),
        samples.length,
      );
    },
  );

  test('a batch whose later slice fails leaves nothing, so its retry counts '
      'it once', () async {
    final failing = _FailsASlice();
    await database.close();
    database = UsageDatabase(NativeDatabase.memory().interceptWith(failing));
    final samples = [
      for (var i = 0; i < usageIngestSlice + 1; i++)
        _sample(first, host: 'h$i.example.com'),
    ];

    await expectLater(database.ingest(1, samples), throwsA(isA<StateError>()));
    expect(await database.hours(20260301), isEmpty);
    failing.failing = false;
    await database.ingest(1, samples);

    final hours = await database.hours(20260301);
    expect(
      hours.values.fold<int>(0, (sum, hour) => sum + hour.up),
      samples.length,
    );
  });

  test("the Core's own traffic counts as this app's in every read", () async {
    final flClash = basename(Platform.resolvedExecutable);
    await database.ingest(1, [
      _sample(first, app: 'concord', domain: 'dns.example', up: 10, down: 20),
      _sample(first, app: flClash, up: 1, down: 2),
      _sample(first, up: 4, down: 8),
    ]);
    final own = (dimension: UsageDimension.app, name: flClash);

    expect(await database.ranking(UsageDimension.app, 20260301, 20260301), [
      (name: flClash, up: 11, down: 22),
      (name: 'browser', up: 4, down: 8),
    ]);
    expect(await database.nameCount(UsageDimension.app, 20260301, 20260301), 2);
    expect(await database.daysOf(own, 20260301, 20260301), {
      20260301: const UsageSum(proxyUp: 11, proxyDown: 22),
    });
    expect(
      await database.ranking(
        UsageDimension.domain,
        20260301,
        20260301,
        within: own,
      ),
      [
        (name: 'dns.example', up: 10, down: 20),
        (name: 'example.com', up: 1, down: 2),
      ],
    );
    expect(
      await database.ranking(
        UsageDimension.app,
        20260301,
        20260301,
        within: (dimension: UsageDimension.node, name: 'HK'),
      ),
      [(name: flClash, up: 11, down: 22), (name: 'browser', up: 4, down: 8)],
    );
  });

  test(
    "the Core's traffic alone shows as this app under its executable",
    () async {
      await database.ingest(1, [_sample(first, app: 'concord')]);

      expect(await database.ranking(UsageDimension.app, 20260301, 20260301), [
        (name: basename(Platform.resolvedExecutable), up: 1, down: 2),
      ]);
    },
  );
}
