import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/mitm_network.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/pages/editor.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:path/path.dart' show join;

String mitmNetworkChangeTitle(
  AppLocalizations appLocalizations,
  MitmNetworkChange change,
) => switch (change.key) {
  MitmNetworkKey.nameserver => 'Nameserver',
  MitmNetworkKey.defaultNameserver => 'Default Nameserver',
  MitmNetworkKey.fakeIpFilter => appLocalizations.fakeipFilter,
  MitmNetworkKey.nameserverPolicy => 'Nameserver Policy',
  MitmNetworkKey.hosts => 'Hosts',
  MitmNetworkKey.routeAddress => appLocalizations.routeAddress,
  MitmNetworkKey.routeExcludeAddress => appLocalizations.routeExcludeAddress,
  MitmNetworkKey.bypassDomain => appLocalizations.bypassDomain,
};

String mitmNetworkChangeValue(
  AppLocalizations appLocalizations,
  MitmNetworkChange change,
) {
  if (change.entry case final entry?) {
    return '$entry → ${change.values.join(', ')}';
  }
  final edit = change.edit;
  if (edit == null) {
    return appLocalizations.mitmChangeAppend(change.values.join(', '));
  }
  if (edit.replace) {
    return appLocalizations.mitmChangeReplace(edit.values.join(', '));
  }
  return [
    if (edit.before.isNotEmpty)
      appLocalizations.mitmChangeInsert(edit.before.join(', ')),
    if (edit.after.isNotEmpty)
      appLocalizations.mitmChangeAppend(edit.after.join(', ')),
  ].join('\n');
}

/// Returns false if dismissed or if the reviewed source is no longer current.
Future<bool> answerMitmModule(WidgetRef ref, MitmModule module) async {
  final action = ref.read(mitmModulesActionProvider.notifier);
  final overrides = ref.read(
    profileOverridesProvider(ref.read(currentProfileIdProvider)),
  );
  final config = ref.read(patchClashConfigProvider);
  final content = ref.listenManual(
    mitmModuleContentProvider(module.id).future,
    (_, _) {},
  );
  MitmModuleDetails? read;
  try {
    read = await content.read();
  } catch (_) {
    read = null;
  } finally {
    content.close();
  }
  final scripts = read?.read.declaredScripts.isNotEmpty ?? module.scripts > 0;
  final asksConsent = read?.read.asksConsent ?? true;
  if (!asksConsent && !scripts) {
    return await action.turnOnWithoutPrompt(module) != null;
  }
  final changes = read?.network.changes ?? const <MitmNetworkChange>[];
  final unverified =
      read?.hostsOf(MitmList.skipVerifyHostname) ?? const <String>[];
  final sources = read?.clientSources ?? const <String>[];
  final appLocalizations = currentAppLocalizations;
  String line(MitmNetworkChange change) {
    final title = mitmNetworkChangeTitle(appLocalizations, change);
    final value = mitmNetworkChangeValue(appLocalizations, change);
    return [
      '• $title: $value',
      if (mitmChangeOverridesUser(
        change,
        overrides: overrides,
        hosts: config.hosts,
        androidExclusions: system.isAndroid
            ? config.tun.routeExcludeAddress
            : null,
      ))
        '  ${appLocalizations.mitmChangeOverridesYours}',
    ].join('\n');
  }

  final agreed = await dialogs.showMessage(
    title: asksConsent
        ? appLocalizations.mitmModuleRiskTitle
        : appLocalizations.mitmScriptRiskTitle,
    message: TextSpan(
      children: [
        if (unverified.isNotEmpty)
          TextSpan(
            text:
                '${appLocalizations.mitmSkipVerifyRisk(unverified.join(', '))}'
                '\n\n',
            style: AppTextStyle.emphasis,
          ),
        TextSpan(
          text: [
            if (read == null) appLocalizations.mitmModuleUnreadableRisk,
            if (scripts) appLocalizations.mitmScriptRisk,
            if (sources.isNotEmpty)
              appLocalizations.mitmClientSourceRisk(sources.join(', ')),
            if (changes.isNotEmpty)
              [
                appLocalizations.mitmNetworkRisk,
                for (final change in changes) line(change),
              ].join('\n'),
          ].join('\n\n'),
        ),
      ],
    ),
    confirmText: appLocalizations.turnOn,
  );
  if (agreed == null) {
    return false;
  }
  return action.recordConsent(module, agreed: agreed);
}

Future<void> offerMitmModule(WidgetRef ref, MitmModule? module) async {
  if (module != null && module.awaitsConsent) {
    await answerMitmModule(ref, module);
  }
}

String _moduleTemplate(String name) =>
    '#!name=$name\n#!desc=\n\n[URL Rewrite]\n\n[MITM]\nhostname = %APPEND%\n';

/// Opens [module], or a new one, with [edit] applied as a change to save;
/// [attachments] join the module once it is saved.
Future<void> openMitmModuleEditor(
  BuildContext context,
  WidgetRef ref, {
  MitmModule? module,
  String Function(String text)? edit,
  Map<String, List<int>> attachments = const {},
}) async {
  final appLocalizations = context.appLocalizations;
  final action = ref.read(mitmModulesActionProvider.notifier);
  final path = module == null
      ? null
      : join(await appPath.mitmModulesDirPath, module.fileName);
  Future<EditorSaved?> save(String _, EditorContent content) async {
    final text = await content.readText();
    final saved = await globalState.loadingRun(() async {
      final saved = module == null
          ? await action.create(text)
          : await action.edit(module, text);
      if (saved == null) return null;
      for (final MapEntry(key: name, value: bytes) in attachments.entries) {
        await action.attach(saved, name, bytes);
      }
      return saved;
    }, tag: LoadingTag.mitm);
    return saved == null ? null : EditorSaved(saved);
  }

  if (!context.mounted) {
    return;
  }
  final saved = await BaseNavigator.push<MitmModule>(
    context,
    EditorPage(
      title: module?.name ?? appLocalizations.mitmNewModule,
      language: Language.ini,
      load: () async => path == null
          ? CodeForgeDocument.fromText(
              _moduleTemplate(appLocalizations.mitmModule),
            )
          : openEditorFile(path),
      edit: edit,
      onSave: save,
    ),
  );
  if (saved != null && ref.context.mounted) {
    await offerMitmModule(ref, saved);
  }
}
