import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/po0_whitelist.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';

class Po0WhitelistView extends StatefulWidget {
  const Po0WhitelistView({super.key});

  @override
  State<Po0WhitelistView> createState() => _Po0WhitelistViewState();
}

class _Po0WhitelistViewState extends State<Po0WhitelistView> {
  final service = Po0WhitelistService.instance;
  bool busy = false;

  Future<void> _run(Future<void> Function() task) async {
    if (busy) return;
    setState(() => busy = true);
    try {
      await task();
    } catch (_) {
      if (mounted) {
        await dialogs.showMessage(
          message: TextSpan(text: context.appLocalizations.error),
        );
      }
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> _edit([Po0WhitelistEntry? entry]) async {
    await dialogs.showCommonDialog<void>(child: WhitelistEditor(entry: entry));
  }

  Future<void> _remove(Po0WhitelistEntry entry) async {
    final l = context.appLocalizations;
    final confirmed = await dialogs.showMessage(
      title: l.delete,
      message: TextSpan(
        text: l.deleteTip(entry.name.isEmpty ? entry.label : entry.name),
      ),
      destructive: true,
      confirmText: l.delete,
    );
    if (confirmed == true && mounted) {
      await _run(() => service.removeEntry(entry.id));
    }
  }

  Widget _row(Po0WhitelistEntry entry) {
    final l = context.appLocalizations;
    final type = switch (entry.kind) {
      Po0WhitelistKind.po0 => 'po0',
      Po0WhitelistKind.ggy => 'GGY',
      Po0WhitelistKind.ggyQuery => 'GGY ${l.whitelistQuery}',
      Po0WhitelistKind.ggyTraffic => 'GGY ${l.whitelistTraffic}',
    };
    final traffic = service.childOf(entry.id, Po0WhitelistKind.ggyTraffic);
    return ListItem(
      title: Text(
        entry.name.isEmpty ? type : entry.name,
        overflow: TextOverflow.ellipsis,
      ),
      subtitle: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            [
              if (entry.name.isNotEmpty) type,
              entry.label,
              '${entry.effectiveIntervalSecs} ${l.seconds}',
              if (entry.slot != null) '${l.whitelistSlot} ${entry.slot}',
            ].join(', '),
          ),
          if (entry.ok == false)
            Text(l.unknownNetworkError)
          else if (entry.ok == true && entry.kind == Po0WhitelistKind.ggyQuery)
            Text(entry.message ?? '')
          else if (entry.ok == true &&
              entry.kind != Po0WhitelistKind.ggyTraffic)
            Text(
              entry.message == 'Disabled on server'
                  ? l.disabled
                  : [l.whitelistAdded, ?entry.ip].join(' '),
            ),
          if (entry.kind == Po0WhitelistKind.ggy ||
              entry.kind == Po0WhitelistKind.ggyTraffic)
            WhitelistTraffic(
              entry:
                  traffic ??
                  (entry.kind == Po0WhitelistKind.ggyTraffic ? entry : null),
            ),
        ],
      ),
      onTap: busy ? null : () => _edit(entry),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          IconButton(
            tooltip: l.edit,
            onPressed: busy ? null : () => _edit(entry),
            icon: const GlyphIcon(AppGlyphs.edit),
          ),
          IconButton(
            tooltip: l.delete,
            onPressed: busy ? null : () => _remove(entry),
            icon: const GlyphIcon(AppGlyphs.delete),
          ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final l = context.appLocalizations;
    return ListenableBuilder(
      listenable: service,
      builder: (context, _) {
        final entries = service.entries
            .where((e) => e.parentId == null)
            .toList();
        final writers = entries.where(
          (e) =>
              e.kind == Po0WhitelistKind.po0 || e.kind == Po0WhitelistKind.ggy,
        );
        final active = writers
            .where((e) => e.ok == true && e.message != 'Disabled on server')
            .length;
        final checked =
            writers.map((e) => e.updatedAt).whereType<DateTime>().toList()
              ..sort();
        return Scaffold(
          title: l.whitelistTitle,
          actions: [
            IconButton(
              tooltip: l.update,
              onPressed: busy || entries.isEmpty
                  ? null
                  : () => _run(service.pollNow),
              icon: const GlyphIcon(AppGlyphs.refresh),
            ),
            IconButton(
              tooltip: l.add,
              onPressed: busy ? null : _edit,
              icon: const GlyphIcon(AppGlyphs.addCircle),
            ),
          ],
          body: SectionsView(
            children: [
              generateSection(
                items: [
                  if (checked.isNotEmpty)
                    ListItem(
                      title: Text(l.whitelistAdded),
                      subtitle: Text(
                        '${l.lastUpdated} ${checked.last.showTime}',
                      ),
                      trailing: Text('$active/${writers.length}'),
                    ),
                  ListItem.toggle(
                    title: Text(l.whitelistAuto),
                    value: service.enabled,
                    onChanged: (value) => _run(() => service.setEnabled(value)),
                  ),
                ],
              ),
              generateSection(
                items: [
                  for (final entry in entries) _row(entry),
                  if (entries.isEmpty)
                    ListItem(
                      title: Text(l.add),
                      leading: const GlyphIcon(AppGlyphs.addCircle),
                      onTap: _edit,
                    ),
                ],
              ),
            ],
          ),
        );
      },
    );
  }
}

class WhitelistTraffic extends StatelessWidget {
  const WhitelistTraffic({super.key, required this.entry});
  final Po0WhitelistEntry? entry;

  @override
  Widget build(BuildContext context) {
    final l = context.appLocalizations;
    final usage = entry?.ok == false ? null : entry?.traffic;
    final left = usage?.left;
    final value = entry == null
        ? l.whitelistTraffic
        : entry?.ok == false
        ? l.error
        : usage?.unlimited == true
        ? l.whitelistUnlimited
        : left == null
        ? l.noData
        : '${left.clamp(0, double.infinity).toStringAsFixed(2)} GB';
    return Padding(
      padding: const EdgeInsets.only(top: 8, bottom: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(entry == null ? '+ $value' : '${l.whitelistLeft} $value'),
          if (usage?.fraction case final fraction?) ...[
            const SizedBox(height: 6),
            LinearProgressIndicator(
              value: fraction,
              backgroundColor: context.colorScheme.primary.opacity15,
            ),
          ],
        ],
      ),
    );
  }
}

class WhitelistEditor extends StatefulWidget {
  const WhitelistEditor({super.key, this.entry});
  final Po0WhitelistEntry? entry;

  @override
  State<WhitelistEditor> createState() => _WhitelistEditorState();
}

class _WhitelistEditorState extends State<WhitelistEditor> {
  final service = Po0WhitelistService.instance;
  late final original = widget.entry;
  late final id =
      original?.id ?? DateTime.now().microsecondsSinceEpoch.toString();
  late Po0WhitelistKind kind = original?.kind ?? Po0WhitelistKind.po0;
  late final name = TextEditingController(text: original?.name);
  late final secret = TextEditingController(text: original?.input);
  late final query = TextEditingController(
    text: service.childOf(id, Po0WhitelistKind.ggyQuery)?.input,
  );
  late final traffic = TextEditingController(
    text: service.childOf(id, Po0WhitelistKind.ggyTraffic)?.input,
  );
  late final slot = TextEditingController(text: original?.slot?.toString());
  late final interval = TextEditingController(
    text: (original?.intervalSecs ?? 5).toString(),
  );
  bool busy = false;
  String? error;

  @override
  void dispose() {
    for (final field in [name, secret, query, traffic, slot, interval]) {
      field.dispose();
    }
    super.dispose();
  }

  Future<void> _save() async {
    if (busy) return;
    final l = context.appLocalizations;
    setState(() => busy = true);
    try {
      final next = Po0WhitelistService.editedEntries(
        service.entries,
        id: id,
        kind: kind,
        name: name.text,
        rawValue: secret.text,
        query: query.text,
        traffic: traffic.text,
        slot: slot.text.trim().isEmpty ? null : int.parse(slot.text),
        intervalSecs: kind == Po0WhitelistKind.po0
            ? int.parse(interval.text)
            : 11,
      );
      await service.replaceEntries(next);
      if (mounted) Navigator.of(context).pop();
    } on FormatException {
      error = l.whitelistInvalid;
    } on StateError {
      error = l.existsTip(l.whitelistTitle);
    } catch (_) {
      error = l.error;
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Widget _field(
    TextEditingController controller,
    String label, {
    bool hidden = false,
    bool number = false,
    String? hint,
  }) {
    return Padding(
      padding: const EdgeInsets.only(top: 10),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(label, style: context.listCaptionStyle),
          const SizedBox(height: 4),
          TextField(
            controller: controller,
            enabled: !busy,
            obscureText: hidden,
            autocorrect: false,
            enableSuggestions: false,
            enableIMEPersonalizedLearning: false,
            keyboardType: number ? TextInputType.number : TextInputType.text,
            decoration: InputDecoration(hintText: hint),
          ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final l = context.appLocalizations;
    final po0 = kind == Po0WhitelistKind.po0;
    final ggy = kind == Po0WhitelistKind.ggy;
    return AlertDialog(
      title: original == null ? l.add : l.edit,
      hasFields: true,
      actions: [
        TextButton(
          onPressed: busy ? null : () => Navigator.of(context).pop(),
          child: Text(l.cancel),
        ),
        TextButton(onPressed: busy ? null : _save, child: Text(l.save)),
      ],
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (original == null)
            SegmentedControl<Po0WhitelistKind>(
              segments: const [
                (Po0WhitelistKind.po0, 'po0'),
                (Po0WhitelistKind.ggy, 'GGY'),
              ],
              value: kind,
              onChanged: (value) {
                if (busy || value == kind) return;
                setState(() {
                  kind = value;
                  error = null;
                  secret.clear();
                  slot.clear();
                });
              },
            ),
          _field(name, l.name, hint: l.optional),
          _field(
            secret,
            switch (kind) {
              Po0WhitelistKind.po0 => 'po0 Token',
              Po0WhitelistKind.ggy => 'GGY ${l.whitelistLink}',
              Po0WhitelistKind.ggyQuery => l.whitelistQuery,
              Po0WhitelistKind.ggyTraffic => l.whitelistTraffic,
            },
            hidden: true,
            hint: po0 ? 'pgnfw_…' : 'https://…',
          ),
          if (ggy) ...[
            _field(query, l.whitelistQuery, hidden: true, hint: l.optional),
            _field(traffic, l.whitelistTraffic, hidden: true, hint: l.optional),
          ],
          if (po0 || ggy)
            _field(
              slot,
              '${l.whitelistSlot} ${po0 ? "0–4" : "0–255"}',
              number: true,
              hint: l.auto,
            ),
          if (po0)
            _field(interval, '${l.whitelistInterval} 5–3600', number: true),
          if (error != null)
            Text(error!, style: TextStyle(color: context.colorScheme.error)),
        ],
      ),
    );
  }
}
