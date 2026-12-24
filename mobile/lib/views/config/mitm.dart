import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/views/config/mitm_hosts.dart';
import 'package:fl_clash/views/config/mitm_certificate.dart';
import 'package:fl_clash/views/config/mitm_modules.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

void _updateMitm(WidgetRef ref, Mitm Function(Mitm) update) {
  ref
      .read(patchClashConfigProvider.notifier)
      .update((state) => state.copyWith(mitm: update(state.mitm)));
}

ConfigWriter<T> _mitmWriter<T>(Mitm Function(Mitm, T) update) {
  return (ref, value) => _updateMitm(ref, (state) => update(state, value));
}

class MitmOptionsView extends StatelessWidget {
  const MitmOptionsView({super.key});

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      title: context.appLocalizations.options,
      body: SectionsView(
        children: [
          generateSection(
            items: [
              ConfigToggleItem(
                title: (l) => l.skipServerCertVerify,
                selector: patchClashConfigProvider.select(
                  (state) => state.mitm.skipServerCertVerify,
                ),
                onChanged: _mitmWriter(
                  (state, value) => state.copyWith(skipServerCertVerify: value),
                ),
              ),
              ConfigToggleItem(
                title: (l) => l.blockQuic,
                selector: patchClashConfigProvider.select(
                  (state) => state.mitm.autoQuicBlock,
                ),
                onChanged: _mitmWriter(
                  (state, value) => state.copyWith(autoQuicBlock: value),
                ),
              ),
              ConfigToggleItem(
                title: (l) => l.http2,
                selector: patchClashConfigProvider.select(
                  (state) => state.mitm.h2,
                ),
                onChanged: _mitmWriter(
                  (state, value) => state.copyWith(h2: value),
                ),
              ),
              ConfigToggleItem(
                title: (l) => l.decryptUntrusted,
                selector: patchClashConfigProvider.select(
                  (state) => state.mitm.decryptUntrusted,
                ),
                onChanged: _mitmWriter(
                  (state, value) => state.copyWith(decryptUntrusted: value),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class MitmSection extends StatelessWidget {
  const MitmSection({super.key});

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final isAndroid = system.isAndroid;
    return generateSection(
      title: appLocalizations.mitm,
      footer: isAndroid ? appLocalizations.mitmAndroidRootDesc : null,
      items: [
        const MitmEnableItem(),
        MitmCertificateItem(isAndroid: isAndroid),
        const MitmModulesItem(),
        const MitmHostnameItem(),
        ListItem.open(
          title: Text(appLocalizations.options),
          leading: const GlyphIcon(AppGlyphs.sliders),
          widget: const MitmOptionsView(),
        ),
      ],
    );
  }
}

class MitmEnableItem extends ConsumerWidget {
  const MitmEnableItem({super.key});

  Future<void> _handleChanged(
    BuildContext context,
    WidgetRef ref,
    bool value,
  ) async {
    final config = ref.read(patchClashConfigProvider.notifier);
    if (value) {
      final appLocalizations = context.appLocalizations;
      final ca = ref.read(mitmCaProvider.notifier);
      final res = await dialogs.showMessage(
        title: appLocalizations.httpsDecryption,
        message: TextSpan(text: appLocalizations.mitmEnableTip),
      );
      if (res != true) {
        return;
      }
      if (!await ensureMitmCertificate(
        ca,
        appLocalizations.generateCertificate,
      )) {
        return;
      }
    }
    config.update(
      (state) => state.copyWith(mitm: state.mitm.copyWith(enable: value)),
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final enable = ref.watch(
      patchClashConfigProvider.select((state) => state.mitm.enable),
    );
    return ListItem.toggle(
      leading: const GlyphIcon(AppGlyphs.lockOpen),
      title: Text(context.appLocalizations.httpsDecryption),
      value: enable,
      onChanged: (value) => _handleChanged(context, ref, value),
    );
  }
}

class MitmHostnameItem extends ConsumerWidget {
  const MitmHostnameItem({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final count = ref.watch(
      patchClashConfigProvider.select((state) => state.mitm.hostname.length),
    );
    final invalid = ref.watch(mitmHostnameIssuesProvider).value?.length ?? 0;
    return ListItem.open(
      leading: const GlyphIcon(AppGlyphs.target),
      title: Text(appLocalizations.hostname),
      subtitle: Text(switch ((count, invalid)) {
        (0, _) => appLocalizations.none,
        (_, 0) => appLocalizations.itemsCount(count),
        _ => appLocalizations.invalidOfCount(invalid, count),
      }),
      widget: const _MitmHostnameView(),
    );
  }
}

class _MitmHostnameView extends ConsumerWidget {
  const _MitmHostnameView();

  List<String> _linesOf(WidgetRef ref) =>
      ref.read(patchClashConfigProvider).mitm.hostname;

  void _save(WidgetRef ref, List<String> lines) {
    _updateMitm(ref, (state) => state.copyWith(hostname: lines));
  }

  /// Each enabled module's hosts, read whether or not MITM is on; null while
  /// one of them is still being read.
  List<Widget>? _moduleSections(
    WidgetRef ref,
    AppLocalizations appLocalizations,
    SearchQuery query,
  ) {
    final modules = [
      for (final module
          in ref.watch(mitmModulesProvider).value ?? const <MitmModule>[])
        if (module.enabled)
          (module, ref.watch(mitmModuleContentProvider(module.id))),
    ];
    if (modules.any((module) => module.$2.isLoading && !module.$2.hasValue)) {
      return null;
    }
    final sections = <Widget>[];
    for (final (module, content) in modules) {
      final section = _moduleSection(module, content, appLocalizations, query);
      if (section != null) {
        sections.add(section);
      }
    }
    return sections;
  }

  Widget? _moduleSection(
    MitmModule module,
    AsyncValue<MitmModuleDetails?> content,
    AppLocalizations appLocalizations,
    SearchQuery query,
  ) {
    if (!content.hasValue) {
      return switch (content.error) {
        final error? when query.isEmpty => generateSliverSection(
          title: module.name,
          items: [error],
          itemBuilder: MitmUnreadHostsItem.new,
        ),
        _ => null,
      };
    }
    final details = content.value;
    final rows = details?.hostRows ?? const <MitmHostRow>[];
    final List<MitmHostRow> matches;
    if (query.isEmpty || details == null) {
      matches = rows;
    } else {
      final texts = details.hostSearchTexts(appLocalizations.mitmExcluded);
      matches = [
        for (var i = 0; i < rows.length; i++)
          if (query.matchesText(texts[i])) rows[i],
      ];
    }
    return matches.isEmpty
        ? null
        : generateSliverSection(
            title: module.name,
            items: matches,
            addAutomaticKeepAlives: false,
            itemBuilder: (row) => MemoBuilder(
              inputs: [row, module.name],
              builder: (_) => MitmHostRowItem(row, title: module.name),
            ),
          );
  }

  Future<void> _handleAddOrUpdate(
    BuildContext context,
    WidgetRef ref, [
    String? line,
  ]) async {
    final res = await showListEntryDialog(
      context,
      entries: _linesOf(ref),
      entry: line,
      valueLabel: context.appLocalizations.hostname,
    );
    if (res == null || !context.mounted) {
      return;
    }
    final current = _linesOf(ref);
    _save(
      ref,
      line == null
          ? [...current, res]
          : [for (final item in current) item == line ? res : item],
    );
  }

  Future<void> _handleQuickEdit(BuildContext context, WidgetRef ref) {
    return showListQuickEdit(
      context,
      title: context.appLocalizations.hostname,
      items: _linesOf(ref),
      onChanged: (lines) => _save(ref, lines),
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final title = context.appLocalizations.hostname;
    final issues = ref.watch(mitmHostnameIssuesProvider).value ?? const {};
    final errorStyle = TextStyle(color: context.colorScheme.error);
    return ListEditorPage<String, String>(
      title: title,
      idOf: (line) => line,
      itemsOf: (ref) => ref.watch(
        patchClashConfigProvider.select((state) => state.mitm.hostname),
      ),
      itemBuilder:
          (context, ref, line, index, isEditing, isSelected, onToggleSelected) {
            final issue = issues[line];
            return SelectedDecorationListItem(
              title: Text(line, style: const TextStyle().toJetBrainsMono),
              subtitle: issue == null ? null : Text(issue, style: errorStyle),
              invalid: issue != null,
              isEditing: isEditing,
              isSelected: isSelected,
              onSelected: onToggleSelected,
              onPressed: () => _handleAddOrUpdate(context, ref, line),
            );
          },
      onReorder: (oldIndex, newIndex) =>
          _save(ref, _linesOf(ref).copyAndReorder(oldIndex, newIndex)),
      onAdd: () => _handleAddOrUpdate(context, ref),
      onQuickEdit: () => _handleQuickEdit(context, ref),
      onDelete: (lines) => _save(ref, [
        for (final line in _linesOf(ref))
          if (!lines.contains(line)) line,
      ]),
      searchFieldsOf: (line) => [line],
      itemsTitle: context.appLocalizations.custom,
      sectionsOf: (ref, query) =>
          _moduleSections(ref, context.appLocalizations, query),
      emptyLabel: context.appLocalizations.nullTip(title),
    );
  }
}
