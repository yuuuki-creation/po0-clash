import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/custom_proxy_names.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'group_edit.dart';

export 'group_edit.dart' show EditProxyGroupView;

double get _groupRowExtent => globalState.measure.listTwoLineRowHeight();

/// Keeps the actions on the groups in their own header, off the page bar,
/// which belongs to the whole profile.
class CustomProxyGroupsSection extends ConsumerStatefulWidget {
  final int profileId;

  const CustomProxyGroupsSection(this.profileId, {super.key});

  @override
  ConsumerState<CustomProxyGroupsSection> createState() =>
      _CustomProxyGroupsSectionState();
}

class _CustomProxyGroupsSectionState
    extends ConsumerState<CustomProxyGroupsSection> {
  var _selected = <int>{};
  var _sorting = false;

  void _toggleSorting() {
    setState(() {
      _sorting = !_sorting;
    });
  }

  void _handleReorder(int oldIndex, int newIndex) {
    ref
        .read(proxyGroupsProvider(widget.profileId).notifier)
        .order(oldIndex, newIndex);
  }

  void _handleAddOrUpdate({ProxyGroup? proxyGroup}) {
    showNestedFormSheet<ProxyGroup>(
      context: context,
      profileId: widget.profileId,
      overrides: [
        proxyGroupProvider.overrideWithBuild(
          (_, _) =>
              proxyGroup ??
              const ProxyGroup(id: -1, name: '', type: GroupType.Selector),
        ),
      ],
      currentOf: (ref) => ref.read(proxyGroupProvider),
      formBuilder: (_) => const EditProxyGroupView(),
    );
  }

  void _handleToggleSelected(int id) {
    setState(() {
      _selected = {..._selected}..addOrRemove(id);
    });
  }

  void _handleSelectAll(Set<int> ids) {
    setState(() {
      _selected = _selected.containsAll(ids) ? {} : ids;
    });
  }

  Future<void> _handleDelete(Set<int> ids, {required String message}) async {
    final appLocalizations = context.appLocalizations;
    final inUse = await ref
        .read(profilesActionProvider.notifier)
        .groupsInUse(widget.profileId, ids);
    if (!mounted) {
      return;
    }
    final res = await dialogs.showMessage(
      message: TextSpan(
        text: inUse.isEmpty
            ? message
            : appLocalizations.proxyGroupInUse(inUse.join(', ')),
      ),
      destructive: true,
      confirmText: appLocalizations.delete,
    );
    if (res != true || !mounted) {
      return;
    }
    ref.read(proxyGroupsProvider(widget.profileId).notifier).delAll(ids);
    setState(() {
      _selected = {};
    });
  }

  void _handleDuplicate(Set<int> ids) {
    final notifier = ref.read(proxyGroupsProvider(widget.profileId).notifier);
    final proxyGroups = notifier.value;
    final taken = {
      ...reservedProxyNames,
      ...?ref.read(customProfileDataProvider(widget.profileId))?.proxies,
      for (final group in proxyGroups) group.name,
    };
    notifier.insertAfterEach({
      for (final proxyGroup in proxyGroups)
        if (ids.contains(proxyGroup.id))
          proxyGroup.id: proxyGroup.copyWith(
            id: snowflake.id,
            name: copiedProxyName(proxyGroup.name, taken),
          ),
    });
  }

  List<PopupMenuItem> _menuItems(ProxyGroup proxyGroup) {
    final appLocalizations = context.appLocalizations;
    return [
      PopupMenuItem(
        glyph: AppGlyphs.copy,
        label: appLocalizations.copy,
        onPressed: () => _handleDuplicate({proxyGroup.id}),
      ),
      PopupMenuItem(
        glyph: AppGlyphs.delete,
        label: appLocalizations.delete,
        danger: true,
        onPressed: () => _handleDelete({
          proxyGroup.id,
        }, message: appLocalizations.confirmDeleteProxyGroup),
      ),
    ];
  }

  List<IconButtonData> _buildActions(Set<int> ids, Set<int> selected) {
    final appLocalizations = context.appLocalizations;
    if (selected.isNotEmpty) {
      return [
        IconButtonData(
          glyph: AppGlyphs.delete,
          tooltip: appLocalizations.delete,
          onPressed: () => _handleDelete(
            selected,
            message: appLocalizations.deleteMultipTip(
              appLocalizations.proxyGroup,
            ),
          ),
        ),
        IconButtonData(
          glyph: AppGlyphs.selectAll,
          tooltip: appLocalizations.selectAll,
          onPressed: () => _handleSelectAll(ids),
        ),
      ];
    }
    return [
      if (_sorting || ids.length > 1)
        sortModeAction(context, sorting: _sorting, onPressed: _toggleSorting),
      IconButtonData(
        glyph: AppGlyphs.addCircle,
        tooltip: appLocalizations.add,
        onPressed: _handleAddOrUpdate,
      ),
    ];
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final proxyGroups = ref.watch(proxyGroupsProvider(widget.profileId)).value;
    final ids = {...?proxyGroups?.map((proxyGroup) => proxyGroup.id)};
    final selected = _selected.intersection(ids);
    Widget itemAt(int index) {
      final proxyGroup = proxyGroups![index];
      final position = ItemPosition.get(index, proxyGroups.length);
      final isEditing = selected.isNotEmpty;
      final isSelected = selected.contains(proxyGroup.id);
      return MemoBuilder(
        key: ValueKey(proxyGroup.id),
        inputs: [
          widget,
          appLocalizations,
          proxyGroup,
          index,
          position,
          isEditing,
          isSelected,
        ],
        builder: (_) => SortableItem(
          index: index,
          child: ContextMenuRegion(
            menuItems: isEditing ? null : _menuItems(proxyGroup),
            child: ItemPositionProvider(
              position: position,
              child: _ProxyGroupItem(
                profileId: widget.profileId,
                proxyGroup: proxyGroup,
                isEditing: isEditing,
                isSelected: isSelected,
                onSelected: () => _handleToggleSelected(proxyGroup.id),
                onPressed: () => _handleAddOrUpdate(proxyGroup: proxyGroup),
              ),
            ),
          ),
        ),
      );
    }

    return PopGuard(
      onPop: selected.isEmpty && !_sorting
          ? null
          : (_) {
              setState(() {
                _selected = {};
                _sorting = false;
              });
              return false;
            },
      child: SortModeScope(
        sorting: _sorting,
        child: SliverMainAxisGroup(
          slivers: [
            SliverToBoxAdapter(
              child: ListHeader(
                title: appLocalizations.proxyGroup,
                actions: _buildActions(ids, selected),
              ),
            ),
            if (proxyGroups != null && proxyGroups.isEmpty)
              SliverToBoxAdapter(
                child: Padding(
                  padding: const EdgeInsets.symmetric(vertical: 24),
                  child: NullStatus(
                    label: appLocalizations.proxyGroupEmpty,
                    illustration: NullStatusIllustration.data,
                  ),
                ),
              )
            else if (proxyGroups != null)
              SliverPrismReorderableList(
                itemBuilder: (_, index) => itemAt(index),
                itemCount: proxyGroups.length,
                itemExtent: _groupRowExtent,
                proxyDecorator: (child, index, animation) =>
                    commonProxyDecorator(itemAt(index), index, animation),
                onReorderItem: _handleReorder,
              ),
          ],
        ),
      ),
    );
  }
}

class _ProxyGroupItem extends ConsumerWidget {
  final int profileId;
  final ProxyGroup proxyGroup;
  final bool isEditing;
  final bool isSelected;
  final VoidCallback onSelected;
  final VoidCallback onPressed;

  const _ProxyGroupItem({
    required this.profileId,
    required this.proxyGroup,
    required this.isEditing,
    required this.isSelected,
    required this.onSelected,
    required this.onPressed,
  });

  @override
  Widget build(BuildContext context, ref) {
    final issues = ref
        .watch(
          customProfileIssuesProvider(profileId).select(
            (state) => SelectValue(
              state.proxyGroups[proxyGroup.id] ?? const <CustomIssue>[],
            ),
          ),
        )
        .value;
    return DecorationListItem(
      invalid: issues.isNotEmpty,
      isSelected: isSelected,
      onPressed: isEditing ? onSelected : onPressed,
      contentPadding: EdgeInsetsDirectional.only(
        start: context.listInsets.leading,
        end: context.listInsets.trailing - Checkbox.edgeInset,
      ),
      leading: SizedBox.square(
        dimension: 32,
        child: IconTheme.merge(
          data: const IconThemeData(size: 32),
          child: CommonTargetIcon(
            src: proxyGroup.icon ?? '',
            fallback: GroupMonogram(proxyGroup.name),
          ),
        ),
      ),
      title: TooltipText(
        text: Text(
          proxyGroup.name,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
        ),
      ),
      subtitle: Text(proxyGroup.type.name),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          if (issues.isNotEmpty) CustomIssueButton(issues: issues),
          Checkbox(
            value: isSelected,
            isCircle: true,
            onChanged: (_) => onSelected(),
          ),
        ],
      ),
    );
  }
}
