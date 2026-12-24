import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:prism_ui/prism_ui.dart';

import 'live_status.dart';
import 'live_status_list_hero.dart';

final class WarningsStatus extends LiveStatus {
  const WarningsStatus(this.groups, {super.preview});

  final List<List<ConfigWarning>> groups;

  @override
  bool get expands => true;

  @override
  String? pillNumber(int count) => count > 1 ? '$count' : '${groups.length}';

  @override
  LiveStatusPill pillOf(BuildContext context) {
    final colorScheme = context.colorScheme;
    return (
      fill: colorScheme.warningFill,
      content: colorScheme.onWarningFill,
      label: context.appLocalizations.configWarnings,
      glyph: const GlyphIcon(AppGlyphs.warning, fill: 1),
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
      hero: LiveStatusListHero(
        count: groups.length,
        rowOf: (index) => _rowOf(appLocalizations, groups[index]),
        listLinesOf: (index) => _namesOf(groups[index]),
        glyph: AppGlyphs.warning,
        glyphColor: colorScheme.warning,
        scope: scope,
      ),
      title: appLocalizations.configWarnings,
      body: appLocalizations.configWarningsCount(groups.length),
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

LiveStatusListRow _rowOf(AppLocalizations l10n, List<ConfigWarning> group) {
  final first = group.first;
  if (group.length == 1) return (text: first.message, detail: first.path);
  final nodes = group.every((item) => item.subject?.kind == 'node');
  return (
    text: first.statement,
    detail: nodes
        ? l10n.configWarningNodes(group.length)
        : l10n.configWarningPlaces(group.length),
  );
}

List<String> _namesOf(List<ConfigWarning> group) => group.length == 1
    ? const []
    : [for (final item in group) item.subject?.name ?? item.path];

List<LiveStatus> watchConfigWarningStatuses(WidgetRef ref) {
  final groups = ref.watch(liveConfigWarningGroupsProvider);
  return [if (groups.isNotEmpty) WarningsStatus(groups)];
}

const configWarningStatusPreviews = <LiveStatus>[
  WarningsStatus([
    [
      ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'proxies[3]',
        message:
            'Tokyo 01: ws-path is ignored: it was removed and ws-opts.path is not set, so the path is /',
        code: 'proxy_option',
        key: 'ws-path',
        subject: (kind: 'node', name: 'Tokyo 01'),
      ),
      ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'proxies[4]',
        message:
            'Tokyo 02: ws-path is ignored: it was removed and ws-opts.path is not set, so the path is /',
        code: 'proxy_option',
        key: 'ws-path',
        subject: (kind: 'node', name: 'Tokyo 02'),
      ),
      ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'proxies[5]',
        message:
            'Osaka 01: ws-path is ignored: it was removed and ws-opts.path is not set, so the path is /',
        code: 'proxy_option',
        key: 'ws-path',
        subject: (kind: 'node', name: 'Osaka 01'),
      ),
    ],
    [
      ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'proxies[12]',
        message: "relay-1: proxy type 'easytier' is not supported by this core",
      ),
    ],
    [
      ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'proxy-groups.Streaming',
        message:
            'every member is unsupported, connections through this group are refused',
      ),
    ],
    [
      ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'rules[48]',
        message: 'rule script [pick] not found, so the rule never matches',
      ),
    ],
    [
      ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'tun.exclude-uid-range',
        message:
            'key is not supported by this core and is ignored, so the TUN captures other traffic than the profile says',
      ),
    ],
  ], preview: 'warnings'),
];
