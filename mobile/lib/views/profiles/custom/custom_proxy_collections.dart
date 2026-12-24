import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'custom_proxy_fields.dart';

class ProxyListFieldRow extends StatelessWidget {
  final CustomProxy proxy;
  final String title;
  final List<String> path;
  final int itemMaxLength;
  final String? emptyText;
  final Widget? leading;

  const ProxyListFieldRow({
    super.key,
    required this.proxy,
    required this.title,
    required this.path,
    required this.itemMaxLength,
    this.emptyText,
    this.leading,
  });

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final items = proxy.stringsOf(path);
    return ProxyPickerFieldRow(
      title: title,
      value: items.isEmpty
          ? emptyText ?? appLocalizations.none
          : appLocalizations.itemsCount(items.length),
      leading: leading,
      onPressed: () => Navigator.of(context).push(
        PagedSheetRoute<void>(
          builder: (_) => ProxyValuesView(
            title: title,
            path: path,
            itemMaxLength: itemMaxLength,
          ),
        ),
      ),
    );
  }
}

class ProxyMapFieldRow extends StatelessWidget {
  final CustomProxy proxy;
  final ProxyField field;
  final String title;
  final Widget? leading;

  const ProxyMapFieldRow({
    super.key,
    required this.proxy,
    required this.field,
    required this.title,
    this.leading,
  });

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final entries = proxy.stringMapOf(field);
    return ProxyPickerFieldRow(
      title: title,
      value: entries.isEmpty
          ? appLocalizations.none
          : appLocalizations.itemsCount(entries.length),
      leading: leading,
      onPressed: () => Navigator.of(context).push(
        PagedSheetRoute<void>(
          builder: (_) => ProxyEntriesView(title: title, field: field),
        ),
      ),
    );
  }
}

/// Writes each change straight into the form, since a sheet page's back
/// button pops it without a result.
class ProxyValuesView extends ConsumerWidget {
  final String title;
  final List<String> path;
  final int itemMaxLength;

  const ProxyValuesView({
    super.key,
    required this.title,
    required this.path,
    required this.itemMaxLength,
  });

  List<String> _valuesOf(WidgetRef ref) =>
      ref.read(customProxyProvider).stringsOf(path);

  void _save(WidgetRef ref, List<String> values) {
    ref
        .read(customProxyProvider.notifier)
        .update(
          (state) => state.withValueAt(path, values.isEmpty ? null : values),
        );
  }

  Future<void> _handleAddOrUpdate(
    BuildContext context,
    WidgetRef ref, [
    String? value,
  ]) async {
    final res = await showListEntryDialog(
      context,
      entries: _valuesOf(ref),
      entry: value,
      itemMaxLength: itemMaxLength,
    );
    if (res == null || !context.mounted) {
      return;
    }
    final values = _valuesOf(ref);
    _save(
      ref,
      value == null
          ? [...values, res]
          : [for (final item in values) item == value ? res : item],
    );
  }

  Future<void> _handleQuickEdit(BuildContext context, WidgetRef ref) {
    return showListQuickEdit(
      context,
      title: title,
      items: _valuesOf(ref),
      itemMaxLength: itemMaxLength,
      onChanged: (values) => _save(ref, values),
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    return ListEditorPage<String, String>(
      title: title,
      idOf: (value) => value,
      itemsOf: (ref) => ref.watch(
        customProxyProvider.select((state) => state.stringsOf(path)),
      ),
      itemBuilder:
          (
            context,
            ref,
            value,
            index,
            isEditing,
            isSelected,
            onToggleSelected,
          ) => SelectedDecorationListItem(
            title: Text(value),
            isEditing: isEditing,
            isSelected: isSelected,
            onSelected: onToggleSelected,
            onPressed: () => _handleAddOrUpdate(context, ref, value),
          ),
      onReorder: (oldIndex, newIndex) =>
          _save(ref, _valuesOf(ref).copyAndReorder(oldIndex, newIndex)),
      onAdd: () => _handleAddOrUpdate(context, ref),
      onQuickEdit: () => _handleQuickEdit(context, ref),
      onDelete: (values) => _save(ref, [
        for (final value in _valuesOf(ref))
          if (!values.contains(value)) value,
      ]),
      emptyLabel: context.appLocalizations.nullTip(title),
    );
  }
}

/// The map counterpart of [ProxyValuesView], writing straight into the form
/// for the same reason.
class ProxyEntriesView extends ConsumerWidget {
  final String title;
  final ProxyField field;

  const ProxyEntriesView({super.key, required this.title, required this.field});

  Map<String, String> _entriesOf(WidgetRef ref) =>
      ref.read(customProxyProvider).stringMapOf(field);

  void _save(WidgetRef ref, Iterable<MapEntry<String, String>> entries) {
    ref
        .read(customProxyProvider.notifier)
        .update((state) => state.withEntries(field, Map.fromEntries(entries)));
  }

  Future<void> _handleAddOrUpdate(
    BuildContext context,
    WidgetRef ref, [
    MapEntry<String, String>? entry,
  ]) async {
    final res = await showMapEntryForm(
      context,
      entry: entry,
      existingKeys: {
        ..._entriesOf(ref).keys,
        ...ref.read(customProxyProvider).ownedKeysOf(field),
      },
      keyMaxLength: TextInputLimits.name,
      valueMaxLength: field.maxLength,
      ignoreKeyCase: true,
    );
    if (res == null || !context.mounted) {
      return;
    }
    final entries = _entriesOf(ref).entries;
    _save(
      ref,
      entry == null
          ? [...entries, res]
          : [for (final item in entries) item.key == entry.key ? res : item],
    );
  }

  Future<void> _handleQuickEdit(BuildContext context, WidgetRef ref) {
    return showMapQuickEdit(
      context,
      title: title,
      entries: _entriesOf(ref).entries,
      keyMaxLength: TextInputLimits.name,
      valueMaxLength: field.maxLength,
      ignoreKeyCase: true,
      reservedKeys: ref.read(customProxyProvider).ownedKeysOf(field),
      onChanged: (entries) => _save(ref, entries),
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    return ListEditorPage<MapEntry<String, String>, String>(
      title: title,
      idOf: (entry) => entry.key,
      itemsOf: (ref) => ref
          .watch(
            customProxyProvider.select((state) => state.stringMapOf(field)),
          )
          .entries
          .toList(),
      itemBuilder:
          (
            context,
            ref,
            entry,
            index,
            isEditing,
            isSelected,
            onToggleSelected,
          ) => SelectedDecorationListItem(
            title: Text(entry.key),
            subtitle: Text(entry.value),
            isEditing: isEditing,
            isSelected: isSelected,
            onSelected: onToggleSelected,
            onPressed: () => _handleAddOrUpdate(context, ref, entry),
          ),
      onReorder: (oldIndex, newIndex) => _save(
        ref,
        _entriesOf(ref).entries.toList().copyAndReorder(oldIndex, newIndex),
      ),
      onAdd: () => _handleAddOrUpdate(context, ref),
      onQuickEdit: () => _handleQuickEdit(context, ref),
      onDelete: (keys) => _save(ref, [
        for (final entry in _entriesOf(ref).entries)
          if (!keys.contains(entry.key)) entry,
      ]),
      emptyLabel: context.appLocalizations.nullTip(title),
    );
  }
}
