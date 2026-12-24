import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/core/api/channels/ffi_channel.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import '../core/api/fake_concord_library.dart';

const _options = VpnOptions(
  enable: false,
  port: 7890,
  ipv6: false,
  dnsHijacking: false,
  accessControlProps: AccessControlProps(),
  allowBypass: false,
  systemProxy: false,
  bypassDomain: [],
);

class _RecordingStopListener with ServiceListener {
  var stops = 0;
  final revisions = <int>[];
  final controls = <int?>[];

  @override
  void onServiceStopped(int revision, [int? control]) {
    stops++;
    revisions.add(revision);
    controls.add(control);
  }
}

class _UsageListener with ServiceListener {
  var kept = 0;

  @override
  void onUsageKept() => kept++;
}

class _ThrowingListener with ServiceListener {
  var called = false;

  @override
  void onServiceStopped(int revision, [int? control]) {
    called = true;
    throw StateError('listener boom');
  }
}

class _MutatingListener with ServiceListener {
  final ServiceListener target;

  _MutatingListener(this.target);

  @override
  void onServiceStopped(int revision, [int? control]) {
    Service().removeListener(target);
  }
}

Future<void> sendRun() async {
  final service = Service();
  final (revision, taken) = service.claimStart();
  await taken;
  return service.start(revision);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  const channelName = '$packageName/service';
  const channel = MethodChannel(channelName);
  const codec = StandardMethodCodec();

  late List<MethodCall> calls;

  void mockChannel(Future<Object?>? Function(MethodCall call) handler) {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, (call) async {
          calls.add(call);
          return handler(call);
        });
  }

  setUpAll(() {
    Service.framesFactory = ({onSession}) =>
        FfiFrameChannel(library: FakeConcordLibrary.new, onSession: onSession);
  });

  setUp(() {
    calls = <MethodCall>[];
  });

  tearDown(() {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, null);
  });

  test('is a singleton so the platform handler is installed once', () {
    expect(Service(), same(Service()));
  });

  group('lifecycle commands', () {
    ServiceRun observed(Map<String, dynamic> actual) =>
        ServiceObservation.fromSnapshot(1, {
          'seq': 1,
          'intent': 1,
          'wanted': true,
          'paused': false,
          'settled': true,
          'run': {'generation': 1, 'serial': 1},
          'actual': actual,
        }).actual!;

    test('the observation supplies the actual options and start time', () {
      final actual = _options.copyWith(port: 7891);
      final startedAt = DateTime(2026, 1, 1, 10);
      expect(
        observed({
          'options': jsonDecode(jsonEncode(actual)),
          'startedAt': startedAt.millisecondsSinceEpoch,
        }),
        (options: actual, startedAt: startedAt),
      );
    });

    test('a run command names its claim and carries no options', () async {
      mockChannel((_) async => null);

      await sendRun();
      await Service().cancel(7);

      expect(calls.map((call) => call.method), ['claim', 'start', 'cancel']);
      expect(calls[1].arguments, calls[0].arguments);
      expect((calls[1].arguments as Map).keys, ['revision']);
      expect(calls[2].arguments, {'revision': 7});
    });

    test('Android installs the route sets sent by Flutter', () async {
      final sent = <String, Object?>{};
      mockChannel((_) async => null);
      const all = ['0.0.0.0/0', '::/0'];
      for (final (name, tun, bypass, ipv6) in [
        ('all', const Tun(), false, true),
        ('ipv4', const Tun(), false, false),
        ('excluded', const Tun(routeExcludeAddress: all), false, true),
        (
          'private',
          const Tun(routeAddress: ['10.0.0.0/8', 'fc00::/7']),
          true,
          true,
        ),
        ('ipv6', const Tun(routeExcludeAddress: ['0.0.0.0/0']), false, true),
      ]) {
        final options = _options.copyWith(
          enable: true,
          ipv6: ipv6,
          inet4Address: name == 'all' ? '10.1.2.1/24' : '',
          inet6Address: name == 'all' ? 'fd12::1/64' : '',
          routeAddress: await tun.vpnRouteAddress(bypassPrivateRoute: bypass),
        );
        await Service().syncState(
          SharedState(
            stopTip: '',
            startTip: '',
            currentProfileName: '',
            stopText: '',
            onlyStatisticsProxy: false,
            vpnOptions: options,
          ),
        );
        sent[name] = json.decode(calls.last.arguments as String)['vpnOptions'];
      }
      final fixture = File('test/fixtures/vpn_routes.json');
      if (autoUpdateGoldenFiles) {
        await fixture.writeAsString(json.encode(sent));
      }
      expect(sent, json.decode(await fixture.readAsString()));
    });

    test(
      'adopting a legacy run reports full routes instead of the requested empty set',
      () async {
        final reply = await File('test/fixtures/vpn_run.json').readAsString();
        final requested = _options.copyWith(enable: true, ipv6: true);
        final run = observed(jsonDecode(reply) as Map<String, dynamic>);
        expect(run.options.effective.routeAddress, ['0.0.0.0/0', '::/0']);
        expect(run.options.effective, isNot(requested.effective));
      },
    );

    test('a restart requires the owning claim and the observed run', () async {
      for (final accepted in [true, false]) {
        mockChannel((_) async => accepted ? 0 : null);
        final (revision, reply) = Service().restart(7, (
          generation: 8,
          serial: 9,
        ));
        expect(await reply, accepted);
        expect(calls.last.arguments, {
          'revision': revision,
          'expected': 7,
          'generation': 8,
          'serial': 9,
        });
      }
    });

    test('init and syncState fall back to an empty payload', () async {
      mockChannel((_) async => null);

      expect(await Service().init(), isEmpty);
      expect(
        await Service().syncState(
          const SharedState(
            stopTip: 'stopTip',
            startTip: 'startTip',
            currentProfileName: 'profile',
            stopText: 'stop',
            onlyStatisticsProxy: false,
          ),
        ),
        isEmpty,
      );
    });

    List<(String, Object?)> sent() => [
      for (final call in calls) (call.method, call.arguments),
    ];

    test('a recording switch is sent only once the one before is '
        'answered', () async {
      final opened = Completer<void>();
      mockChannel((call) async {
        if (call.arguments == true) {
          await opened.future;
        }
        return null;
      });

      final on = Service().setUsageRecording(true);
      final off = Service().setUsageRecording(false);
      await pumpEventQueue();

      expect(sent(), [('setUsageRecording', true)]);

      opened.complete();
      await on;
      await off;
      expect(sent(), [
        ('setUsageRecording', true),
        ('setUsageRecording', false),
      ]);
    });

    test('a switch the service could not carry out still lets the next '
        'one through', () async {
      mockChannel((call) async {
        if (call.arguments == true) {
          throw PlatformException(code: 'USAGE_SPOOL');
        }
        return null;
      });

      final on = Service().setUsageRecording(true);
      final off = Service().setUsageRecording(false);

      await expectLater(on, throwsA(isA<PlatformException>()));
      await off;
      expect(sent(), [
        ('setUsageRecording', true),
        ('setUsageRecording', false),
      ]);
    });

    test('the kept usage is listed, read and dropped by name', () async {
      mockChannel((call) async {
        return switch (call.method) {
          'listUsage' => ['1.json'],
          'readUsage' => '{"id":1}',
          _ => null,
        };
      });

      final files = await Service().listUsage();
      final batch = await Service().readUsage(files.single);
      await Service().dropUsage(files.single);
      await Service().clearUsage();

      expect(batch, '{"id":1}');
      expect(calls.map((call) => call.method), [
        'listUsage',
        'readUsage',
        'dropUsage',
        'clearUsage',
      ]);
      expect(calls[1].arguments, '1.json');
      expect(calls[2].arguments, '1.json');
    });

    test('a service with nothing kept lists nothing', () async {
      mockChannel((_) async => null);

      expect(await Service().listUsage(), isEmpty);
    });

    test('syncState sends the encoded shared state', () async {
      mockChannel((_) async => 'ok');
      const state = SharedState(
        stopTip: 'stopTip',
        startTip: 'startTip',
        currentProfileName: 'profile',
        stopText: 'stop',
        onlyStatisticsProxy: true,
      );

      expect(await Service().syncState(state), 'ok');

      final sent = json.decode(calls.single.arguments as String);
      expect(sent['currentProfileName'], 'profile');
      expect(sent['onlyStatisticsProxy'], isTrue);
    });
  });

  group('stop reports', () {
    late _RecordingStopListener listener;

    Future<void> reportStopped(Object? revision, {int? control}) async {
      await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .handlePlatformMessage(
            channelName,
            codec.encodeMethodCall(
              MethodCall('stopped', {'revision': revision, 'control': control}),
            ),
            null,
          );
    }

    int lastRevision() => (calls.last.arguments as Map)['revision'] as int;

    setUp(() {
      mockChannel((_) async => null);
      listener = _RecordingStopListener();
      Service().addListener(listener);
    });

    tearDown(() => Service().removeListener(listener));

    test('every command carries a revision newer than the last', () async {
      await sendRun();
      final first = lastRevision();
      await Service().stop().$2;

      expect(lastRevision(), greaterThan(first));
    });

    test(
      'a report for the newest command reaches the listeners with its number',
      () async {
        await sendRun();

        await reportStopped(lastRevision());

        expect(listener.revisions, [lastRevision()]);
      },
    );

    test('a stop report identifies the controlling claim', () async {
      await reportStopped(8, control: 7);
      expect(listener.revisions, [8]);
      expect(listener.controls, [7]);
    });

    test(
      'a restart carries a newer revision and its report is heard',
      () async {
        await sendRun();
        final first = lastRevision();
        await Service().restart(first, (generation: 1, serial: 1)).$2;

        expect(calls.last.method, 'restart');
        expect(lastRevision(), greaterThan(first));

        await reportStopped(lastRevision());

        expect(listener.stops, 1);
      },
    );

    test(
      'a report older than the newest command is passed on with its number',
      () async {
        await sendRun();
        final stale = lastRevision();
        await Service().stop().$2;

        await reportStopped(stale);

        expect(listener.revisions, [stale]);
      },
    );

    test('a report without a number is dropped', () async {
      await sendRun();

      await reportStopped(null);

      expect(listener.stops, 0);
    });

    test('a throwing listener does not starve the next one', () async {
      final throwing = _ThrowingListener();
      Service().removeListener(listener);
      Service().addListener(throwing);
      Service().addListener(listener);
      addTearDown(() => Service().removeListener(throwing));
      await sendRun();

      await reportStopped(lastRevision());

      expect(listener.stops, 1);
    });
  });

  test(
    'restore distinguishes an adopted run, an accepted auto start and refusal',
    () async {
      final stamp = DateTime.utc(2026, 8, 16).millisecondsSinceEpoch;
      mockChannel((_) async => stamp);
      expect(await Service().restore(autoRun: false).$2, stamp);
      mockChannel((_) async => 0);
      expect((calls.single.arguments as Map)['autoRun'], isNot(true));
      expect(await Service().restore(autoRun: true).$2, 0);
      expect((calls.last.arguments as Map)['autoRun'], isTrue);
      mockChannel((_) async => null);
      expect(await Service().restore(autoRun: false).$2, isNull);
    },
  );

  group('frames', () {
    setUp(Service.resetInstance);

    tearDown(() async {
      await Service().frames.close();
      Service.resetInstance();
    });

    test('the platform learns the session that opens and ends', () async {
      mockChannel((_) async => null);
      final frames = Service().frames;

      frames.connect();
      frames.disconnect();
      await pumpEventQueue();

      expect(calls.map((call) => call.method), ['session', 'session']);
      expect(calls.map((call) => call.arguments), [1, 0]);
    });

    test('a platform without the report does not break the session', () async {
      mockChannel((_) async => throw MissingPluginException());
      final frames = Service().frames..connect();
      await pumpEventQueue();

      expect(frames.generation, isNotNull);
    });
  });

  test('a batch the platform says it kept reaches the listeners', () async {
    final listener = _UsageListener();
    Service().addListener(listener);
    addTearDown(() => Service().removeListener(listener));

    await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .handlePlatformMessage(
          channelName,
          codec.encodeMethodCall(const MethodCall('usageKept')),
          null,
        );

    expect(listener.kept, 1);
  });

  group('listeners', () {
    test('a stop report reaches every listener', () async {
      mockChannel((_) async => null);
      final first = _RecordingStopListener();
      final second = _RecordingStopListener();
      Service().addListener(first);
      Service().addListener(second);
      addTearDown(() {
        Service().removeListener(first);
        Service().removeListener(second);
      });
      await sendRun();

      await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .handlePlatformMessage(
            channelName,
            codec.encodeMethodCall(
              MethodCall('stopped', {
                'revision': (calls.last.arguments as Map)['revision'],
              }),
            ),
            null,
          );

      expect([first.stops, second.stops], [1, 1]);
    });

    test('mutating listeners during dispatch does not throw', () async {
      mockChannel((_) async => null);
      final second = _RecordingStopListener();
      final mutating = _MutatingListener(second);
      Service().addListener(mutating);
      Service().addListener(second);
      addTearDown(() {
        Service().removeListener(mutating);
        Service().removeListener(second);
      });
      await sendRun();

      await expectLater(
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .handlePlatformMessage(
              channelName,
              codec.encodeMethodCall(
                MethodCall('stopped', {
                  'revision': (calls.last.arguments as Map)['revision'],
                }),
              ),
              null,
            ),
        completes,
      );
    });

    test('a removed listener stops receiving reports', () async {
      mockChannel((_) async => null);
      final listener = _RecordingStopListener();
      Service().addListener(listener);
      expect(Service().hasListeners, isTrue);
      Service().removeListener(listener);
      expect(Service().hasListeners, isFalse);
      await sendRun();

      await TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .handlePlatformMessage(
            channelName,
            codec.encodeMethodCall(
              MethodCall('stopped', {
                'revision': (calls.last.arguments as Map)['revision'],
              }),
            ),
            null,
          );

      expect(listener.stops, 0);
    });
  });

  group('platform handler', () {
    test('an unknown platform method is reported as unimplemented', () async {
      final unknown = await TestDefaultBinaryMessengerBinding
          .instance
          .defaultBinaryMessenger
          .handlePlatformMessage(
            channelName,
            codec.encodeMethodCall(const MethodCall('nope')),
            null,
          );
      final known = await TestDefaultBinaryMessengerBinding
          .instance
          .defaultBinaryMessenger
          .handlePlatformMessage(
            channelName,
            codec.encodeMethodCall(const MethodCall('usageKept')),
            null,
          );

      expect(
        unknown,
        isNull,
        reason:
            'the handler throws MissingPluginException, which a method channel '
            'answers with a null reply rather than an error envelope',
      );
      expect(known, isNotNull);
    });
  });
}
