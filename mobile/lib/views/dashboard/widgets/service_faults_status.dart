import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:prism_ui/prism_ui.dart';

import 'live_status.dart';
import 'live_status_list_hero.dart';

final class ServiceFaultsStatus extends LiveStatus {
  const ServiceFaultsStatus(this.faults, {super.preview});

  final List<ServiceFault> faults;

  @override
  bool get expands => true;

  @override
  String? pillNumber(int count) => count > 1 ? '$count' : '${faults.length}';

  @override
  LiveStatusPill pillOf(BuildContext context) {
    final colorScheme = context.colorScheme;
    return (
      fill: colorScheme.errorFill,
      content: colorScheme.onErrorFill,
      label: context.appLocalizations.serviceFaults,
      glyph: const GlyphIcon(AppGlyphs.error, fill: 1),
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
      tint: colorScheme.errorContainer,
      hero: LiveStatusListHero(
        count: faults.length,
        rowOf: (index) => (
          text: faults[index].serviceLabel,
          detail: faults[index].reasonLabel,
        ),
        glyph: AppGlyphs.error,
        glyphColor: colorScheme.error,
        scope: scope,
      ),
      title: appLocalizations.serviceFaults,
      body: faults.length == 1
          ? '${faults.single.serviceLabel}\n${faults.single.reasonLabel}'
          : appLocalizations.serviceFaultsCount(faults.length),
      action: (
        label: scope.listOpen
            ? appLocalizations.showLess
            : appLocalizations.viewAll,
        onPressed: scope.effect(scope.toggleList),
        background: scope.neutral,
        foreground: colorScheme.onSurface,
      ),
      ask: null,
    );
  }
}

List<LiveStatus> watchServiceFaultStatuses(WidgetRef ref) {
  final faults = ref.watch(serviceFaultsProvider);
  return [if (faults.isNotEmpty) ServiceFaultsStatus(faults)];
}

const serviceFaultStatusPreviews = <LiveStatus>[
  ServiceFaultsStatus([
    ServiceFault(
      service: FaultService.mixed,
      address: '127.0.0.1:7890',
      reason: FaultReason.addressInUse,
      message: 'Address already in use (os error 48)',
    ),
    ServiceFault(
      service: FaultService.dns,
      address: '0.0.0.0:53',
      reason: FaultReason.permissionDenied,
      message: 'Permission denied (os error 13)',
    ),
  ], preview: 'faults'),
];
