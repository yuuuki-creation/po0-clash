import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:prism_ui/prism_ui.dart';

import 'live_status.dart';
import 'live_status_card.dart';

final class MitmConsentStatus extends LiveStatus {
  const MitmConsentStatus(this.names, {super.preview});

  final List<String> names;

  @override
  LiveStatusPill pillOf(BuildContext context) {
    final colorScheme = context.colorScheme;
    return (
      fill: colorScheme.warningFill,
      content: colorScheme.onWarningFill,
      label: context.appLocalizations.mitmModulesTurnedOff,
      glyph: const GlyphIcon(AppGlyphs.puzzle, fill: 1),
    );
  }

  @override
  LiveStatusCard cardOf(
    BuildContext context,
    WidgetRef ref,
    LiveStatusCardScope scope,
  ) {
    final colorScheme = context.colorScheme;
    final appLocalizations = context.appLocalizations;
    return (
      tint: colorScheme.warningContainer,
      hero: _ConsentHero(names: names),
      title: appLocalizations.mitmModulesTurnedOff,
      body: names.length == 1
          ? appLocalizations.mitmModuleTurnedOffDesc(names.single)
          : appLocalizations.mitmModulesTurnedOffDesc(names.length),
      action: (
        label: appLocalizations.view,
        onPressed: scope.effect(() => unawaited(_reviewModules(context, ref))),
        background: colorScheme.warningFill,
        foreground: colorScheme.onWarningFill,
      ),
      ask: null,
    );
  }
}

/// Asks module by module, each as it stands when its turn comes, until the
/// card goes or a prompt is dismissed.
Future<void> _reviewModules(BuildContext context, WidgetRef ref) async {
  final ids = [
    for (final module in ref.read(mitmModulesToAgreeProvider)) module.id,
  ];
  for (final id in ids) {
    if (!context.mounted) {
      return;
    }
    final module = ref
        .read(mitmModulesToAgreeProvider)
        .where((item) => item.id == id)
        .firstOrNull;
    if (module != null && !await answerMitmModule(ref, module)) {
      return;
    }
  }
}

List<LiveStatus> watchMitmConsentStatuses(WidgetRef ref) {
  final awaitingConsent = ref.watch(mitmModulesToAgreeProvider);
  return [
    if (awaitingConsent.isNotEmpty)
      MitmConsentStatus([for (final module in awaitingConsent) module.name]),
  ];
}

const mitmConsentStatusPreviews = <LiveStatus>[
  MitmConsentStatus(['Ads', 'Scripts'], preview: 'consent'),
];

class _ConsentHero extends StatelessWidget {
  const _ConsentHero({required this.names});

  static const _shownNames = 2;

  final List<String> names;

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    final rest = names.length - _shownNames;
    return LiveStatusBadgeHero(
      color: colorScheme.warningFill,
      glyph: AppGlyphs.puzzle,
      glyphColor: colorScheme.onWarningFill,
      fill: 1,
      chips: [
        for (final text in [...names.take(_shownNames), if (rest > 0) '+$rest'])
          Flexible(
            child: LiveStatusHeroChip(
              text,
              color: colorScheme.onSurfaceVariant,
            ),
          ),
      ],
    );
  }
}
