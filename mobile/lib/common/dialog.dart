import 'dart:async';

import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/ui/ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:url_launcher/url_launcher.dart';

import 'app_localizations.dart';
import 'context.dart';
import 'input_limits.dart';
import 'print.dart';
import 'string.dart';

class Dialogs {
  Dialogs._();

  // Focus sits in the route the user acts in, so an alert raised from a form
  // sheet, or a page pushed inside one, opens over it, beside the navigation
  // as the sheet sits.
  BuildContext get _context {
    var context = FocusManager.instance.primaryFocus?.context;
    while (context != null) {
      final route = ModalRoute.of(context);
      if (route is AlertHostRoute) {
        final host = route.navigator;
        if (host != null && host.mounted) {
          return host.context;
        }
        break;
      }
      context = route?.navigator?.context;
    }
    return rootNavigatorKey.currentContext!;
  }

  Future<T?> showCommonDialog<T>({
    required Widget child,
    BuildContext? context,
    bool? dismissible,
  }) async {
    return showFloatingDialog<T>(
      context: context ?? _context,
      child: child,
      dismissible: dismissible ?? true,
    );
  }

  Future<bool?> showMessage({
    required InlineSpan message,
    BuildContext? context,
    String? title,
    String? confirmText,
    String? cancelText,
    bool? dismissible,
    bool destructive = false,
    bool autofocusConfirm = false,
  }) {
    return _showMessage(
      message: message,
      context: context,
      title: title,
      confirmText: confirmText,
      cancelText: cancelText,
      dismissible: dismissible,
      destructive: destructive,
      autofocusConfirm: autofocusConfirm,
      cancelable: true,
    );
  }

  /// Asked on leaving with unsaved changes: true saves, false leaves without
  /// saving, and null, the alert dismissed, stays.
  Future<bool?> showSaveChanges({String? title}) {
    return showMessage(
      title: title,
      message: TextSpan(text: currentAppLocalizations.saveChanges),
    );
  }

  /// A message with nothing to decide, acknowledged with a single button.
  Future<void> showAlert({
    required InlineSpan message,
    String? title,
    bool? dismissible,
  }) {
    return _showMessage(
      message: message,
      title: title,
      dismissible: dismissible,
      cancelable: false,
    );
  }

  Future<bool?> _showMessage({
    required InlineSpan message,
    required bool cancelable,
    BuildContext? context,
    String? title,
    String? confirmText,
    String? cancelText,
    bool? dismissible,
    bool destructive = false,
    bool autofocusConfirm = false,
  }) async {
    return showCommonDialog<bool>(
      context: context,
      dismissible: dismissible,
      child: Builder(
        builder: (context) {
          final appLocalizations = context.appLocalizations;
          final confirm = Text(confirmText ?? appLocalizations.confirm);
          return AlertDialog(
            title: title ?? appLocalizations.tip,
            destructive: destructive,
            actions: [
              if (cancelable)
                TextButton(
                  onPressed: () {
                    Navigator.of(context).pop(false);
                  },
                  child: Text(cancelText ?? appLocalizations.cancel),
                ),
              TextButton(
                onPressed: () {
                  Navigator.of(context).pop(true);
                },
                child:
                    autofocusConfirm && RemoteFocusAdapter.isEnabledOf(context)
                    ? _RemoteAutofocus(child: confirm)
                    : confirm,
              ),
            ],
            child: SelectableText.rich(
              TextSpan(children: [message]),
              style: const TextStyle(overflow: TextOverflow.visible),
            ),
          );
        },
      ),
    );
  }

  Future<void> showFailureDetails(List<UpdatingMessage> failures) {
    return showNestedSheet(
      _context,
      builder: (_) => _FailureDetailsSheet(failures: failures),
    );
  }

  Future<void> showQrCode({
    required String title,
    required String data,
    String? message,
  }) {
    return showCommonDialog<void>(
      child: Builder(
        builder: (context) => AlertDialog(
          title: title,
          actions: [
            TextButton(
              onPressed: () => Navigator.of(context).pop(),
              child: Text(context.appLocalizations.close),
            ),
          ],
          child: Column(
            mainAxisSize: MainAxisSize.min,
            spacing: 16,
            children: [
              if (QrCodeView.fits(data)) ...[
                QrCodeView(data: data),
                if (message != null) Text(message, textAlign: TextAlign.center),
              ] else
                Text(
                  context.appLocalizations.qrcodeTooLongTip,
                  textAlign: TextAlign.center,
                ),
            ],
          ),
        ),
      ),
    );
  }

  Future<String?> showUrlInput({
    required String title,
    String value = '',
    bool Function(String value)? accepts,
  }) {
    final appLocalizations = currentAppLocalizations;
    return showCommonDialog<String>(
      child: InputDialog(
        title: title,
        value: value,
        labelText: appLocalizations.url,
        keyboardType: TextInputType.url,
        inputFormatters: TextInputLimits.limit(TextInputLimits.url),
        validator: (value) {
          if (value == null || value.isEmpty) {
            return appLocalizations.emptyTip(appLocalizations.value);
          }
          if (!(accepts?.call(value) ?? value.isUrl)) {
            return appLocalizations.urlTip(appLocalizations.value);
          }
          return null;
        },
      ),
    );
  }

  Future<String?> showPasswordInput({required String title}) {
    return showCommonDialog<String>(
      child: InputDialog(
        title: title,
        value: '',
        labelText: currentAppLocalizations.password,
        obscureText: true,
      ),
    );
  }

  Future<String?> showAgeSecretKeyInput() {
    final appLocalizations = currentAppLocalizations;
    return showCommonDialog<String>(
      child: InputDialog(
        title: appLocalizations.ageEncryptedProfile,
        value: '',
        labelText: appLocalizations.ageSecretKey,
        obscureText: true,
        validator: (value) => value == null || value.trim().isEmpty
            ? appLocalizations.emptyTip(appLocalizations.ageSecretKey)
            : null,
      ),
    );
  }

  void showBanner(
    String text, {
    BannerLevel level = BannerLevel.info,
    VoidCallback? onTap,
  }) {
    if (text.isEmpty) {
      return;
    }
    commonPrint.log('banner: $text');
    final context = rootNavigatorKey.currentContext;
    if (context == null) {
      return;
    }
    BannerHost.maybeOf(context)?.show(text, level: level, onTap: onTap);
  }

  Future<void> copy(String text) async {
    await Clipboard.setData(ClipboardData(text: text));
    showBanner(currentAppLocalizations.copySuccess);
  }

  void showFailures(List<UpdatingMessage> failures) {
    final appLocalizations = currentAppLocalizations;
    switch (failures) {
      case []:
        return;
      case [final failure]:
        showBanner(
          appLocalizations.failedItem(failure.label, failure.message),
          level: BannerLevel.error,
        );
      default:
        showBanner(
          appLocalizations.failedCount(failures.length),
          level: BannerLevel.error,
          onTap: () {
            unawaited(showFailureDetails(failures));
          },
        );
    }
  }

  void showMixedPortReset(Object value, int port) {
    commonPrint.log(
      'mixed-port $value reset to $port',
      logLevel: LogLevel.warning,
    );
    showBanner(
      currentAppLocalizations.mixedPortReset(value, port),
      level: BannerLevel.warning,
    );
  }

  Future<void> openUrl(String url) async {
    final res = await showMessage(
      message: TextSpan(text: url),
      title: currentAppLocalizations.externalLink,
      confirmText: currentAppLocalizations.go,
    );
    if (res != true) {
      return;
    }
    unawaited(launchUrl(Uri.parse(url)));
  }
}

// TextButton takes no autofocus; the node above its label is the button's own.
class _RemoteAutofocus extends StatefulWidget {
  final Widget child;

  const _RemoteAutofocus({required this.child});

  @override
  State<_RemoteAutofocus> createState() => _RemoteAutofocusState();
}

class _RemoteAutofocusState extends State<_RemoteAutofocus> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      Focus.of(context, createDependency: false).requestFocus();
    });
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

class _FailureDetailsSheet extends StatelessWidget {
  final List<UpdatingMessage> failures;

  const _FailureDetailsSheet({required this.failures});

  @override
  Widget build(BuildContext context) {
    final labelsByMessage = <String, List<String>>{};
    for (final failure in failures) {
      (labelsByMessage[failure.message] ??= []).add(failure.label);
    }
    final groups = labelsByMessage.entries.toList();
    return Scaffold(
      title: context.appLocalizations.errorDetails,
      body: SelectionArea(
        child: SectionsView.builder(
          bottom: 20,
          itemCount: groups.length,
          itemBuilder: (_, index) {
            final MapEntry(key: message, value: labels) = groups[index];
            return generateSection(
              items: [
                for (final label in labels)
                  DecorationListItem(
                    title: TooltipText(
                      text: Text(
                        label,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                  ),
              ],
              footer: message,
              last: index == groups.length - 1,
            );
          },
        ),
      ),
    );
  }
}

final dialogs = Dialogs._();
