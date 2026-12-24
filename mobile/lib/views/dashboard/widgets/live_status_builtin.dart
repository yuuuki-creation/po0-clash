import 'dart:async';
import 'dart:math' as math;

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/ui/percent_ring.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:prism_ui/prism_ui.dart';

import 'card.dart';
import 'live_status.dart';
import 'live_status_card.dart';

const _mb = 1024 * 1024;

String _progressText(UpdateDownloading download) {
  final received = download.received.traffic.show;
  if (download.total <= 0) {
    return received;
  }
  return '$received / ${download.total.traffic.show}';
}

String _readyTip(AppLocalizations appLocalizations) => system.isDesktop
    ? '${appLocalizations.updateReadyTip}\n${appLocalizations.updateRestartTip}'
    : appLocalizations.updateReadyTip;

/// The core's own phase. Starting and stopped lead the deck; a running core
/// is only there to reach its restart, so it comes last.
final class CoreLiveStatus extends LiveStatus {
  const CoreLiveStatus(
    this.phase, {
    this.serviceRunning = false,
    super.preview,
  });

  final bool serviceRunning;

  final CoreStatus phase;

  @override
  bool get confirms => phase == CoreStatus.connected;

  @override
  LiveStatusPill pillOf(BuildContext context) {
    final colorScheme = context.colorScheme;
    final appLocalizations = context.appLocalizations;
    return switch (phase) {
      CoreStatus.disconnected => (
        fill: colorScheme.errorFill,
        content: colorScheme.onErrorFill,
        label: serviceRunning
            ? appLocalizations.coreDisconnected
            : appLocalizations.coreStopped,
        glyph: const GlyphIcon(AppGlyphs.error, fill: 1),
      ),
      CoreStatus.connecting => (
        fill: null,
        content: null,
        label: appLocalizations.connecting,
        glyph: _pillSpinner,
      ),
      CoreStatus.connected => (
        fill: colorScheme.successFill,
        content: colorScheme.onSuccessFill,
        label: appLocalizations.liveStatus,
        glyph: const GlyphIcon(AppGlyphs.check, fill: 1),
      ),
    };
  }

  @override
  LiveStatusCard cardOf(
    BuildContext context,
    WidgetRef ref,
    LiveStatusCardScope scope,
  ) {
    final colorScheme = context.colorScheme;
    final appLocalizations = context.appLocalizations;
    final core = ref.read(coreActionProvider.notifier);
    final restart = scope.effect(() => unawaited(_restartCore(core)));
    return switch (phase) {
      CoreStatus.disconnected => (
        tint: colorScheme.errorContainer,
        hero: const _CoreHero(CoreStatus.disconnected),
        title: serviceRunning
            ? appLocalizations.coreDisconnected
            : appLocalizations.coreStopped,
        body: serviceRunning
            ? appLocalizations.serviceStillRunning
            : (preview == null ? ref.watch(coreStopReasonProvider) : null) ??
                  appLocalizations.coreStoppedDesc,
        action: (
          label: appLocalizations.restartCore,
          onPressed: restart,
          background: colorScheme.errorFill,
          foreground: colorScheme.onErrorFill,
        ),
        ask: null,
      ),
      CoreStatus.connecting => (
        tint: colorScheme.primaryContainer,
        hero: const _CoreHero(CoreStatus.connecting),
        title: appLocalizations.coreStarting,
        body: appLocalizations.coreStartingDesc,
        action: null,
        ask: null,
      ),
      CoreStatus.connected => (
        tint: scope.neutral,
        hero: const _CoreHero(CoreStatus.connected),
        title: appLocalizations.coreRunning,
        body: appLocalizations.coreRunningDesc,
        action: (
          label: appLocalizations.forceRestartCore,
          onPressed: scope.ask,
          background: scope.neutral,
          foreground: colorScheme.onSurface,
        ),
        ask: (
          title: appLocalizations.forceRestartCoreAsk,
          body: appLocalizations.forceRestartCoreAskDesc,
          label: appLocalizations.restart,
          run: restart,
        ),
      ),
    };
  }

  static Future<void> _restartCore(CoreAction core) async {
    try {
      await core.restartCore();
    } catch (error) {
      dialogs.showBanner(error.toString(), level: BannerLevel.error);
    }
  }
}

const coreStatusPreviews = <LiveStatus>[
  CoreLiveStatus(CoreStatus.disconnected, preview: 'stopped'),
  CoreLiveStatus(CoreStatus.connecting, preview: 'starting'),
];

final class UpdateStatus extends LiveStatus {
  const UpdateStatus(this.download, {super.preview});

  final UpdateDownload download;

  @override
  bool get confirms => download is UpdateDownloading;

  @override
  String get pillSizer => '100%';

  @override
  String? pillNumber(int count) => switch (download) {
    UpdateReady() => '100%',
    UpdateDownloading(:final received, :final total) =>
      total > 0 ? '${received * 100 ~/ total}%' : null,
  };

  @override
  LiveStatusPill pillOf(BuildContext context) {
    final colorScheme = context.colorScheme;
    final appLocalizations = context.appLocalizations;
    return switch (download) {
      UpdateReady() => (
        fill: colorScheme.successFill,
        content: colorScheme.onSuccessFill,
        label: appLocalizations.updateReady,
        glyph: const GlyphIcon(AppGlyphs.checkCircle, fill: 1),
      ),
      UpdateDownloading(:final received, :final total) => (
        fill: null,
        content: null,
        label: appLocalizations.downloadingUpdate,
        glyph: total > 0
            ? _PillProgressRing(value: received / total)
            : _pillSpinner,
      ),
    };
  }

  @override
  LiveStatusCard cardOf(
    BuildContext context,
    WidgetRef ref,
    LiveStatusCardScope scope,
  ) {
    final colorScheme = context.colorScheme;
    final appLocalizations = context.appLocalizations;
    final action = ref.read(updateActionProvider.notifier);
    return switch (download) {
      final UpdateDownloading download => (
        tint: colorScheme.primaryContainer,
        hero: _DownloadHero(download: download),
        title: appLocalizations.downloadingUpdate,
        body: _progressText(download),
        action: (
          label: appLocalizations.cancel,
          onPressed: scope.ask,
          background: scope.neutral,
          foreground: colorScheme.onSurface,
        ),
        ask: (
          title: appLocalizations.stopUpdateDownloadTip,
          body: appLocalizations.stopUpdateDownloadDesc,
          label: appLocalizations.stopDownload,
          run: scope.effect(action.cancelDownload),
        ),
      ),
      final UpdateReady download => (
        tint: colorScheme.successContainer,
        hero: _ReadyHero(
          tag: download.tag,
          onDiscard: scope.effect(() => unawaited(action.discard())),
        ),
        title: appLocalizations.updateReady,
        body: _readyTip(appLocalizations),
        action: (
          label: appLocalizations.installUpdate,
          onPressed: scope.effect(() {
            Navigator.of(context).pop();
            unawaited(action.install());
          }),
          background: colorScheme.successFill,
          foreground: colorScheme.onSuccessFill,
        ),
        ask: null,
      ),
    };
  }
}

List<LiveStatus> watchUpdateStatuses(WidgetRef ref) {
  final download = ref.watch(
    appUpdateStateProvider.select(
      (state) => state is UpdateDownload ? state : null,
    ),
  );
  return [if (download != null) UpdateStatus(download)];
}

const updateStatusPreviews = <LiveStatus>[
  UpdateStatus(UpdateReady('v9.9.9', ''), preview: 'ready'),
  UpdateStatus(
    UpdateDownloading('v9.9.9', received: 18 * _mb, total: 43 * _mb),
    preview: 'downloading',
  ),
];

final _pillSpinner = Builder(
  builder: (context) => ActivityIndicator(color: IconTheme.of(context).color),
);

class _PillProgressRing extends StatelessWidget {
  const _PillProgressRing({required this.value});

  final double value;

  @override
  Widget build(BuildContext context) {
    final color = IconTheme.of(context).color ?? context.colorScheme.onPrimary;
    return CustomPaint(
      painter: _RingPainter(value: value, color: color),
    );
  }
}

class _RingPainter extends CustomPainter {
  const _RingPainter({required this.value, required this.color});

  final double value;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final stroke = size.shortestSide * 0.14;
    final rect = (Offset.zero & size).deflate(stroke / 2 + 1);
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = stroke
      ..strokeCap = StrokeCap.round
      ..color = color.withValues(alpha: 0.3);
    canvas.drawOval(rect, paint);
    if (value > 0) {
      canvas.drawArc(
        rect,
        -math.pi / 2,
        math.pi * 2 * value.clamp(0, 1),
        false,
        paint..color = color,
      );
    }
  }

  @override
  bool shouldRepaint(_RingPainter oldDelegate) =>
      oldDelegate.value != value || oldDelegate.color != color;
}

/// The app and the core, joined by what lies between them now: a broken line
/// when the core stopped, a spinner while it starts, a line once it runs.
class _CoreHero extends StatelessWidget {
  const _CoreHero(this.phase);

  static const _linkWidth = 32.0;

  final CoreStatus phase;

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    final appLocalizations = context.appLocalizations;
    final nodeFill = SurfaceLevel.floatingOf(colorScheme).colorOf(colorScheme);
    final (labelColor, coreFill, coreColor, coreLabel) = switch (phase) {
      CoreStatus.disconnected => (
        colorScheme.onErrorContainer,
        colorScheme.errorFill,
        colorScheme.onErrorFill,
        colorScheme.error,
      ),
      CoreStatus.connecting => (
        colorScheme.onPrimaryContainer,
        nodeFill,
        colorScheme.primary,
        colorScheme.onPrimaryContainer,
      ),
      CoreStatus.connected => (
        colorScheme.onSurfaceVariant,
        colorScheme.successFill,
        colorScheme.onSuccessFill,
        colorScheme.success,
      ),
    };
    final link = switch (phase) {
      CoreStatus.disconnected => SizedBox(
        width: _linkWidth,
        height: 2,
        child: CustomPaint(painter: _DashPainter(colorScheme.error)),
      ),
      CoreStatus.connecting => const SizedBox(
        width: _linkWidth,
        child: Center(child: ActivityIndicator(size: 16)),
      ),
      CoreStatus.connected => SizedBox(
        width: _linkWidth,
        height: 2,
        child: ColoredBox(color: colorScheme.success),
      ),
    };
    return Center(
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          _Node(
            glyph: AppGlyphs.devices,
            label: appLocalizations.app,
            fill: nodeFill,
            color: colorScheme.onSurfaceVariant,
            labelColor: labelColor,
          ),
          Padding(
            padding: EdgeInsets.only(bottom: _Node.labelRoom),
            child: link,
          ),
          _Node(
            glyph: AppGlyphs.cpu,
            label: appLocalizations.core,
            fill: coreFill,
            color: coreColor,
            labelColor: coreLabel,
            emphasized: phase != CoreStatus.connecting,
          ),
        ],
      ),
    );
  }
}

class _Node extends StatelessWidget {
  const _Node({
    required this.glyph,
    required this.label,
    required this.fill,
    required this.color,
    required this.labelColor,
    this.emphasized = false,
  });

  static const size = 44.0;
  static const _labelGap = 6.0;
  static final labelRoom = _labelGap + AppTextStyle.caption1.leading;

  final Glyph glyph;
  final String label;
  final Color fill;
  final Color color;
  final Color labelColor;
  final bool emphasized;

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      width: 64,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        spacing: _labelGap,
        children: [
          SizedBox.square(
            dimension: size,
            child: DecoratedBox(
              decoration: ShapeDecoration(color: fill, shape: AppShape.circle),
              child: Center(child: GlyphIcon(glyph, size: 22, color: color)),
            ),
          ),
          Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: AppTextStyle.caption1
                .of(context, emphasized: emphasized)
                .copyWith(color: labelColor),
          ),
        ],
      ),
    );
  }
}

class _DashPainter extends CustomPainter {
  const _DashPainter(this.color);

  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    const dash = 4.0;
    final paint = Paint()
      ..color = color
      ..strokeWidth = size.height
      ..strokeCap = StrokeCap.round;
    final y = size.height / 2;
    for (var x = dash / 2; x < size.width; x += dash * 2) {
      canvas.drawLine(Offset(x, y), Offset(x + dash / 2, y), paint);
    }
  }

  @override
  bool shouldRepaint(_DashPainter oldDelegate) => oldDelegate.color != color;
}

class _DownloadHero extends StatelessWidget {
  const _DownloadHero({required this.download});

  final UpdateDownloading download;

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    final total = download.total;
    final value = total > 0 ? download.received / total : null;
    const tabular = [FontFeature.tabularFigures()];
    return Center(
      child: SizedBox.square(
        dimension: 132,
        child: CustomPaint(
          painter: PercentRingPainter(
            value: value ?? 0,
            on: colorScheme.primary,
            off: colorScheme.primary.withValues(alpha: 0.22),
          ),
          child: Center(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  value == null
                      ? download.received.traffic.show
                      : '${(value * 100).floor()}%',
                  style: AppTextStyle.title1
                      .of(context, emphasized: true)
                      .copyWith(
                        color: colorScheme.onPrimaryContainer,
                        fontFeatures: tabular,
                      ),
                ),
                Text(
                  download.tag,
                  style: AppTextStyle.caption1
                      .of(context)
                      .copyWith(
                        color: colorScheme.onPrimaryContainer,
                        fontFeatures: tabular,
                      ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _ReadyHero extends StatelessWidget {
  const _ReadyHero({required this.tag, required this.onDiscard});

  final String tag;
  final VoidCallback onDiscard;

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    return Stack(
      children: [
        LiveStatusBadgeHero(
          color: colorScheme.successFill,
          glyph: AppGlyphs.check,
          glyphColor: colorScheme.onSuccessFill,
          chips: [
            LiveStatusHeroChip(
              installedVersionName(globalState.packageInfo.version),
              color: colorScheme.onSurfaceVariant,
            ),
            GlyphIcon(
              AppGlyphs.chevronForward,
              size: 16,
              color: colorScheme.onSuccessContainer,
            ),
            LiveStatusHeroChip(
              tag.replaceFirst(RegExp('^v'), ''),
              color: colorScheme.success,
              emphasized: true,
            ),
          ],
        ),
        PositionedDirectional(
          top: 8,
          end: 8,
          child: DashboardIconButton(
            glyph: AppGlyphs.close,
            tooltip: context.appLocalizations.cancel,
            onPressed: onDiscard,
          ),
        ),
      ],
    );
  }
}
