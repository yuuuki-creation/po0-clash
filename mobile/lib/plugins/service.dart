import 'dart:async';
import 'dart:convert';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/api/channels/ffi_channel.dart';
import 'package:fl_clash/core/api/frame_channel.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// Actual options and start time published together by the native service.
typedef ServiceRun = ({VpnOptions options, DateTime startedAt});

typedef ServiceRunId = ({int generation, int serial});

final class ServiceObservation {
  ServiceObservation.fromSnapshot(this.seen, Map<String, dynamic> data)
    : seq = data['seq'] as int,
      intent = data['intent'] as int,
      wanted = data['wanted'] as bool,
      paused = data['paused'] as bool,
      settled = data['settled'] as bool,
      owner = data['owner'] as int?,
      failure = ServiceFailure.fromCode(data['failure']),
      failureMessage = data['failureMessage'] as String?,
      failedControl = data['failedControl'] as int?,
      failedOperation = data['failedOperation'] as int?,
      run = data['run'] == null
          ? null
          : (
              generation: data['run']['generation'] as int,
              serial: data['run']['serial'] as int,
            ),
      actual = data['actual'] == null
          ? null
          : _decodeRun(data['actual'] as Map<String, dynamic>) {
    if ((run == null) != (actual == null) ||
        paused && !wanted ||
        settled && wanted && !paused && run == null) {
      throw const FormatException('Inconsistent service observation');
    }
  }

  final int seq, seen, intent;
  final bool wanted, paused, settled;
  final int? owner, failedOperation, failedControl;
  final ServiceFailure? failure;
  final String? failureMessage;
  final ServiceRunId? run;
  final ServiceRun? actual;
}

ServiceRun _decodeRun(Map<String, dynamic> run) => (
  options: VpnOptions.fromJson(run['options'] as Map<String, dynamic>),
  startedAt: DateTime.fromMillisecondsSinceEpoch(run['startedAt'] as int),
);

typedef ServiceClaim = (int revision, Future<bool> taken);

abstract mixin class ServiceListener {
  /// [revision] is the command the stop answers; whether it still matters is the listener's call.
  void onServiceStopped(int revision, [int? control]) {}

  Future<bool> onServiceStart() async => false;

  void onUsageKept() {}
}

class Service {
  static Service? _instance;
  late MethodChannel methodChannel;

  @visibleForTesting
  static SessionFrameChannel Function({void Function(int session)? onSession})
  framesFactory = FfiFrameChannel.new;

  /// The frames of the Core's JSON-RPC session.
  late final SessionFrameChannel frames = framesFactory(
    onSession: _attachSession,
  );

  final ObserverList<ServiceListener> _listeners =
      ObserverList<ServiceListener>();

  int _commandRevision = 0;
  int _listener = 0;
  int minimumSeen = 0;
  void Function()? onUncertainDelivery;

  Stream<ServiceObservation> observe() {
    final id = ++_listener;
    return const EventChannel('$packageName/service/observation')
        .receiveBroadcastStream(id)
        .where((event) => event is Map && event['listener'] == id)
        .map((event) {
          final data = event as Map;
          return ServiceObservation.fromSnapshot(
            data['seen'] as int,
            json.decode(data['snapshot'] as String) as Map<String, dynamic>,
          );
        });
  }

  Future<T?> _issue<T>(
    String method,
    int revision,
    Map<String, Object> args,
  ) async {
    final previous = minimumSeen;
    minimumSeen = revision;
    try {
      return await methodChannel.invokeMethod<T>(method, args);
    } catch (_) {
      if (minimumSeen == revision) {
        minimumSeen = previous;
        onUncertainDelivery?.call();
      }
      rethrow;
    }
  }

  (int, Future<bool>) restart(int expected, ServiceRunId run) {
    final revision = ++_commandRevision;
    final answer = _issue<int>('restart', revision, {
      'revision': revision,
      'expected': expected,
      'generation': run.generation,
      'serial': run.serial,
    });
    return (revision, answer.then((value) => value != null));
  }

  @visibleForTesting
  static void resetInstance() {
    _instance = null;
  }

  factory Service() {
    _instance ??= Service._internal();
    return _instance!;
  }

  Service._internal() {
    methodChannel = const MethodChannel('$packageName/service');
    methodChannel.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'start':
          var accepted = false;
          for (final listener in List.of(_listeners)) {
            try {
              if (await listener.onServiceStart()) accepted = true;
            } catch (error) {
              commonPrint.log(
                'Android start delivery failed: $error',
                logLevel: LogLevel.error,
              );
            }
          }
          return accepted;
        case 'stopped':
          final report = call.arguments as Map<Object?, Object?>;
          final revision = report['revision'];
          if (revision is! int) {
            break;
          }
          _dispatch(
            'stop report',
            (listener) =>
                listener.onServiceStopped(revision, report['control'] as int?),
          );
          break;
        case 'usageKept':
          _dispatch('usage report', (listener) => listener.onUsageKept());
          break;
        default:
          throw MissingPluginException();
      }
    });
  }

  void _dispatch(String label, void Function(ServiceListener) deliver) {
    for (final listener in List.of(_listeners)) {
      try {
        deliver(listener);
      } catch (error) {
        commonPrint.log(
          'Unable to dispatch Android $label: $error',
          logLevel: LogLevel.error,
        );
      }
    }
  }

  (int, Future<int?>) _claim(
    String method, {
    int? expected,
    bool autoRun = false,
  }) {
    final revision = ++_commandRevision;
    final reply = _issue<int>(method, revision, {
      'revision': revision,
      'expected': ?expected,
      if (autoRun) 'autoRun': true,
    });
    return (revision, reply);
  }

  ServiceClaim _taken(String method, {int? expected}) {
    final (revision, reply) = _claim(method, expected: expected);
    return (revision, reply.then((time) => time != null));
  }

  /// Since when the run to keep has run, in ms: 0 for one yet to start, null for none.
  (int revision, Future<int?> startedAt) restore({required bool autoRun}) =>
      _claim('restore', autoRun: autoRun);

  ServiceClaim take() => _taken('take');

  ServiceClaim claimStart() => _taken('claim');

  ServiceClaim stop() => _taken('stop');

  ServiceClaim rollback(int expected) => _taken('rollback', expected: expected);

  ServiceClaim pause(int expected) => _taken('pause', expected: expected);

  ServiceClaim resume(int expected) => _taken('resume', expected: expected);

  Future<void> start(int revision) =>
      methodChannel.invokeMethod<void>('start', {'revision': revision});

  Future<void> cancel(int revision) =>
      methodChannel.invokeMethod<void>('cancel', {'revision': revision});

  Future<String> init() async {
    return await methodChannel.invokeMethod<String>('init') ?? '';
  }

  /// Tells the platform which session the engine owns, so that it ends with the engine.
  void _attachSession(int session) {
    unawaited(
      methodChannel.invokeMethod<void>('session', session).catchError((
        Object error,
      ) {
        commonPrint.log(
          'Unable to report the Core session: $error',
          logLevel: LogLevel.debug,
        );
      }),
    );
  }

  Future<String> syncState(SharedState state) async {
    return await methodChannel.invokeMethod<String>(
          'syncState',
          json.encode(state),
        ) ??
        '';
  }

  Future<void> _recordingSwitch = Future.value();

  Future<void> setUsageRecording(bool on) {
    final sent = _recordingSwitch.then(
      (_) => methodChannel.invokeMethod<void>('setUsageRecording', on),
    );
    _recordingSwitch = sent.catchError((_) {});
    return sent;
  }

  Future<void> collectUsage() =>
      methodChannel.invokeMethod<void>('collectUsage');

  Future<List<String>> listUsage() async =>
      await methodChannel.invokeListMethod<String>('listUsage') ?? const [];

  Future<String> readUsage(String file) async =>
      (await methodChannel.invokeMethod<String>('readUsage', file))!;

  Future<void> dropUsage(String file) {
    return methodChannel.invokeMethod<void>('dropUsage', file);
  }

  Future<void> clearUsage() => methodChannel.invokeMethod<void>('clearUsage');

  bool get hasListeners {
    return _listeners.isNotEmpty;
  }

  void addListener(ServiceListener listener) {
    _listeners.add(listener);
  }

  void removeListener(ServiceListener listener) {
    _listeners.remove(listener);
  }
}

Service? get service => system.isAndroid ? Service() : null;
