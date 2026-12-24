import 'dart:async';

import 'package:collection/collection.dart';
import 'package:fl_clash/core/error_message.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/ui/ui.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:package_info_plus/package_info_plus.dart';

import 'common/common.dart';
import 'enum/enum.dart';
import 'models/models.dart';

typedef AppliedInputs = (SetupState, ConfigInputs, CoreOptions);

sealed class AppliedConfig {
  const AppliedConfig();
}

final class AppliedUnknown extends AppliedConfig {
  const AppliedUnknown();
}

/// The Core refused the config, or runs the empty one a failed build left.
final class AppliedFallback extends AppliedConfig {
  const AppliedFallback();
}

typedef ApplyKey = ({
  String? digest,
  Recipe recipe,
  TailscaleInbound tailscaleInbound,
  Map<String, Object?> host,
  CoreOptions options,
});

/// The digest covers the config text only, so the rest of the key must match too.
bool canSkipApply(AppliedConfig applied, ApplyKey next) => switch (applied) {
  AppliedRunning(key: final last) =>
    next.digest != null &&
        next.digest == last.digest &&
        next.recipe == last.recipe &&
        next.tailscaleInbound == last.tailscaleInbound &&
        const DeepCollectionEquality().equals(next.host, last.host) &&
        next.options == last.options,
  _ => false,
};

final class AppliedRunning extends AppliedConfig {
  const AppliedRunning(this.key, this.built, [this.via]);

  final ApplyKey key;
  final String? via;
  final ({ConfigCounts counts, AppliedInputs inputs}) built;
}

class GlobalState {
  static GlobalState? _instance;
  GlobalKey<NavigatorState> get navigatorKey => rootNavigatorKey;
  late String appEnv;
  late PackageInfo packageInfo;
  late Measure measure;
  late ProviderContainer container;

  bool get isPre => appEnv != 'stable';

  bool get canCrashCore => canCrashCoreFor(isDebug: kDebugMode, appEnv: appEnv);

  @visibleForTesting
  static bool canCrashCoreFor({required bool isDebug, required String appEnv}) {
    return isDebug || appEnv == 'dev';
  }

  AppliedConfig appliedConfig = const AppliedUnknown();
  bool isAttach = false;

  GlobalState._internal();

  factory GlobalState() {
    _instance ??= GlobalState._internal();
    return _instance!;
  }

  ConfigCounts? get lastConfigCounts => switch (appliedConfig) {
    AppliedRunning(:final built) => built.counts,
    AppliedFallback() => noConfigCounts,
    AppliedUnknown() => null,
  };

  void addLog(Log log) {
    container.read(logsProvider.notifier).add(log);
  }

  String get ua => container
      .read(patchClashConfigProvider.select((state) => state.globalUa))
      .takeFirstValid([packageInfo.ua]);

  Future<T?> loadingRun<T>(
    FutureOr<T> Function() futureFunction, {
    String? title,
    required LoadingTag? tag,
    bool silence = false,
  }) async {
    return globalState.safeRun(
      futureFunction,
      silence: silence,
      title: title,
      onStart: () {
        if (tag != null) {
          container.read(loadingProvider(tag).notifier).start();
        }
      },
      onEnd: () {
        if (tag != null) {
          container.read(loadingProvider(tag).notifier).stop();
        }
      },
    );
  }

  /// Concurrent [loadingRun]s would let the first to finish clear [tag].
  Future<void> batchRun<T>(
    List<T> items,
    Future<void> Function(T item) task, {
    required int concurrency,
    required LoadingTag? tag,
  }) async {
    final pool = TaskPool(concurrency);
    final failures = List<UpdatingMessage?>.filled(items.length, null);
    await loadingRun(
      () => Future.wait([
        for (final (index, item) in items.indexed)
          pool.run(() async {
            try {
              await task(item);
            } catch (e) {
              final label = '#${index + 1}';
              final message = userFacingErrorMessage(
                e,
                currentAppLocalizations,
              );
              commonPrint.log(
                '$label ===> $message',
                logLevel: LogLevel.warning,
              );
              failures[index] = UpdatingMessage(label: label, message: message);
            }
          }),
      ]),
      tag: tag,
    );
    dialogs.showFailures(failures.nonNulls.toList());
  }

  Future<T?> safeRun<T>(
    FutureOr<T> Function() futureFunction, {
    String? title,
    VoidCallback? onStart,
    VoidCallback? onEnd,
    bool silence = true,
  }) async {
    try {
      onStart?.call();
      return await futureFunction();
    } catch (e, s) {
      commonPrint.log(
        title == null
            ? '${compactError(e)}, $s'
            : '$title ===> ${compactError(e)}, $s',
        logLevel: LogLevel.warning,
      );
      final message = userFacingErrorMessage(e, currentAppLocalizations);
      if (silence) {
        dialogs.showBanner(message, level: BannerLevel.error);
      } else {
        unawaited(
          dialogs.showAlert(
            title: title ?? currentAppLocalizations.tip,
            message: TextSpan(text: message),
          ),
        );
      }
      return null;
    } finally {
      onEnd?.call();
    }
  }
}

final globalState = GlobalState();
