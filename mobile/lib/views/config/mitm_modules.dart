import 'dart:convert';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/error_message.dart';
import 'package:fl_clash/common/mitm_module_file.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'mitm_module_actions.dart';
import 'mitm_module_detail.dart';

export 'mitm_module_detail.dart' show MitmModuleView;

class MitmModulesItem extends ConsumerWidget {
  const MitmModulesItem({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final count = ref.watch(
      mitmModulesProvider.select((state) => state.value?.length ?? 0),
    );
    return ListItem.open(
      leading: const GlyphIcon(AppGlyphs.puzzle),
      title: Text(appLocalizations.mitmModules),
      subtitle: Text(
        count == 0 ? appLocalizations.none : appLocalizations.itemsCount(count),
      ),
      widget: const MitmModulesView(),
    );
  }
}

class MitmModulesView extends ConsumerWidget {
  const MitmModulesView({super.key});

  Future<void> _importFromUrl(BuildContext context, WidgetRef ref) async {
    final appLocalizations = context.appLocalizations;
    final action = ref.read(mitmModulesActionProvider.notifier);
    final input = await dialogs.showUrlInput(
      title: appLocalizations.importUrl,
      accepts: (value) => mitmModuleUrls(value).isNotEmpty,
    );
    if (input == null || !context.mounted) {
      return;
    }
    final modules = ref.read(mitmModulesProvider).value ?? const [];
    final urls = mitmModuleUrls(
      input,
    ).where((url) => !modules.any((module) => module.url == url)).toSet();
    if (urls.isEmpty) {
      dialogs.showBanner(
        appLocalizations.existsTip(appLocalizations.mitmModule),
      );
      return;
    }
    for (final url in urls) {
      final added = await globalState.loadingRun(
        () => action.addFromUrl(url),
        title: appLocalizations.importUrl,
        tag: LoadingTag.mitm,
      );
      if (context.mounted) {
        await offerMitmModule(ref, added);
      }
    }
  }

  Future<void> _importFromFile(BuildContext context, WidgetRef ref) async {
    final appLocalizations = context.appLocalizations;
    final action = ref.read(mitmModulesActionProvider.notifier);
    final file = await globalState.safeRun(picker.pickerFile);
    if (file == null) {
      return;
    }
    final added = await globalState.loadingRun(
      () async =>
          action.addFromFile(utf8.decode(await file.readBytes()), file.name),
      title: appLocalizations.importFile,
      tag: LoadingTag.mitm,
    );
    if (context.mounted) {
      await offerMitmModule(ref, added);
    }
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final state = ref.watch(mitmModulesProvider);
    final modules = state.value ?? const <MitmModule>[];
    return Scaffold(
      title: appLocalizations.mitmModules,
      canSort: modules.length > 1,
      isLoading: ref.watch(loadingProvider(LoadingTag.mitm)),
      actions: [
        PopupAnchor(
          targetBuilder: (open) => IconButton(
            tooltip: appLocalizations.add,
            onPressed: open,
            icon: const GlyphIcon(AppGlyphs.addCircle),
          ),
          popupBuilder: (_) => PopupMenu(
            items: [
              PopupMenuItem(
                glyph: AppGlyphs.compose,
                label: appLocalizations.mitmNewModule,
                onPressed: () => openMitmModuleEditor(context, ref),
              ),
              PopupMenuItem(
                glyph: AppGlyphs.cloudDownload,
                label: appLocalizations.importUrl,
                onPressed: () => _importFromUrl(context, ref),
              ),
              PopupMenuItem(
                glyph: AppGlyphs.importFile,
                label: appLocalizations.importFile,
                onPressed: () => _importFromFile(context, ref),
              ),
            ],
          ),
        ),
      ],
      body: NullStatusSwitcher(
        isLoading: state.isLoading && !state.hasValue,
        isEmpty: modules.isEmpty,
        nullStatus: NullStatus(
          illustration: NullStatusIllustration.scripts,
          label: appLocalizations.nullTip(appLocalizations.mitmModule),
        ),
        child: PrismReorderableListView(
          padding: context.listInsets
              .page(top: 16, bottom: 16)
              .copyWith(
                top: context.contentTopPadding,
                bottom: 16 + context.bottomInset,
              ),
          itemCount: modules.length,
          itemBuilder: (_, index) => _MitmModuleRow(
            key: ValueKey(modules[index].id),
            module: modules[index],
            index: index,
            total: modules.length,
          ),
          proxyDecorator: (_, index, animation) => commonProxyDecorator(
            _MitmModuleRow(
              module: modules[index],
              index: index,
              total: modules.length,
            ),
            index,
            animation,
          ),
          onReorderItem: ref.read(mitmModulesProvider.notifier).order,
        ),
      ),
    );
  }
}

class _MitmModuleRow extends ConsumerWidget {
  const _MitmModuleRow({
    super.key,
    required this.module,
    required this.index,
    required this.total,
  });

  final MitmModule module;
  final int index;
  final int total;

  Future<void> _delete(BuildContext context, WidgetRef ref) async {
    final appLocalizations = context.appLocalizations;
    final action = ref.read(mitmModulesActionProvider.notifier);
    final res = await dialogs.showMessage(
      title: appLocalizations.tip,
      message: TextSpan(
        text: appLocalizations.deleteTip(appLocalizations.mitmModule),
      ),
      destructive: true,
      confirmText: appLocalizations.delete,
    );
    if (res != true) {
      return;
    }
    await action.deleteModule(module);
  }

  String? _unreadReason(WidgetRef ref, AppLocalizations appLocalizations) {
    final connected = ref.watch(
      coreStatusProvider.select((status) => status == CoreStatus.connected),
    );
    if (!connected) return null;
    return switch (ref.watch(mitmModuleContentProvider(module.id))) {
      AsyncValue(:final error?) => appLocalizations.mitmModuleReadFailed(
        userFacingErrorMessage(error, appLocalizations),
      ),
      AsyncData(value: null) => appLocalizations.mitmModuleFileMissing,
      _ => null,
    };
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final isUpdating = ref.watch(isUpdatingProvider(module.updatingKey));
    final unread = module.enabled && !isUpdating
        ? _unreadReason(ref, appLocalizations)
        : null;
    return SortableItem(
      index: index,
      child: ContextMenuRegion(
        menuItems: isUpdating
            ? null
            : [
                if (module.isRemote) ...[
                  PopupMenuItem(
                    glyph: AppGlyphs.sync,
                    label: appLocalizations.update,
                    onPressed: () => updateMitmModule(ref, module),
                  ),
                  PopupMenuItem(
                    glyph: AppGlyphs.link,
                    label: appLocalizations.url,
                    onPressed: () => editMitmModuleUrl(ref, module),
                  ),
                ] else
                  PopupMenuItem(
                    glyph: AppGlyphs.edit,
                    label: appLocalizations.edit,
                    onPressed: () =>
                        openMitmModuleEditor(context, ref, module: module),
                  ),
                PopupMenuItem(
                  danger: true,
                  glyph: AppGlyphs.delete,
                  label: appLocalizations.delete,
                  onPressed: () => _delete(context, ref),
                ),
              ],
        child: ItemPositionProvider(
          position: ItemPosition.get(index, total),
          child: DecorationListItem(
            contentPadding: EdgeInsetsDirectional.only(
              start: context.listInsets.leading,
              end: isUpdating
                  ? context.listInsets.trailing
                  : context.listInsets.trailing - Switch.edgeInset,
            ),
            title: Text(
              module.name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
            subtitle: unread == null
                ? Text(
                    module.isRemote
                        ? appLocalizations.remote
                        : appLocalizations.local,
                    style: context.listCaptionStyle,
                  )
                : Text(
                    unread,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: context.listCaptionStyle.copyWith(
                      color: context.colorScheme.error,
                    ),
                  ),
            trailing: isUpdating
                ? const ActivityIndicator(size: 24)
                : Switch(
                    value: module.enabled,
                    onChanged: (value) =>
                        setMitmModuleEnabled(ref, module, value),
                  ),
            onPressed: () =>
                BaseNavigator.push(context, MitmModuleView(id: module.id)),
          ),
        ),
      ),
    );
  }
}
