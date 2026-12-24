import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:prism_ui/prism_ui.dart';

import 'config_warnings_status.dart';
import 'live_status_builtin.dart';
import 'live_status_deck.dart';
import 'mitm_consent_status.dart';
import 'service_faults_status.dart';
import 'status_badge.dart';
import 'tailnet_status.dart';

/// What is happening now and still needs the user: one card each in the deck.
abstract class LiveStatus {
  const LiveStatus({this.preview});

  /// Set on a card the developer page shows, which may share its kind with
  /// another and whose actions do nothing.
  final String? preview;

  Object get key => preview ?? runtimeType;

  bool get confirms => false;

  /// Whether its card grows in place to show a list; see
  /// [LiveStatusCardScope.expansion].
  bool get expands => false;

  LiveStatusPill pillOf(BuildContext context);

  /// Laid over the bar button's lower corner.
  Widget? pillBadgeOf(BuildContext context) => null;

  String? pillNumber(int count) => count > 1 ? '$count' : null;

  /// The widest text [pillNumber] takes, whose width the button keeps.
  String? get pillSizer => null;

  LiveStatusCard cardOf(
    BuildContext context,
    WidgetRef ref,
    LiveStatusCardScope scope,
  );
}

typedef LiveStatusPill = ({
  Color? fill,
  Color? content,
  String label,
  Widget glyph,
});

typedef LiveStatusAction = ({
  String label,
  VoidCallback onPressed,
  Color background,
  Color foreground,
});

typedef LiveStatusAsk = ({
  String title,
  String body,
  String label,
  VoidCallback run,
});

typedef LiveStatusCard = ({
  Color tint,
  Widget hero,
  String title,
  String body,
  LiveStatusAction? action,
  LiveStatusAsk? ask,
});

class LiveStatusCardScope {
  const LiveStatusCardScope({
    required this.live,
    required this.ask,
    required this.neutral,
    required this.expansion,
    required this.listOpen,
    required this.toggleList,
    this.listScroll,
  });

  final bool live;

  final VoidCallback ask;

  final Color neutral;

  /// How far the card has grown toward its whole list, which its hero lays
  /// out to measure while [listScroll] is set.
  final Animation<double> expansion;

  final bool listOpen;

  final VoidCallback toggleList;

  final ScrollController? listScroll;

  VoidCallback effect(VoidCallback run) => live ? run : () {};
}

typedef WatchStatuses = List<LiveStatus> Function(WidgetRef ref);

typedef LiveStatusSource = ({WatchStatuses watch, List<LiveStatus> previews});

const liveStatusSources = <LiveStatusSource>[
  (watch: watchServiceFaultStatuses, previews: serviceFaultStatusPreviews),
  (watch: watchUpdateStatuses, previews: updateStatusPreviews),
  (watch: watchMitmConsentStatuses, previews: mitmConsentStatusPreviews),
  (watch: watchConfigWarningStatuses, previews: configWarningStatusPreviews),
  (watch: watchTailnetStatuses, previews: tailnetStatusPreviews),
];

bool _isRunningCore(LiveStatus status) =>
    status is CoreLiveStatus && status.phase == CoreStatus.connected;

List<LiveStatus> watchLiveStatuses(WidgetRef ref) {
  final separateCore = ref.watch(separateCoreProvider);
  final core = ref.watch(heldCoreStatusProvider);
  return [
    if (core == CoreStatus.disconnected ||
        separateCore && core == CoreStatus.connecting)
      CoreLiveStatus(
        core,
        serviceRunning: ref.watch(
          androidServiceViewProvider.select((s) => s.last?.run != null),
        ),
      ),
    for (final source in liveStatusSources) ...source.watch(ref),
    if (separateCore && core == CoreStatus.connected)
      const CoreLiveStatus(CoreStatus.connected),
  ];
}

void showLiveStatus(BuildContext context, WatchStatuses watch) {
  final navigator = Navigator.of(context);
  final overlay = navigator.overlay!.context.findRenderObject()! as RenderBox;
  final top = MediaQuery.paddingOf(context).top;
  final anchor = Rect.fromLTWH(overlay.size.width - 60, top + 8, 44, 44);
  unawaited(
    navigator.push(
      LiveStatusRoute(
        anchor: anchor,
        watch: watch,
        barrierColor: context.colorScheme.alertScrim,
        barrierLabel: context.appLocalizations.close,
      ),
    ),
  );
}

/// Opens the deck on one card of every kind, from the developer page.
void showLiveStatusPreview(BuildContext context) => showLiveStatus(
  context,
  (_) => [
    ...coreStatusPreviews,
    for (final source in liveStatusSources) ...source.previews,
    const CoreLiveStatus(CoreStatus.connected, preview: 'running'),
  ],
);

/// The dashboard's bar button: it wears the most important live status and
/// counts the rest. A running core alone shrinks it to a check, and with an
/// in-app core it is gone while nothing is happening.
class LiveStatusButton extends ConsumerWidget {
  const LiveStatusButton({super.key});

  void _open(BuildContext context) {
    final navigator = Navigator.of(context);
    final box = context.findRenderObject()! as RenderBox;
    final overlay = navigator.overlay!.context.findRenderObject()! as RenderBox;
    final anchor = box.localToGlobal(Offset.zero, ancestor: overlay) & box.size;
    unawaited(
      navigator.push(
        LiveStatusRoute(
          anchor: anchor,
          watch: watchLiveStatuses,
          barrierColor: context.colorScheme.alertScrim,
          barrierLabel: context.appLocalizations.close,
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final statuses = watchLiveStatuses(ref);
    final top = statuses.firstOrNull;
    return _FocusHandOff(
      leaving: top == null,
      child: FadeScaleBox(
        alignment: Alignment.centerRight,
        child: top == null
            ? const SizedBox.shrink()
            : _LiveStatusPill(
                key: const ValueKey(_LiveStatusPill),
                status: top,
                count: statuses.where((it) => !_isRunningCore(it)).length,
                onPressed: () => _open(context),
              ),
      ),
    );
  }
}

// A closing deck hands focus back to the button while it fades out, and once a
// focused node unmounts Flutter picks whichever node held focus before it.
class _FocusHandOff extends StatefulWidget {
  const _FocusHandOff({required this.leaving, required this.child});

  final bool leaving;
  final Widget child;

  @override
  State<_FocusHandOff> createState() => _FocusHandOffState();
}

class _FocusHandOffState extends State<_FocusHandOff> {
  final _node = FocusNode(canRequestFocus: false, skipTraversal: true);

  @override
  void didUpdateWidget(_FocusHandOff oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.leaving && !oldWidget.leaving) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _handOff());
    }
  }

  @override
  void dispose() {
    _node.dispose();
    super.dispose();
  }

  void _handOff() {
    if (!mounted || !widget.leaving) return;
    final focused = FocusManager.instance.primaryFocus;
    if (focused == null || !focused.ancestors.contains(_node)) return;
    focused.nextFocus();
  }

  @override
  Widget build(BuildContext context) => Focus(
    focusNode: _node,
    includeSemantics: false,
    descendantsAreTraversable: !widget.leaving,
    onFocusChange: (_) => _handOff(),
    child: widget.child,
  );
}

Widget _fillLayout(Widget? current, List<Widget> previous) => Stack(
  alignment: Alignment.center,
  fit: StackFit.expand,
  children: [...previous, ?current],
);

/// The top status's glyph and one number: an update's progress, or how many
/// statuses there are beside others; the cards say the rest. It is one button
/// for every status, easing between their looks.
class _LiveStatusPill extends StatelessWidget {
  static const _numberedPadding = EdgeInsets.symmetric(
    horizontal: TonalButtonTheme.filledHorizontalPadding,
  );

  const _LiveStatusPill({
    super.key,
    required this.status,
    required this.count,
    required this.onPressed,
  });

  final LiveStatus status;
  final int count;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final duration = context.motionDuration(commonDuration);
    final (:fill, :content, :label, :glyph) = status.pillOf(context);
    final shown = status.pillNumber(count);
    final iconOnly = shown == null;
    final glyphSize = _isRunningCore(status)
        ? TonalButtonSize.bar.icon
        : TonalButtonSize.section.icon;
    final padding = iconOnly
        ? EdgeInsets.symmetric(
            horizontal: (TonalButtonSize.bar.button - glyphSize) / 2,
          )
        : _numberedPadding;
    final style = statusBadgeStyle(
      context,
      background: iconOnly ? fill : fill ?? context.colorScheme.primary,
      foreground: content,
      glyphSize: glyphSize,
    );
    final badge = status.pillBadgeOf(context);
    return Stack(
      children: [
        Semantics(
          label: shown == null ? label : '$label, $shown',
          onTap: onPressed,
          excludeSemantics: true,
          button: true,
          child: Tooltip(
            message: appLocalizations.liveStatus,
            child: FilledButton(
              onPressed: onPressed,
              style: style,
              child: AnimatedSize(
                duration: duration,
                alignment: AlignmentDirectional.centerStart,
                child: Padding(
                  padding: padding,
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      SizedBox.square(
                        dimension: glyphSize,
                        child: AnimatedSwitcher(
                          duration: duration,
                          layoutBuilder: _fillLayout,
                          child: KeyedSubtree(
                            key: ValueKey((label, glyph.runtimeType)),
                            child: glyph,
                          ),
                        ),
                      ),
                      if (shown != null)
                        _PillNumber(shown, sizer: status.pillSizer),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
        Positioned.fill(
          child: IgnorePointer(
            child: AnimatedSwitcher(
              duration: duration,
              layoutBuilder: _fillLayout,
              child: KeyedSubtree(
                key: ValueKey(badge == null ? null : label),
                child: badge ?? const SizedBox.shrink(),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

class _PillNumber extends StatelessWidget {
  const _PillNumber(this.text, {this.sizer});

  final String text;
  final String? sizer;

  @override
  Widget build(BuildContext context) {
    const style = TextStyle(fontFeatures: [FontFeature.tabularFigures()]);
    return Padding(
      padding: const EdgeInsetsDirectional.only(start: 8),
      child: Stack(
        alignment: Alignment.centerRight,
        children: [
          if (sizer case final sizer?)
            Opacity(opacity: 0, child: Text(sizer, style: style)),
          Text(text, style: style),
        ],
      ),
    );
  }
}
