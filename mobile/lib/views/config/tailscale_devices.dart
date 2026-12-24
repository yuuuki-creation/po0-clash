import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

const _pingTimeout = Duration(seconds: 5);

DateTime _time(int millis) => DateTime.fromMillisecondsSinceEpoch(millis);

class TailnetDevices extends ConsumerWidget {
  const TailnetDevices({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.appLocalizations;
    final status = ref.watch(tailnetStatusProvider).current;
    final names = {
      if (status != null)
        for (final peer in status.peers) peer.id: status.nameOf(peer),
    };
    final peers = [...?status?.peers]
      ..sort((a, b) {
        final order = names[a.id]!.toLowerCase().compareTo(
          names[b.id]!.toLowerCase(),
        );
        return order != 0 ? order : a.id.compareTo(b.id);
      });
    if (peers.isEmpty) {
      return SliverToBoxAdapter(
        child: generateSection(
          title: l.meshDevices,
          items: [ListItem(title: Text(l.tailnetEmpty))],
        ),
      );
    }
    final online = peers.where((p) => p.online).toList();
    final offline = peers.where((p) => !p.online).toList();
    Widget row(MeshPeer peer) => _PeerItem(
      peer: peer,
      name: names[peer.id]!,
      isExit: peer.id == status?.exitNode,
      key: ValueKey(peer.id),
    );
    return SliverMainAxisGroup(
      slivers: [
        generateSliverSection(
          title: l.onlineDevices(online.length),
          items: online,
          itemBuilder: row,
        ),
        generateSliverSection(
          title: l.offlineDevices(offline.length),
          items: offline,
          itemBuilder: row,
          last: true,
        ),
      ],
    );
  }
}

class _PeerItem extends StatelessWidget {
  const _PeerItem({
    required this.peer,
    required this.name,
    required this.isExit,
    super.key,
  });

  final MeshPeer peer;
  final String name;
  final bool isExit;

  @override
  Widget build(BuildContext context) {
    final l = context.appLocalizations;
    final address = peer.addrs.firstOrNull;
    final badge = isExit
        ? l.tailnetCurrentExit
        : peer.exitOption
        ? l.tailnetExitOption
        : peer.routes.isEmpty
        ? null
        : l.tailnetRouteCount(peer.routes.length);
    return ListItem(
      leading: const GlyphIcon(AppGlyphs.computer),
      title: Text(name),
      subtitle: address == null ? null : Text(address),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        spacing: infoSectionContentGap,
        children: [
          if (badge != null)
            Flexible(
              child: RecordLabel(
                label: badge,
                tone: isExit ? RecordTone.success : RecordTone.neutral,
              ),
            ),
          const GlyphIcon(AppGlyphs.chevronForward),
        ],
      ),
      onTap: () => unawaited(
        showNestedSheet<void>(context, builder: (_) => _PeerSheet(id: peer.id)),
      ),
    );
  }
}

class _PeerSheet extends ConsumerWidget {
  const _PeerSheet({required this.id});

  final String id;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final status = ref.watch(tailnetStatusProvider).current;
    final peer = status?.peers.where((item) => item.id == id).firstOrNull;
    if (status == null || peer == null) {
      return DetailSheet(
        title: appLocalizations.meshDevices,
        child: Center(child: Text(appLocalizations.tailnetPeerGone)),
      );
    }
    final dnsName = peer.dnsName.endsWith('.')
        ? peer.dnsName.substring(0, peer.dnsName.length - 1)
        : peer.dnsName;
    final address = peer.addrs.firstOrNull;
    final name = status.nameOf(peer);
    return DetailSheet(
      title: name,
      child: Builder(
        builder: (context) => SectionsView(
          children: [
            generateSection(
              last: !peer.online || address == null,
              items: [
                DetailRow.text(
                  title: appLocalizations.deviceName,
                  value: name,
                  copyable: true,
                ),
                if (peer.exitOption || status.exitNode == id)
                  DetailRow.text(
                    title: appLocalizations.exitNode,
                    value: status.exitNode == id
                        ? appLocalizations.tailnetCurrentExit
                        : appLocalizations.tailnetExitOption,
                  ),
                for (final item in peer.addrs)
                  DetailRow.text(
                    title: appLocalizations.address,
                    value: item,
                    copyable: true,
                  ),
                if (dnsName.isNotEmpty)
                  DetailRow.stacked(
                    title: appLocalizations.domain,
                    value: dnsName,
                    copyable: true,
                  ),
                if (peer.os.isNotEmpty)
                  DetailRow.text(
                    title: appLocalizations.system,
                    value: peer.os,
                  ),
                if (peer.routes.isNotEmpty)
                  DetailRow.stacked(
                    title: appLocalizations.subnetRoutes,
                    value: peer.routes.join('\n'),
                    copyable: true,
                  ),
                if (!peer.online && peer.lastSeen > 0)
                  DetailRow.text(
                    title: appLocalizations.status,
                    value: appLocalizations.lastSeenAt(
                      _time(peer.lastSeen).show,
                    ),
                  ),
                if (peer.keyExpiry > 0)
                  DetailRow.text(
                    title: appLocalizations.keyExpiry,
                    value: _time(peer.keyExpiry).show,
                  ),
              ],
            ),
            if (peer.online && address != null)
              generateSection(
                last: true,
                items: [_PingItem(address, key: ValueKey(address))],
              ),
          ],
        ),
      ),
    );
  }
}

class _PingItem extends ConsumerStatefulWidget {
  const _PingItem(this.address, {super.key});

  final String address;

  @override
  ConsumerState<_PingItem> createState() => _PingItemState();
}

class _PingItemState extends ConsumerState<_PingItem> {
  var _pinging = false;
  MeshPingResult? _result;
  String? _error;

  Future<void> _ping() async {
    if (_pinging) {
      return;
    }
    setState(() => _pinging = true);
    MeshPingResult? result;
    String? error;
    try {
      result = await ref
          .read(coreHandlerProvider)
          .api
          .pingPeer(widget.address, timeout: _pingTimeout);
    } catch (e) {
      error = compactError(e);
    }
    if (!mounted) {
      return;
    }
    setState(() {
      _pinging = false;
      _result = result;
      _error = error;
    });
  }

  String? get _label {
    final result = _result;
    if (result == null) {
      return _error;
    }
    final appLocalizations = context.appLocalizations;
    final path = switch (result.path) {
      MeshPath.direct => appLocalizations.direct,
      MeshPath.relay => appLocalizations.pingRelayed(result.via),
      MeshPath.peer => appLocalizations.pingViaPeer(result.via),
    };
    return '$path ${result.latency.inMilliseconds} ms';
  }

  @override
  Widget build(BuildContext context) {
    final label = _label;
    return ListItem(
      title: Text(context.appLocalizations.ping),
      subtitle: label == null ? null : Text(label),
      trailing: _pinging
          ? const ActivityIndicator(size: 20)
          : const GlyphIcon(AppGlyphs.radar),
      onTap: () => unawaited(_ping()),
    );
  }
}
