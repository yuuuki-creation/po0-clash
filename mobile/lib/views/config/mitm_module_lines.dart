import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/views/config/mitm_hosts.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:path/path.dart' as p;

import 'mitm_module_actions.dart';

typedef MitmShownLine = ({String text, String? issue, MitmLineView? view});

String mitmCountLabel(
  AppLocalizations appLocalizations,
  int invalid,
  int count,
) => invalid == 0
    ? appLocalizations.itemsCount(count)
    : appLocalizations.invalidOfCount(invalid, count);

class MitmModuleHostsView extends StatelessWidget {
  const MitmModuleHostsView({
    super.key,
    required this.title,
    required this.hosts,
  });

  final String title;
  final List<MitmHostRow> hosts;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      title: title,
      body: PrismListView(
        padding: context.listInsets.page().copyWith(
          top: context.contentTopPadding,
          bottom: 16 + context.bottomInset,
        ),
        itemCount: hosts.length,
        itemBuilder: (context, index) => ItemPositionProvider(
          position: ItemPosition.get(index, hosts.length),
          child: MitmHostRowItem(hosts[index], title: title),
        ),
      ),
    );
  }
}

MitmShownLine mitmRuleLine(MitmModuleRule rule, String? refused) =>
    (text: _ruleText(rule), issue: refused, view: null);

String _ruleText(MitmModuleRule rule) => [
  rule.rule,
  rule.policy.name,
  if (rule.noResolve) 'no-resolve',
  if (rule.requiresResolve) 'requires-resolve',
].join(',');

final _requestRulePattern = RegExp(r'(^|\()\s*(URL-REGEX|USER-AGENT),');

/// A rule decided by the request a session decrypts.
bool isMitmRequestRule(MitmModuleRule rule) =>
    _requestRulePattern.hasMatch(rule.rule);

/// A routing rule as the module's reader wrote it, or null for a line whose
/// type, payload or target [Rule.parse] would have to guess.
Rule? _moduleRule(String line) {
  final type = line.split(',').first.trim().toUpperCase();
  if (!RuleAction.values.any((action) => action.value == type)) {
    return null;
  }
  final rule = Rule.parse(line, id: 0);
  if (rule.realTarget == null ||
      rule.ruleAction != RuleAction.MATCH && rule.realContent == null) {
    return null;
  }
  return rule;
}

class MitmModuleLinesView extends StatelessWidget {
  const MitmModuleLinesView({
    super.key,
    required this.title,
    required this.lines,
    this.notes = false,
    this.rules = false,
    this.ruleSets = const {},
    this.menuItemsOf,
  });

  final String title;

  /// Each line with why the Core skips it, or with [notes] why the module's
  /// reader left it out, and how the Core reads one it applies.
  final List<MitmShownLine> lines;
  final bool notes;
  final bool rules;
  final Map<String, Map<String, Object?>> ruleSets;
  final List<PopupMenuItem> Function(MitmShownLine line)? menuItemsOf;

  Color? _issueColor(BuildContext context) =>
      notes ? null : context.colorScheme.error;

  void _showLine(BuildContext context, String line, String? issue) =>
      showMitmLine(title, line, issue, _issueColor(context));

  /// A rule set the module's reader named after a hash shows where it reads
  /// from instead.
  Rule _shownRule(Rule rule) {
    if (rule.ruleAction != RuleAction.RULE_SET) {
      return rule;
    }
    final source = switch (ruleSets[rule.ruleProvider]) {
      {'url': final String url} => url,
      {'path': final String path} => p.basename(path),
      _ => null,
    };
    return source == null ? rule : rule.copyWith(ruleProvider: source);
  }

  Widget _ruleRow(BuildContext context, String line, String? issue) {
    if (_moduleRule(line) case final rule?) {
      return RuleItem(
        rule: _shownRule(rule),
        invalidMessageOf: (_) => issue,
        meshOutbounds: const [],
        onEdit: (_) => _showLine(context, line, issue),
      );
    }
    return DecorationListItem(
      minVerticalPadding: 0,
      invalid: issue != null,
      title: Text(
        line,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: DefaultTextStyle.of(context).style.toJetBrainsMono,
      ),
      subtitle: switch (issue) {
        final issue? => Text(
          issue,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(color: context.colorScheme.error),
        ),
        null => null,
      },
      onPressed: () => _showLine(context, line, issue),
    );
  }

  Widget _lineRow(BuildContext context, MitmShownLine line) {
    return MitmTaskRunning(
      view: line.view,
      builder: (running) => ContextMenuRegion(
        menuItems: menuItemsOf?.call(line),
        child: switch (line.view) {
          final view? => _viewRow(
            context,
            line.text,
            view,
            line.issue,
            running,
          ),
          null => _rawRow(context, line.text, line.issue, running),
        },
      ),
    );
  }

  Widget _viewRow(
    BuildContext context,
    String line,
    MitmLineView view,
    String? issue,
    bool running,
  ) {
    final parts = _MitmLineParts.of(context, view);
    final codeStyle = AppTextStyle.subheadline.of(context).toJetBrainsMono;
    return DecorationListItem(
      title: Text(
        parts.primary,
        maxLines: _primaryLines,
        overflow: TextOverflow.ellipsis,
        style: parts.code ? codeStyle : null,
      ),
      subtitle: parts.details.isEmpty && issue == null
          ? null
          : Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                for (final detail in parts.details)
                  Text(
                    detail,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: context.listCaptionStyle.toJetBrainsMono,
                  ),
                if (issue != null)
                  Text(issue, style: TextStyle(color: _issueColor(context))),
              ],
            ),
      trailing: running
          ? const ActivityIndicator(size: 24)
          : parts.tag == null
          ? null
          : Text(parts.tag!, style: codeStyle.copyWith(color: parts.tagColor)),
      onPressed: () => _showLine(context, line, issue),
    );
  }

  Widget _rawRow(
    BuildContext context,
    String line,
    String? issue,
    bool running,
  ) {
    return DecorationListItem(
      title: Text(
        line,
        maxLines: _shownLines,
        overflow: TextOverflow.ellipsis,
        style: AppTextStyle.subheadline.of(context).toJetBrainsMono,
      ),
      subtitle: issue == null
          ? null
          : Text(
              issue,
              style: notes
                  ? context.listCaptionStyle
                  : TextStyle(color: _issueColor(context)),
            ),
      invalid: !notes && issue != null,
      trailing: running ? const ActivityIndicator(size: 24) : null,
      onPressed: () => _showLine(context, line, issue),
    );
  }

  static const _shownLines = 3;
  static const _primaryLines = 2;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      title: title,
      body: PrismListView(
        padding: context.listInsets.page().copyWith(
          top: context.contentTopPadding,
          bottom: 16 + context.bottomInset,
        ),
        itemCount: lines.length,
        itemExtent: rules ? ruleItemHeight : null,
        itemBuilder: (context, index) {
          final line = lines[index];
          return ItemPositionProvider(
            position: ItemPosition.get(index, lines.length),
            child: rules
                ? ContextMenuRegion(
                    menuItems: menuItemsOf?.call(line),
                    child: _ruleRow(context, line.text, line.issue),
                  )
                : _lineRow(context, line),
          );
        },
      ),
    );
  }
}

const _requiresBodyKey = 'requires-body';
const _timeoutKey = 'timeout';
const _contentTypeHeader = 'Content-Type';

List<String> _mapLocalHeaderLines(MitmMapLocalView view) {
  final headers = view.headers;
  final at = headers.indexWhere(
    (header) => header.name.toLowerCase() == _contentTypeHeader.toLowerCase(),
  );
  if (headers.isEmpty) {
    return [
      if (view.contentType.isNotEmpty)
        '$_contentTypeHeader: ${view.contentType}',
    ];
  }
  final shown = headers[at < 0 ? 0 : at];
  return [
    if (at < 0 && view.contentType.isNotEmpty)
      '$_contentTypeHeader: ${view.contentType}',
    [
      '${shown.name}: ${shown.value}',
      if (headers.length > 1) '+${headers.length - 1}',
    ].join('  '),
  ];
}

String _seconds(int ms) => ms % 1000 == 0 ? '${ms ~/ 1000}s' : '${ms / 1000}s';

/// A line the Core reads, laid out as a rule row is: what it matches on top,
/// what it does below, and the kind of action at the trailing edge.
class _MitmLineParts {
  const _MitmLineParts({
    required this.primary,
    this.code = true,
    this.details = const [],
    this.tag,
    this.tagColor,
  });

  final String primary;
  final bool code;
  final List<String> details;
  final String? tag;
  final Color? tagColor;

  factory _MitmLineParts.of(BuildContext context, MitmLineView view) {
    final appLocalizations = context.appLocalizations;
    final colorScheme = context.colorScheme;
    String phase(String phase) => phase == 'response'
        ? appLocalizations.response
        : appLocalizations.request;
    List<String> heads(String? request, String? response) => [
      if (request != null) 'request-head $request',
      if (response != null) 'response-head $response',
    ];
    return switch (view) {
      MitmUrlRewriteView(
        :final pattern,
        :final action,
        :final replacement,
        :final requestHead,
      ) =>
        _MitmLineParts(
          primary: pattern,
          details: [
            if (replacement != null) '→ $replacement',
            ...heads(requestHead, null),
          ],
          tag: action,
          tagColor: action.startsWith('reject')
              ? colorScheme.warning
              : colorScheme.tertiary,
        ),
      final MitmHeaderRewriteView view => _MitmLineParts(
        primary: view.pattern,
        details: [
          [
            view.action,
            if (view.name case final name?)
              view.value != null || view.regex != null ? '$name:' : name,
            ?view.value,
            if (view.regex case final regex?) '$regex → ${view.replacement}',
          ].join(' '),
          ...heads(view.requestHead, view.responseHead),
        ],
        tag: phase(view.phase),
      ),
      final MitmBodyRewriteView view => _MitmLineParts(
        primary: view.pattern,
        details: [
          if (view.jq case final jq?)
            'jq $jq'
          else if (view.replacements case [final first, ...final rest])
            [
              '${first.regex} → ${first.replacement}',
              if (rest.isNotEmpty) '+${rest.length}',
            ].join('  '),
          ...heads(view.requestHead, view.responseHead),
        ],
        tag: phase(view.phase),
      ),
      final MitmMapLocalView view => _MitmLineParts(
        primary: view.pattern,
        details: [
          switch (view.dataType) {
            'text' || 'file' when view.data.isNotEmpty => view.data,
            final dataType => dataType,
          },
          ..._mapLocalHeaderLines(view),
          ...heads(view.requestHead, null),
        ],
        tag: view.status?.toString() ?? view.dataType,
      ),
      final MitmScriptView view => _MitmLineParts(
        primary: view.name,
        code: false,
        details: [
          ?(view.pattern ?? view.cronexp ?? view.event),
          if (view.path.isNotEmpty) view.path,
          if ([
                if (view.requiresBody) _requiresBodyKey,
                if (view.timeoutMs case final ms?)
                  '$_timeoutKey ${_seconds(ms)}',
              ]
              case final flags when flags.isNotEmpty)
            flags.join('  '),
        ],
        tag: switch (view.kind) {
          'httpRequest' => appLocalizations.request,
          'httpResponse' => appLocalizations.response,
          'cron' => appLocalizations.mitmScriptCron,
          'event' => appLocalizations.mitmScriptEvent,
          'rule' => appLocalizations.rule,
          'dns' => appLocalizations.mitmScriptDns,
          _ => appLocalizations.mitmScriptGeneric,
        },
      ),
      MitmHostsView(:final entries) => _MitmLineParts._entries(
        appLocalizations,
        colorScheme,
        [for (final entry in entries) (mitmHostText(entry), entry.exclude)],
      ),
      MitmSourcesView(:final entries) => _MitmLineParts._entries(
        appLocalizations,
        colorScheme,
        [for (final entry in entries) (entry.network, entry.exclude)],
      ),
    };
  }

  /// One entry carries its exclusion as the tag; several keep the `-` they
  /// are written with.
  factory _MitmLineParts._entries(
    AppLocalizations appLocalizations,
    ColorScheme colorScheme,
    List<(String, bool)> entries,
  ) {
    if (entries case [(final entry, final exclude)]) {
      return _MitmLineParts(
        primary: entry,
        tag: exclude ? appLocalizations.mitmExcluded : null,
        tagColor: colorScheme.warning,
      );
    }
    return _MitmLineParts(
      primary: [
        for (final (entry, exclude) in entries) exclude ? '-$entry' : entry,
      ].join(', '),
    );
  }
}
