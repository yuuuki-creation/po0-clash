import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'member_host.dart';
import 'member_picker.dart';

class ProxyGroupMembersSliver extends StatelessWidget {
  const ProxyGroupMembersSliver({super.key});

  @override
  Widget build(BuildContext context) =>
      const _MembersSliver(GroupMembersHost());
}

class ProxyProviderFiltersSliver extends StatelessWidget {
  const ProxyProviderFiltersSliver({super.key});

  @override
  Widget build(BuildContext context) =>
      const _MembersSliver(ProviderFiltersHost());
}

class _MembersSliver<M> extends ConsumerStatefulWidget {
  final MemberHost<M> host;

  const _MembersSliver(this.host);

  @override
  ConsumerState<_MembersSliver<M>> createState() => _MembersSliverState<M>();
}

class _MembersSliverState<M> extends ConsumerState<_MembersSliver<M>>
    with TickerProviderStateMixin {
  late final _host = widget.host;
  late final _transitions = EntryTransitions<Member>(
    vsync: this,
    onLeft: _handleLeft,
  );
  late var _members = _host.membersOf(ref.read(_host.state));

  /// [_members] with the removed ones still collapsing.
  late var _entries = _members;

  @override
  void initState() {
    super.initState();
    ref.listenManual(
      _host.state.select((state) => SelectValue(_host.membersOf(state))),
      (_, next) => _handleMembers(next.value),
    );
  }

  @override
  void dispose() {
    _transitions.dispose();
    super.dispose();
  }

  void _handleMembers(List<Member> members) {
    setState(() {
      _members = members;
      _entries = _transitions.sync(
        _entries,
        members,
        (member) => member,
        context.motionDuration(commonDuration),
      );
    });
  }

  void _handleLeft(Member member) {
    if (!mounted || _members.contains(member)) {
      return;
    }
    setState(() {
      _entries = [
        for (final entry in _entries)
          if (entry != member) entry,
      ];
    });
  }

  void _handleToPicker() {
    Navigator.of(
      context,
    ).push(PagedSheetRoute(builder: (_) => MemberPicker(_host)));
  }

  void _update(List<Member> Function(List<Member> members) apply) {
    _host
        .notifierOf(ref)
        .update(
          (state) => _host.withMembers(state, apply(_host.membersOf(state))),
        );
  }

  /// [oldIndex] and [newIndex] count the rows still collapsing too.
  void _handleReorder(int oldIndex, int newIndex) {
    final rest = [..._entries];
    final moved = rest.removeAt(oldIndex);
    final target = rest
        .take(newIndex)
        .where((member) => !_transitions.isLeaving(member))
        .length;
    _update(
      (_) => [
        for (final member in rest)
          if (!_transitions.isLeaving(member)) member,
      ]..insert(target, moved),
    );
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final profileId = ProfileIdProvider.of(context)!.profileId;
    final members = _members;
    final hasProxies = _host.kinds.contains(MemberKind.proxy);
    final groupTypes = hasProxies
        ? ref
              .watch(
                customProfileDataProvider(profileId).select(
                  (state) => SelectValue({
                    for (final group
                        in state?.proxyGroups ?? const <ProxyGroup>[])
                      group.name: group.type.value,
                  }),
                ),
              )
              .value
        : const <String, String>{};
    final nodeTypes = hasProxies
        ? memberNodeTypes(ref)
        : const <String, String>{};
    final presets = {
      for (final filter in ref.watch(
        appSettingProvider.select((state) => state.filters),
      ))
        filter.regex: filter.label,
    };
    final count = members.length + 1;
    final entries = _entries;
    _transitions.place(entries, trailing: 1);
    Widget itemAt(int index) {
      final member = entries[index];
      final name = member.name;
      final position = _transitions.positionOf(member);
      final title = switch (member.kind) {
        MemberKind.allProxies => appLocalizations.allReferencedProxies,
        MemberKind.allProviders => appLocalizations.allReferencedProxyProviders,
        MemberKind.filter || MemberKind.excludeFilter => presets[name] ?? name,
        MemberKind.proxy || MemberKind.provider => name,
      };
      final subtitle = switch (member.kind) {
        MemberKind.proxy =>
          groupTypes[name] ??
              nodeTypes[name] ??
              (ref.watch(ruleBaseTargetsProvider).contains(name)
                  ? appLocalizations.basicStrategy
                  : null),
        MemberKind.provider => appLocalizations.proxyProviders,
        MemberKind.allProxies ||
        MemberKind.allProviders => appLocalizations.autoInclude,
        MemberKind.filter => appLocalizations.filters,
        MemberKind.excludeFilter => appLocalizations.excludeFilter,
      };
      return EntryTransition(
        key: ValueKey(member),
        animation: _transitions.animationOf(member),
        leaving: _transitions.isLeaving(member),
        child: MemoBuilder(
          inputs: [member, index, position, title, subtitle],
          builder: (_) => ReorderDragStartListener(
            index: index,
            child: ItemPositionProvider(
              position: position,
              child: _MemberRow(
                member: member,
                index: index,
                title: title,
                subtitle: subtitle,
                onRemove: () => _update((state) => state..remove(member)),
              ),
            ),
          ),
        ),
      );
    }

    return SliverMainAxisGroup(
      slivers: [
        SliverToBoxAdapter(
          child: ListHeader(title: _host.title(appLocalizations)),
        ),
        SliverPrismReorderableList(
          itemBuilder: (_, index) => itemAt(index),
          itemCount: entries.length,
          proxyDecorator: (child, index, animation) =>
              commonProxyDecorator(itemAt(index), index, animation),
          onReorderItem: _handleReorder,
        ),
        SliverToBoxAdapter(
          child: ItemPositionProvider(
            position: ItemPosition.get(members.length, count),
            child: FormRow(
              leading: EntryButton.add(onPressed: _handleToPicker),
              title: _host.addLabel(appLocalizations),
              titleStyle: TextStyle(color: context.colorScheme.primary),
              onPressed: _handleToPicker,
            ),
          ),
        ),
      ],
    );
  }
}

class _MemberRow extends ConsumerWidget {
  final Member member;
  final int index;
  final String title;
  final String? subtitle;
  final VoidCallback onRemove;

  const _MemberRow({
    required this.member,
    required this.index,
    required this.title,
    required this.subtitle,
    required this.onRemove,
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final profileId = ProfileIdProvider.of(context)!.profileId;
    final isValid = member.kind.isValid(ref, profileId, member.name);
    final subtitle = this.subtitle;
    final (chipColor, chipForeground) = member.kind.chipColorsOf(
      context.colorScheme,
    );
    return DecorationListItem(
      invalid: !isValid,
      contentPadding: EdgeInsetsDirectional.only(
        start: context.listInsets.leading,
      ),
      leading: EntryButton.remove(onPressed: onRemove),
      title: TooltipText(
        text: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis),
      ),
      subtitle: subtitle == null
          ? null
          : Padding(
              padding: const EdgeInsets.only(
                top: recordLabelLineGap,
                bottom: 2,
              ),
              child: Row(
                children: [
                  Flexible(
                    child: TonalChip(
                      label: subtitle,
                      color: chipColor,
                      foregroundColor: chipForeground,
                    ),
                  ),
                ],
              ),
            ),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (!isValid)
            InfoMessageButton(
              message: member.kind.invalidMessage(context, member.name),
            ),
          SortHandle(index: index),
        ],
      ),
    );
  }
}
