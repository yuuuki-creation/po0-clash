import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:dio/dio.dart';
import 'package:fl_clash/common/ip_quality.dart';
import 'package:fl_clash/common/request.dart';
import 'package:fl_clash/database/database.dart' as db;
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/ip_quality.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:riverpod/riverpod.dart';

import '../helpers/database.dart';

const _ip = '203.0.113.9';
const _cooldown = Duration(minutes: 7);
const _maxAge = Duration(days: 30);

bool _isCooldown(Duration duration) => duration == _cooldown;
bool _isExpiry(Duration duration) =>
    duration > _maxAge - const Duration(days: 1);

class _HeldTimer implements Timer {
  _HeldTimer(this.duration, this._callback);

  final Duration duration;
  void Function()? _callback;

  void fire() {
    final callback = _callback!;
    _callback = null;
    callback();
  }

  @override
  void cancel() => _callback = null;

  @override
  bool get isActive => _callback != null;

  @override
  int get tick => 0;
}

class _Adapter implements HttpClientAdapter {
  _Adapter({required this.succeed});

  final bool succeed;
  int requests = 0;

  @override
  Future<ResponseBody> fetch(
    RequestOptions options,
    Stream<Uint8List>? requestStream,
    Future<void>? cancelFuture,
  ) async {
    requests++;
    if (succeed && options.uri.host == 'iplocate.io') {
      return ResponseBody.fromString(
        jsonEncode({
          'asn': {'asn': 'AS64500', 'type': 'isp'},
        }),
        200,
      );
    }
    return ResponseBody.fromString('', 503);
  }

  @override
  void close({bool force = false}) {}
}

const _saved = IpQuality(
  ip: _ip,
  type: IpType.hosting,
  reports: [IpSourceReport(source: IpQualitySource.proxyCheck)],
);

void main() {
  late HttpClientAdapter originalAdapter;
  late db.Database testDatabase;

  setUp(() {
    originalAdapter = request.dio.httpClientAdapter;
    testDatabase = useTestDatabase();
  });

  tearDown(() {
    request.dio.httpClientAdapter = originalAdapter;
  });

  Future<void> seed(Duration age) => testDatabase.ipQualities.put(
    db.IpQualitiesCompanion.insert(
      ip: _ip,
      quality: _saved,
      checkedAt: DateTime.now().subtract(age),
    ),
  );

  ProviderContainer build(_Adapter adapter, {Duration? maxAge}) {
    request.dio.httpClientAdapter = adapter;
    final container = ProviderContainer(
      overrides: [
        ipQualityFailureCooldownProvider.overrideWithValue(_cooldown),
        if (maxAge != null) ipQualityMaxAgeProvider.overrideWithValue(maxAge),
      ],
    );
    addTearDown(container.dispose);
    return container;
  }

  final provider = ipQualityProvider(_ip);

  (ProviderSubscription<AsyncValue<IpQuality>>, List<_HeldTimer>) listenHolding(
    ProviderContainer container,
    bool Function(Duration) holds,
  ) {
    final held = <_HeldTimer>[];
    final subscription = runZoned(
      () => container.listen(provider, (_, _) {}),
      zoneSpecification: ZoneSpecification(
        createTimer: (self, parent, zone, duration, callback) {
          if (!holds(duration)) {
            return parent.createTimer(zone, duration, callback);
          }
          final timer = _HeldTimer(duration, zone.bindCallback(callback));
          held.add(timer);
          return timer;
        },
      ),
    );
    return (subscription, held);
  }

  test('keeps a result after the last listener leaves', () async {
    final adapter = _Adapter(succeed: true);
    final container = build(adapter);
    final subscription = container.listen(provider, (_, _) {});
    final quality = await container.read(provider.future);
    expect(quality.type, IpType.residential);
    final sent = adapter.requests;

    subscription.close();
    await pumpEventQueue();
    container.listen(provider, (_, _) {});

    expect(container.read(provider).value, quality);
    expect(adapter.requests, sent);
  });

  test('keeps a failed lookup through the cooldown', () async {
    final adapter = _Adapter(succeed: false);
    final container = build(adapter);
    final (subscription, cooldowns) = listenHolding(container, _isCooldown);
    await expectLater(
      container.read(provider.future),
      throwsA(isA<IpQualityLookupException>()),
    );
    final sent = adapter.requests;
    expect(cooldowns.single.isActive, isTrue);

    await pumpEventQueue();
    expect(adapter.requests, sent);

    subscription.close();
    await pumpEventQueue();
    container.listen(provider, (_, _) {});
    await expectLater(
      container.read(provider.future),
      throwsA(isA<IpQualityLookupException>()),
    );
    expect(adapter.requests, sent);
    expect(cooldowns.single.isActive, isTrue);
  });

  test('asks again once the cooldown has passed', () async {
    final adapter = _Adapter(succeed: false);
    final container = build(adapter);
    final (subscription, cooldowns) = listenHolding(container, _isCooldown);
    await expectLater(
      container.read(provider.future),
      throwsA(isA<IpQualityLookupException>()),
    );
    final sent = adapter.requests;

    subscription.close();
    cooldowns.single.fire();
    await pumpEventQueue();
    container.listen(provider, (_, _) {});
    await expectLater(
      container.read(provider.future),
      throwsA(isA<IpQualityLookupException>()),
    );
    expect(adapter.requests, sent * 2);
  });

  test('queries again once invalidated', () async {
    final adapter = _Adapter(succeed: true);
    final container = build(adapter);
    container.listen(provider, (_, _) {});
    await container.read(provider.future);
    final sent = adapter.requests;

    container.invalidate(provider);
    await container.read(provider.future);

    expect(adapter.requests, sent * 2);
  });

  test('answers from a record an earlier run saved', () async {
    await seed(const Duration(days: 1));
    final adapter = _Adapter(succeed: true);
    final container = build(adapter);
    container.listen(provider, (_, _) {});

    expect(await container.read(provider.future), _saved);
    expect(adapter.requests, 0);
  });

  test('asks again over a record an older build saved', () async {
    await seed(const Duration(days: 1));
    await testDatabase.customStatement('UPDATE ip_qualities SET quality = ?', [
      jsonEncode({'ip': _ip, 'source': 'proxyCheck', 'type': 'hosting'}),
    ]);
    final adapter = _Adapter(succeed: true);
    final container = build(adapter);
    container.listen(provider, (_, _) {});

    expect((await container.read(provider.future)).type, IpType.residential);
    expect(adapter.requests, greaterThan(0));
  });

  test('saves a lookup for the next run', () async {
    final adapter = _Adapter(succeed: true);
    final container = build(adapter);
    container.listen(provider, (_, _) {});
    final quality = await container.read(provider.future);

    final saved = await testDatabase.ipQualitiesDao.fresh(
      _ip,
      const Duration(days: 3),
    );
    expect(saved?.quality, quality);
  });

  test('asks again once a saved record has expired', () async {
    await seed(const Duration(days: 4));
    final adapter = _Adapter(succeed: true);
    final container = build(adapter);
    container.listen(provider, (_, _) {});

    expect((await container.read(provider.future)).type, IpType.residential);
    expect(adapter.requests, greaterThan(0));
  });

  test('skips a saved record once invalidated', () async {
    await seed(const Duration(days: 1));
    final adapter = _Adapter(succeed: true);
    final container = build(adapter);
    container.listen(provider, (_, _) {});
    await container.read(provider.future);

    container.invalidate(provider);

    expect((await container.read(provider.future)).type, IpType.residential);
    expect(adapter.requests, greaterThan(0));
  });

  test('asks again when a shown result expires', () async {
    final adapter = _Adapter(succeed: true);
    final container = build(adapter, maxAge: _maxAge);
    final started = DateTime.now();
    final (_, expiries) = listenHolding(container, _isExpiry);
    await container.read(provider.future);
    final armedWithin = DateTime.now().difference(started);
    final sent = adapter.requests;
    expect(expiries.single.duration, lessThanOrEqualTo(_maxAge));
    expect(
      expiries.single.duration,
      greaterThanOrEqualTo(_maxAge - armedWithin),
    );

    await pumpEventQueue();
    expect(adapter.requests, sent);

    expiries.single.fire();
    await container.read(provider.future);

    expect(adapter.requests, greaterThan(sent));
  });
}
