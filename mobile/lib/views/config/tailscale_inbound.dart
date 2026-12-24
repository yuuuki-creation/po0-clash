part of 'tailscale.dart';

class _InboundPortsSection extends StatelessWidget {
  const _InboundPortsSection();

  @override
  Widget build(BuildContext context) {
    final l = context.appLocalizations;
    return generateSection(
      title: l.tailnetInboundPorts,
      footer: l.tailnetInboundPortsNote,
      items: const [_InboundPortsRow(udp: false), _InboundPortsRow(udp: true)],
    );
  }
}

final _portSeparators = RegExp(r'[\s,，、]+');
final _digits = RegExp(r'^\d+$');

List<int>? _parsePorts(String text) {
  final ports = <int>{};
  for (final word in text.split(_portSeparators)) {
    if (word.isEmpty) continue;
    final port = _digits.hasMatch(word) ? int.tryParse(word) : null;
    if (port == null || port < 1 || port > 65535) return null;
    ports.add(port);
  }
  return ports.toList();
}

class _InboundPortsRow extends ConsumerWidget {
  const _InboundPortsRow({required this.udp});

  final bool udp;

  String _select(Tailscale s) =>
      (udp ? s.inbound.udp : s.inbound.tcp).join(', ');

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.appLocalizations;
    final value = ref.watch(tailscaleSettingProvider.select(_select));
    final title = udp ? 'UDP' : 'TCP';
    return ListItem.input(
      title: Text(title),
      trailing: Text(
        value.isEmpty ? l.none : value,
        style: context.listValueStyle,
      ),
      dialogTitle: title,
      value: value,
      hintText: l.tailnetInboundPortInvalid,
      keyboardType: TextInputType.phone,
      validator: (text) => switch (_parsePorts(text ?? '')) {
        null => l.tailnetInboundPortInvalid,
        // TCP 1 is the node's PeerAPI; the Core refuses a table that lists it.
        final ports when !udp && ports.contains(1) =>
          l.tailnetInboundTcpReserved,
        _ => null,
      },
      onChanged: (input) {
        final ports = input == null ? null : _parsePorts(input);
        if (ports == null ||
            !context.mounted ||
            _select(ref.read(tailscaleSettingProvider)) != value) {
          return;
        }
        // Not through _updateTailscale: the node stays up, so there is nothing to confirm.
        ref
            .read(tailscaleSettingProvider.notifier)
            .update(
              (s) => s.copyWith(
                inbound: udp
                    ? s.inbound.copyWith(udp: ports)
                    : s.inbound.copyWith(tcp: ports),
              ),
            );
      },
    );
  }
}
