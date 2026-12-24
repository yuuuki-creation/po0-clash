import 'package:fl_clash/common/po0_whitelist.dart';
import 'package:flutter/material.dart';

String _kindLabel(Po0WhitelistKind kind) => switch (kind) {
  Po0WhitelistKind.po0 => 'po0',
  Po0WhitelistKind.ggy => 'ggy whitelist',
  Po0WhitelistKind.ggyQuery => 'ggy query',
  Po0WhitelistKind.ggyTraffic => 'ggy traffic',
};

String _gb(double value) {
  final text = value.toStringAsFixed(2).replaceFirst(RegExp(r'\.?0+$'), '');
  return '$text GB';
}

String _trafficText(Po0TrafficUsage usage) {
  final used = usage.usedGb;
  if (usage.unlimited) {
    return used == null
        ? 'Traffic: unlimited'
        : 'Traffic: unlimited (${_gb(used)} used)';
  }
  final total = usage.totalGb ?? 0;
  final remaining = usage.remainingGb;
  final left = remaining == null ? '' : ' (${_gb(remaining)} left)';
  return 'Traffic: ${_gb(used ?? 0)} / ${_gb(total)}$left';
}

class Po0WhitelistView extends StatefulWidget {
  const Po0WhitelistView({super.key});

  @override
  State<Po0WhitelistView> createState() => _Po0WhitelistViewState();
}

class _Po0WhitelistViewState extends State<Po0WhitelistView> {
  final _nameController = TextEditingController();
  final _valueController = TextEditingController();
  final _slotController = TextEditingController();
  final _intervalController = TextEditingController(text: '5');
  bool _busy = false;

  Po0WhitelistService get _service => Po0WhitelistService.instance;

  @override
  void initState() {
    super.initState();
    _service.addListener(_onChanged);
  }

  @override
  void dispose() {
    _service.removeListener(_onChanged);
    _nameController.dispose();
    _valueController.dispose();
    _slotController.dispose();
    _intervalController.dispose();
    super.dispose();
  }

  void _onChanged() {
    if (mounted) setState(() {});
  }

  Future<void> _add() async {
    final raw = _valueController.text.trim();
    if (raw.isEmpty) return;
    setState(() => _busy = true);
    try {
      final slot = int.tryParse(_slotController.text.trim());
      final interval = int.tryParse(_intervalController.text.trim()) ?? 5;
      await _service.addEntry(
        name: _nameController.text.trim(),
        rawValue: raw,
        slot: slot,
        intervalSecs: interval,
      );
      _nameController.clear();
      _valueController.clear();
      _slotController.clear();
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text(e.toString())),
        );
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final entries = _service.entries;
    return Scaffold(
      appBar: AppBar(
        title: const Text('po0 / ggy Whitelist'),
        actions: [
          IconButton(
            icon: const Icon(Icons.refresh),
            onPressed: _busy || entries.isEmpty
                ? null
                : () async {
                    setState(() => _busy = true);
                    try {
                      await _service.pollNow();
                    } finally {
                      if (mounted) setState(() => _busy = false);
                    }
                  },
          ),
          Switch(
            value: _service.enabled,
            onChanged: _busy ? null : (v) => _service.setEnabled(v),
          ),
        ],
      ),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          TextField(
            controller: _valueController,
            decoration: const InputDecoration(
              labelText: 'Token or URL',
              hintText: 'pgnfw_... or a ggy whitelist / query / traffic link',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 12),
          Row(
            children: [
              Expanded(
                flex: 2,
                child: TextField(
                  controller: _nameController,
                  decoration: const InputDecoration(
                    labelText: 'Remark',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: TextField(
                  controller: _slotController,
                  keyboardType: TextInputType.number,
                  decoration: const InputDecoration(
                    labelText: 'Slot 0-4',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: TextField(
                  controller: _intervalController,
                  keyboardType: TextInputType.number,
                  decoration: const InputDecoration(
                    labelText: 'Interval (s)',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 12),
          FilledButton(
            onPressed: _busy ? null : _add,
            child: const Text('Add Whitelist Entry'),
          ),
          const SizedBox(height: 20),
          if (entries.isEmpty)
            const Padding(
              padding: EdgeInsets.all(16),
              child: Text('No whitelist entries configured.'),
            )
          else
            for (final entry in entries)
              ListTile(
                title: Text(
                  entry.name.isNotEmpty
                      ? '${entry.name} (${_kindLabel(entry.kind)})'
                      : '${entry.label} (${_kindLabel(entry.kind)})',
                ),
                subtitle: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      [
                        entry.label,
                        if (entry.ip != null) 'IP: ${entry.ip}',
                        if (entry.message != null) entry.message!,
                      ].join(' — '),
                    ),
                    if (entry.traffic != null)
                      Text(_trafficText(entry.traffic!)),
                  ],
                ),
                trailing: IconButton(
                  icon: const Icon(Icons.delete_outline),
                  onPressed: _busy ? null : () => _service.removeEntry(entry.id),
                ),
              ),
        ],
      ),
    );
  }
}
