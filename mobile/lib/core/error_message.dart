import 'dart:async';

import 'package:fl_clash/common/exception.dart';
import 'package:fl_clash/l10n/l10n.dart';

import 'api/errors.dart';
import 'desktop/launch_policy.dart';
import 'desktop/model.dart';
import 'network_error.dart';

String? coreLaunchBlockedMessage(
  Object error,
  AppLocalizations appLocalizations,
) {
  if (!isPolicyBlockedLaunch(error)) {
    return null;
  }
  return switch (smartAppControlStateReader()) {
    SmartAppControlState.on || SmartAppControlState.evaluation =>
      appLocalizations.coreBlockedBySmartAppControlTip,
    _ => appLocalizations.coreBlockedByPolicyTip(launchOsError(error)!),
  };
}

Object _displayError(Object error) => switch (error) {
  DesktopCoreFailure(
    cause: final cause? && (CoreMethodException() || TimeoutException()),
  ) =>
    cause,
  _ => error,
};

String userFacingErrorMessage(
  Object error,
  AppLocalizations appLocalizations,
) => _message(_displayError(error), appLocalizations);

String _message(Object error, AppLocalizations appLocalizations) {
  return networkErrorMessage(error, appLocalizations) ??
      coreLaunchBlockedMessage(error, appLocalizations) ??
      switch (error) {
        AgeSecretKeyRequiredException() =>
          appLocalizations.ageSecretKeyRequiredTip,
        ReleaseNotVerifiedException() => appLocalizations.updateNotVerified,
        SystemDownloadException() => appLocalizations.updateDownloadFailed,
        CoreMethodException(code: 'rule_set_empty') =>
          appLocalizations.ruleSetEmptyTip,
        CoreMethodException(code: 'rule_set_invalid') =>
          appLocalizations.ruleSetInvalidTip,
        CoreMethodException(isCoreUnavailable: true) =>
          appLocalizations.coreUnavailableTip,
        CoreMethodException(:final message) => message,
        TimeoutException() => appLocalizations.coreUnavailableTip,
        _ => error.toString(),
      };
}

String coreStopReason(Object error, AppLocalizations appLocalizations) {
  final cause = _displayError(error);
  final reason = _message(cause, appLocalizations);
  final code = switch (cause) {
    CoreMethodException(:final code) => code,
    TimeoutException() => 'timeout',
    _ => null,
  };
  return code == null ? reason : '$reason [$code]';
}

String coreSessionLostMessage(
  Object? cause,
  AppLocalizations appLocalizations, {
  String? code,
}) {
  final reason = switch (cause) {
    null => '',
    _ when code != null => userFacingErrorMessage(cause, appLocalizations),
    CoreMethodException(
      details: final StateError original,
      code: final category,
    ) =>
      '$original [$category]',
    _ => coreStopReason(cause, appLocalizations),
  };
  final message = reason.isEmpty
      ? appLocalizations.coreStoppedDesc
      : appLocalizations.coreStoppedWithReason(reason);
  return code == null ? message : '$message [$code]';
}
