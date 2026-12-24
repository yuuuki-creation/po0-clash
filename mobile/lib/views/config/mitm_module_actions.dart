import 'dart:convert';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

Future<void> setMitmModuleEnabled(
  WidgetRef ref,
  MitmModule module,
  bool enabled,
) async {
  if (enabled) {
    await answerMitmModule(ref, module);
  } else {
    await ref.read(mitmModulesActionProvider.notifier).turnOff(module);
  }
}

/// The name the Core runs a cron, event or generic script line by; null for
/// any other line.
String? _taskName(MitmLineView? view) => switch (view) {
  MitmScriptView(:final name, kind: 'cron' || 'event' || 'generic') => name,
  _ => null,
};

/// Runs a cron, event or generic script line now; any other line, any while
/// decryption is off, and a task still running have none.
PopupMenuItem? mitmRunScriptItem(WidgetRef ref, MitmLineView? view) {
  final name = _taskName(view);
  if (name == null ||
      !ref.read(patchClashConfigProvider).mitm.enable ||
      ref.read(updatingKeysProvider).contains(_runKey(name))) {
    return null;
  }
  return PopupMenuItem(
    glyph: AppGlyphs.playPause(0),
    label: currentAppLocalizations.mitmRunScript,
    onPressed: () => _runScript(ref, name),
  );
}

String _runKey(String name) => 'mitm_script_$name';

class MitmTaskRunning extends ConsumerWidget {
  const MitmTaskRunning({super.key, required this.view, required this.builder});

  final MitmLineView? view;
  final Widget Function(bool running) builder;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final name = _taskName(view);
    return builder(
      name != null && ref.watch(isUpdatingProvider(_runKey(name))),
    );
  }
}

Future<void> _runScript(WidgetRef ref, String name) async {
  final updatingKeys = ref.read(updatingKeysProvider.notifier);
  final core = ref.read(coreHandlerProvider);
  final key = _runKey(name);
  final operation = updatingKeys.start(key, scope: UpdatingScope.core);
  final MitmScriptOutput? output;
  try {
    output = await globalState.safeRun(
      () => core.api.runMitmModule(name),
      title: name,
      silence: false,
    );
  } finally {
    updatingKeys.stop(key, operation);
  }
  if (output == null) {
    return;
  }
  await dialogs.showAlert(
    title: name,
    message: TextSpan(text: _runOutput(output)),
  );
}

String _runOutput(MitmScriptOutput output) {
  final parts = [
    if (output.error.isNotEmpty) output.error,
    ?_resultText(output.result),
    ...output.logs,
  ];
  return parts.isEmpty
      ? currentAppLocalizations.mitmScriptNoOutput
      : parts.join('\n');
}

/// A panel script's title and content, or the value as the script gave it.
String? _resultText(String result) {
  if (result.isEmpty) {
    return null;
  }
  final Object? value;
  try {
    value = jsonDecode(result);
  } on FormatException {
    return result;
  }
  return switch (value) {
    null || '' => null,
    final String text => text,
    {'title': final Object title} => [
      title,
      if ((value as Map)['content'] case final Object content) content,
    ].join('\n'),
    final Map map when map.isEmpty => null,
    _ => result,
  };
}

Future<void> updateMitmModule(WidgetRef ref, MitmModule module) async {
  final action = ref.read(mitmModulesActionProvider.notifier);
  final updated = await globalState.safeRun(
    () => action.updateModule(module),
    title: module.name,
    silence: false,
  );
  if (ref.context.mounted) {
    await offerMitmModule(ref, updated);
  }
}

Future<void> editMitmModuleUrl(WidgetRef ref, MitmModule module) async {
  final appLocalizations = currentAppLocalizations;
  final action = ref.read(mitmModulesActionProvider.notifier);
  final url = await dialogs.showUrlInput(
    title: appLocalizations.url,
    value: module.url ?? '',
  );
  if (url == null || url == module.url || !ref.context.mounted) {
    return;
  }
  final modules = ref.read(mitmModulesProvider).value ?? const [];
  if (modules.any((other) => other.id != module.id && other.url == url)) {
    dialogs.showBanner(appLocalizations.existsTip(appLocalizations.mitmModule));
    return;
  }
  final updated = await globalState.safeRun(
    () => action.changeUrl(module, url),
    title: module.name,
    silence: false,
  );
  if (ref.context.mounted) {
    await offerMitmModule(ref, updated);
  }
}
