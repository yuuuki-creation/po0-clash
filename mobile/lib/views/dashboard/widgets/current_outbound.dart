import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/service_probe.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/ip_quality.dart';
import 'package:fl_clash/providers/outbound_ip.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/providers/routed_probe.dart';
import 'package:fl_clash/views/dashboard/layout.dart';
import 'package:fl_clash/views/dashboard/style.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'current_outbound_exit.dart';
import 'status_metrics.dart';

const _builtinOutbounds = {'DIRECT', 'REJECT', 'REJECT-DROP', 'PASS'};

bool isBuiltinOutbound(String name) => _builtinOutbounds.contains(name);

/// The address the proxied traffic leaves by.
class ExitStatusContent extends ConsumerStatefulWidget {
  const ExitStatusContent({
    super.key,
    required this.header,
    required this.running,
    required this.suspended,
  });

  final Widget header;
  final bool running;
  final bool suspended;

  @override
  ConsumerState<ExitStatusContent> createState() => _ExitStatusContentState();
}

class _ExitStatusContentState extends ConsumerState<ExitStatusContent> {
  late final OutboundIpProbe _probe;

  @override
  void initState() {
    super.initState();
    _probe = ref.read(outboundIpProbeProvider.notifier)..watch(routedOutbound);
  }

  @override
  void dispose() {
    _probe.unwatch(routedOutbound);
    super.dispose();
  }

  void _refresh(String? ip) {
    _probe.refresh(const [routedOutbound]);
    if (ip != null && ref.read(ipQualityProvider(ip)).hasError) {
      ref.invalidate(ipQualityProvider(ip));
    }
  }

  @override
  Widget build(BuildContext context) {
    final entry = ref.watch(
      outboundIpProbeProvider.select((state) => state.entryOf(routedOutbound)),
    );
    final ipInfo = entry.value;
    final phase = entry.phase;
    final failed = phase == ProbePhase.failed && ipInfo == null;
    final awaitingExit = ipInfo == null && !failed;
    final qualityState = ipInfo == null
        ? null
        : ref.watch(ipQualityProvider(ipInfo.ip));
    final quality = qualityState?.value;
    final qualityLoading =
        qualityState != null && quality == null && qualityState.isLoading;
    final countryCode = ipInfo?.countryCode ?? '';
    return _ExitColumn(
      header: widget.header,
      running: widget.running,
      suspended: widget.suspended,
      info: ipInfo,
      flag: countryCode.isNotEmpty
          ? CountryFlag(countryCode)
          : awaitingExit
          ? const AwaitedFlag()
          : const UnknownFlag(),
      failed: failed,
      loading: awaitingExit || qualityLoading,
      checking: phase == ProbePhase.probing || qualityLoading,
      quality: quality,
      onRefresh: () => _refresh(ipInfo?.ip),
    );
  }
}

// An address reserved for documentation, so it is nobody's.
const _previewExit = IpInfo(ip: '203.0.113.1', countryCode: '');

/// [ExitStatusContent] with an example address, for a preview that must look
/// nothing up.
class ExitStatusPreview extends StatelessWidget {
  const ExitStatusPreview({
    super.key,
    required this.header,
    required this.running,
    required this.suspended,
  });

  final Widget header;
  final bool running;
  final bool suspended;

  @override
  Widget build(BuildContext context) {
    return _ExitColumn(
      header: header,
      running: running,
      suspended: suspended,
      info: _previewExit,
      flag: const UnknownFlag(),
      failed: false,
      loading: false,
      checking: false,
      quality: null,
      onRefresh: () {},
    );
  }
}

class _ExitColumn extends StatelessWidget {
  const _ExitColumn({
    required this.header,
    required this.running,
    required this.suspended,
    required this.info,
    required this.flag,
    required this.failed,
    required this.loading,
    required this.checking,
    required this.quality,
    required this.onRefresh,
  });

  final Widget header;
  final bool running;
  final bool suspended;
  final IpInfo? info;
  final ExitFlag flag;
  final bool failed;
  final bool loading;
  final bool checking;
  final IpQuality? quality;
  final VoidCallback onRefresh;

  @override
  Widget build(BuildContext context) {
    final density = DashboardDensityScope.of(context);
    final metrics = statusMetricsOf(density);
    return Padding(
      padding: metrics.padding,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          header,
          SizedBox(height: metrics.heroTop),
          OutboundExitRow(
            info: info,
            flag: flag,
            failed: failed,
            loading: loading,
            checking: checking,
            onRefresh: onRefresh,
            quality: quality,
            active: running,
            badgeSize: metrics.badgeSize,
            ipStyle: metrics.ip,
            large: !density.isDesktop,
          ),
          if (density.isDesktop) const Spacer() else const SizedBox(height: 16),
          _Cells(
            quality: quality,
            loading: loading,
            active: running && !suspended,
            gap: metrics.cellGap,
          ),
        ],
      ),
    );
  }
}

class _Cells extends StatelessWidget {
  const _Cells({
    required this.quality,
    required this.loading,
    required this.active,
    required this.gap,
  });

  final IpQuality? quality;
  final bool loading;
  final bool active;
  final double gap;

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final organization = switch (quality) {
      IpQuality(organization: final name?) when name.isNotEmpty => name,
      IpQuality(asn: final asn?) => 'AS$asn',
      _ => null,
    };
    return Row(
      spacing: gap,
      children: [
        _Cell(
          label: appLocalizations.runTime,
          value: active ? const _RunTimeValue() : const _Placeholder(),
        ),
        Flexible(
          child: _Cell(
            label: appLocalizations.ipOrganization,
            value: organization != null
                ? _CellText(organization)
                : loading
                ? SkeletonText(width: 96, style: _cellStyle(context))
                : const _Placeholder(),
          ),
        ),
      ],
    );
  }
}

class _Cell extends StatelessWidget {
  const _Cell({required this.label, required this.value});

  final String label;
  final Widget value;

  @override
  Widget build(BuildContext context) {
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          label,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: DashboardText.label(context),
        ),
        const SizedBox(height: 2),
        value,
      ],
    );
  }
}

TextStyle _cellStyle(BuildContext context) =>
    AppTextStyle.subheadline.of(context, emphasized: true).toTabular;

class _CellText extends StatelessWidget {
  const _CellText(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    return Text(
      text,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: _cellStyle(context),
    );
  }
}

class _Placeholder extends StatelessWidget {
  const _Placeholder();

  @override
  Widget build(BuildContext context) {
    return Text('—', maxLines: 1, style: _cellStyle(context));
  }
}

class _RunTimeValue extends ConsumerWidget {
  const _RunTimeValue();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    return _CellText(getTimeText(ref.watch(runTimeProvider)));
  }
}
