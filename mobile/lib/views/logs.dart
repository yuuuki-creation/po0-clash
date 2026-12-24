import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

class LogListController extends ValueNotifier<LogsState> {
  LogListController() : super(const LogsState());

  void search(String query) {
    value = value.copyWith(query: query);
  }

  void setLogs(List<Log> logs) {
    if (identical(logs, value.logs)) {
      return;
    }
    value = value.copyWith(
      logs: value.autoScrollToEnd
          ? logs
          : retainTrimmedHead(value.logs, logs, pausedMaxLogsLength),
    );
  }

  void setAutoScrollToEnd(bool autoScrollToEnd) {
    value = value.copyWith(autoScrollToEnd: autoScrollToEnd);
  }

  void resumeAutoScrollToEnd(List<Log> logs) {
    value = value.copyWith(autoScrollToEnd: true, logs: logs);
  }
}

enum _LogStatus { all, error, warning, info, debug }

extension on _LogStatus {
  LogLevel? get level => switch (this) {
    _LogStatus.all => null,
    _LogStatus.error => LogLevel.error,
    _LogStatus.warning => LogLevel.warning,
    _LogStatus.info => LogLevel.info,
    _LogStatus.debug => LogLevel.debug,
  };

  bool holds(Log log) => level == null || log.logLevel == level;

  String get label => level?.name ?? currentAppLocalizations.connectionsAll;
}

ConditionFilterController<Log, _LogStatus> _logFilters() =>
    ConditionFilterController(
      facets: logFacets,
      statuses: _LogStatus.values,
      fields: const [],
      labelOf: (status) => status.label,
      statusHolds: (status, log) => status.holds(log),
      showsText: (count) => count,
      valuesInText: (field) => field,
      conditionTip: () => '',
    );

const _cellInset = 10.0;

const _tableRowHeight = 40.0;

const _tableCorner = 12.0;

@immutable
class LogTable {
  final List<TableColumn> columns;
  final List<double> widths;

  const LogTable(this.columns, this.widths);
}

List<TableColumn> _logColumns(BuildContext context) {
  final appLocalizations = context.appLocalizations;
  return [
    TableColumn('time', appLocalizations.time, width: 100),
    TableColumn('level', appLocalizations.logLevel, width: 104),
    TableColumn('source', appLocalizations.source, width: 152),
    TableColumn('content', appLocalizations.content, flex: 1),
  ];
}

class LogsView extends ConsumerStatefulWidget {
  const LogsView({super.key});

  @override
  ConsumerState<LogsView> createState() => _LogsViewState();
}

class _LogsViewState extends ConsumerState<LogsView>
    with RouteMotionHoldMixin<LogsView>, TableColumnWidthsMixin<LogsView> {
  final _listController = LogListController();
  final _filters = _logFilters();
  final _selected = ValueNotifier<Log?>(null);
  late final ScrollController _scrollController;
  late final _physics = FollowEndScrollPhysics(
    isFollowing: () => _listController.value.autoScrollToEnd,
  );
  LogTable? _table;
  ({
    double width,
    Map<String, double> overrides,
    AppLocalizations appLocalizations,
  })?
  _tableKey;
  var _pageActive = true;
  var _behind = false;

  @override
  String get tableId => 'logs';

  @override
  void initState() {
    super.initState();
    _scrollController = sheetScrollController(context);
    _setLogs(ref.read(logsProvider).list);
    ref.listenManual(logsProvider.select((state) => state.revision), (_, _) {
      updateLogsThrottler();
    });
  }

  List<PopupMenuItem> _buildMenuItems(BuildContext context, LogLevel logLevel) {
    final appLocalizations = context.appLocalizations;
    return [
      PopupMenuItem(
        glyph: AppGlyphs.export,
        label: appLocalizations.exportLogs,
        onPressed: _handleExport,
      ),
      PopupMenuItem(
        glyph: AppGlyphs.sliders,
        label: appLocalizations.logLevel,
        subtitle: logLevel.name,
        subItems: [
          for (final option in LogLevel.values)
            PopupMenuItem(
              label: option.name,
              checked: option == logLevel,
              onPressed: () => ref
                  .read(patchClashConfigProvider.notifier)
                  .update((state) => state.copyWith(logLevel: option)),
            ),
        ],
      ),
    ];
  }

  @override
  void dispose() {
    _listController.dispose();
    _filters.dispose();
    _selected.dispose();
    _scrollController.dispose();
    super.dispose();
  }

  Future<void> _handleExport() async {
    final appLocalizations = context.appLocalizations;
    final res = await globalState.safeRun<bool>(() async {
      return ref.read(logsProvider.notifier).exportLogs();
    }, title: appLocalizations.exportLogs);
    if (res != true) return;
    unawaited(
      dialogs.showAlert(
        title: appLocalizations.tip,
        message: TextSpan(text: appLocalizations.exportSuccess),
      ),
    );
  }

  void _setLogs(List<Log> logs) {
    _listController.setLogs(logs);
    _filters.offer(_listController.value.logs);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _pageActive = isPageActiveOf(context);
    if (_pageActive && _behind) {
      _behind = false;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          updateWhenRouteSettled(() => _setLogs(ref.read(logsProvider).list));
        }
      });
    }
  }

  void updateLogsThrottler() {
    throttler.call(FunctionTag.logs, () {
      if (!mounted) {
        return;
      }
      if (!_pageActive && _listController.value.autoScrollToEnd) {
        _behind = true;
        return;
      }
      updateWhenRouteSettled(() => _setLogs(ref.read(logsProvider).list));
    }, duration: renderThrottleDuration);
  }

  Future<void> _open(Log log) async {
    _selected.value = log;
    await _showLogDetail(context, log);
    if (mounted && identical(_selected.value, log)) {
      _selected.value = null;
    }
  }

  /// Kept while the width, the dragged widths and the locale stay, so the
  /// rows built with it are not built again.
  LogTable _tableOf(BuildContext context, double width) {
    final table = _table;
    final key = _tableKey;
    final appLocalizations = context.appLocalizations;
    final sameText = identical(key?.appLocalizations, appLocalizations);
    if (table != null &&
        key != null &&
        sameText &&
        key.width == width &&
        identical(key.overrides, columnWidths)) {
      return table;
    }
    final columns = table != null && sameText
        ? table.columns
        : _logColumns(context);
    _tableKey = (
      width: width,
      overrides: columnWidths,
      appLocalizations: appLocalizations,
    );
    return _table = LogTable(
      columns,
      tableColumnWidths(columns, width, columnWidths),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Consumer(
      builder: (context, ref, _) {
        final logLevel = ref.watch(
          patchClashConfigProvider.select((state) => state.logLevel),
        );
        return WidthBuilder(
          builder: (context, width) {
            final mobile = ViewScope.isMobileOf(context);
            final insets = context.listInsets;
            final available = mobile ? null : width - 2 * insets.margin;
            return Scaffold(
              keywords: _filters.keywords,
              menuItems: _buildMenuItems(context, logLevel),
              searchState: AppBarSearchState(onSearch: _listController.search),
              title: context.appLocalizations.logs,
              header: Padding(
                padding: const EdgeInsets.only(top: 4, bottom: 12),
                child: ConditionFilterRow(
                  controller: _filters,
                  statusTabs: !mobile,
                  addsConditions: false,
                ),
              ),
              body: Builder(
                builder: (context) => _buildBody(context, available),
              ),
            );
          },
        );
      },
    );
  }

  Widget _buildBody(BuildContext context, double? available) {
    final appLocalizations = context.appLocalizations;
    return ListenableBuilder(
      listenable: Listenable.merge([_listController, _filters]),
      builder: (context, _) {
        final state = _listController.value;
        final logs = _filters.apply(state.list);
        final table = available == null ? null : _tableOf(context, available);
        final bottomInset = context.bottomInset;
        final padding = context.listInsets.page(bottom: 16 + bottomInset);
        return NullStatusSwitcher(
          isEmpty: logs.isEmpty,
          isSearching: state.isSearching || _filters.narrowsPastStatus,
          nullStatus: NullStatus(
            illustration: NullStatusIllustration.logs,
            label: appLocalizations.nullTip(appLocalizations.logs),
          ),
          child: table == null
              ? _buildList(state, logs, null, padding)
              : _buildTable(context, state, logs, table, bottomInset),
        );
      },
    );
  }

  Widget _buildTable(
    BuildContext context,
    LogsState state,
    List<Log> logs,
    LogTable table,
    double bottomInset,
  ) {
    final margin = context.listInsets.margin;
    return Padding(
      padding: EdgeInsets.fromLTRB(margin, 0, margin, 12 + bottomInset),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _LogTableHeader(
            table: table,
            onResize: (boundary, delta) =>
                resizeColumn(table.columns, table.widths, boundary, delta),
            onResizeEnd: saveColumnWidths,
            onReset: resetColumnWidths,
          ),
          Expanded(
            child: _buildList(
              state,
              logs,
              table,
              const EdgeInsets.only(top: 2),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildList(
    LogsState state,
    List<Log> logs,
    LogTable? table,
    EdgeInsetsGeometry padding,
  ) {
    return Align(
      alignment: Alignment.topCenter,
      child: FloatingScrollbar(
        controller: _scrollController,
        hintBuilder: (fraction) {
          final index = (fraction * (logs.length - 1)).round();
          return logs[index].dateTime;
        },
        child: ScrollToEndBox(
          onCancelToEnd: () {
            _listController.setAutoScrollToEnd(false);
          },
          onResumeToEnd: () {
            _listController.resumeAutoScrollToEnd(ref.read(logsProvider).list);
            _filters.offer(_listController.value.logs);
          },
          controller: _scrollController,
          enable: state.autoScrollToEnd,
          child: RecordFeedList<Log>(
            physics: _physics,
            reverse: true,
            shrinkWrap: true,
            grouped: table == null,
            controller: _scrollController,
            padding: padding,
            items: logs,
            keyOf: ObjectKey.new,
            estimatedItemExtent: table == null ? 72 : _tableRowHeight,
            itemBuilder: (log, striped, _) => MemoBuilder(
              inputs: [log, table, striped],
              builder: (_) => RecordSelected<Log>(
                selected: _selected,
                holds: (selected) => identical(selected, log),
                builder: (_, selected) => LogItem(
                  log: log,
                  table: table,
                  striped: striped,
                  selected: selected,
                  onPressed: () => _open(log),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _LogTableHeader extends StatelessWidget {
  final LogTable table;
  final void Function(int boundary, double delta) onResize;
  final VoidCallback onResizeEnd;
  final VoidCallback onReset;

  const _LogTableHeader({
    required this.table,
    required this.onResize,
    required this.onResizeEnd,
    required this.onReset,
  });

  @override
  Widget build(BuildContext context) {
    final style = AppTextStyle.footnote
        .of(context, emphasized: true)
        .copyWith(color: context.colorScheme.onSurfaceVariant);
    final shape = AppShape.all(_tableCorner);
    return DecoratedBox(
      decoration: ShapeDecoration(
        color: context.raisedSurfaceLevel.colorOf(context.colorScheme),
        shape: shape,
      ),
      child: TableColumnResizer(
        columns: table.columns,
        widths: table.widths,
        onResize: onResize,
        onResizeEnd: onResizeEnd,
        onReset: onReset,
        child: TableCells(
          columns: table.columns,
          widths: table.widths,
          height: _tableRowHeight,
          inset: 0,
          cells: [
            for (final column in table.columns)
              RecordHeaderCell(
                label: column.label,
                end: column.end,
                style: style,
                inset: _cellInset,
                descending: null,
                onTap: null,
              ),
          ],
        ),
      ),
    );
  }
}

RecordTone _toneOf(LogLevel level) => switch (level) {
  LogLevel.warning => RecordTone.warning,
  LogLevel.error => RecordTone.error,
  LogLevel.info || LogLevel.debug || LogLevel.silent => RecordTone.neutral,
};

String _timeOf(Log log) {
  final dateTime = log.dateTime;
  final space = dateTime.lastIndexOf(' ');
  return space < 0 ? dateTime : dateTime.substring(space + 1);
}

String _sourceOf(LogPayload payload) {
  final route = payload.route;
  if (route != null && route.sourceDetail.isNotEmpty) {
    return route.sourceDetail;
  }
  return payload.tag;
}

class LogItem extends StatelessWidget {
  final Log log;
  final LogTable? table;

  final bool striped;
  final bool selected;
  final VoidCallback onPressed;

  const LogItem({
    super.key,
    required this.log,
    required this.onPressed,
    this.table,
    this.striped = false,
    this.selected = false,
  });

  @override
  Widget build(BuildContext context) {
    final table = this.table;
    final row = table == null
        ? _buildLines(context)
        : _buildCells(context, table);
    return ContextMenuRegion(
      menuBuilder: (context) => [
        copyMenuItem(context.appLocalizations.copy, _copyText(log)),
      ],
      child: selected ? RecordSelectedRow(child: row) : row,
    );
  }

  Widget _buildCells(BuildContext context, LogTable table) {
    final secondary = AppTextStyle.subheadline
        .of(context)
        .copyWith(color: context.colorScheme.onSurfaceVariant);
    final payload = log.parsed;
    return PressSurface(
      fill: striped
          ? context.raisedSurfaceLevel.colorOf(context.colorScheme)
          : const Color(0x00000000),
      shape: AppShape.all(_tableCorner),
      onPressed: onPressed,
      child: DefaultTextStyle.merge(
        style: AppTextStyle.subheadline.of(context),
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        child: TableCells(
          columns: table.columns,
          widths: table.widths,
          height: _tableRowHeight,
          inset: _cellInset,
          cells: [
            Text(_timeOf(log), style: secondary.toTabular),
            if (_toneOf(log.logLevel) == RecordTone.neutral)
              Text(log.logLevel.name, style: secondary)
            else
              _LevelChip(log.logLevel),
            Text(_sourceOf(payload), style: secondary),
            _LogContent(
              payload: payload,
              tone: _toneOf(log.logLevel),
              singleLine: true,
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildLines(BuildContext context) {
    final secondary = AppTextStyle.caption1
        .of(context)
        .copyWith(color: context.colorScheme.onSurfaceVariant);
    final payload = log.parsed;
    final tone = _toneOf(log.logLevel);
    return DecorationListItem(
      isSelected: selected,
      alignment: ListRowAlignment.top,
      onPressed: onPressed,
      title: Row(
        spacing: 8,
        children: [
          Text(_timeOf(log), style: secondary.toTabular),
          RecordLabel(label: log.logLevel.name, tone: tone),
          Expanded(
            child: Text(
              _sourceOf(payload),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              textAlign: TextAlign.end,
              style: secondary,
            ),
          ),
        ],
      ),
      subtitle: Padding(
        padding: const EdgeInsets.only(top: 4),
        child: _LogContent(payload: payload, tone: tone, singleLine: false),
      ),
    );
  }
}

/// A level's label at the size of a table's text, which a chip's own size
/// leaves looking light beside it.
class _LevelChip extends StatelessWidget {
  final LogLevel level;

  const _LevelChip(this.level);

  @override
  Widget build(BuildContext context) {
    final tone = _toneOf(level);
    return DecoratedBox(
      decoration: ShapeDecoration(
        color: tone.labelContainerColor(context),
        shape: AppShape.sm,
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
        child: Text(
          level.name,
          maxLines: 1,
          style: AppTextStyle.footnote
              .of(context, emphasized: true)
              .copyWith(color: tone.labelColor(context)),
        ),
      ),
    );
  }
}

class _LogContent extends StatelessWidget {
  final LogPayload payload;
  final RecordTone tone;
  final bool singleLine;

  const _LogContent({
    required this.payload,
    required this.tone,
    required this.singleLine,
  });

  @override
  Widget build(BuildContext context) {
    final colorScheme = context.colorScheme;
    final primary = AppTextStyle.subheadline.of(context);
    final secondary = (singleLine ? primary : AppTextStyle.footnote.of(context))
        .copyWith(color: colorScheme.onSurfaceVariant);
    final route = payload.route;
    if (route == null) {
      return Text(
        payload.message,
        maxLines: singleLine ? 1 : 3,
        overflow: TextOverflow.ellipsis,
        style: primary.copyWith(color: colorScheme.onSurface),
      );
    }
    final routing = <InlineSpan>[
      if (route.error.isNotEmpty)
        TextSpan(
          text: '${route.error}  ',
          style: secondary.copyWith(color: tone.accentColor(context)),
        ),
      if (route.rule.isNotEmpty)
        TextSpan(text: '${route.rule} → ', style: secondary),
      TextSpan(
        text: route.proxy,
        style: (singleLine ? AppTextStyle.subheadline : AppTextStyle.footnote)
            .of(context, emphasized: true)
            .copyWith(color: colorScheme.primary),
      ),
    ];
    final destination = TextSpan(
      text: route.destination,
      style: primary.copyWith(color: colorScheme.onSurface),
    );
    if (singleLine) {
      return Text.rich(
        TextSpan(
          children: [
            destination,
            const TextSpan(text: '   '),
            ...routing,
          ],
        ),
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 2,
      children: [
        Text.rich(destination, maxLines: 1, overflow: TextOverflow.ellipsis),
        Text.rich(
          TextSpan(children: routing),
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
        ),
      ],
    );
  }
}

String _copyText(Log log) =>
    '${log.dateTime} [${log.logLevel.name}] ${log.payload}';

Future<void> _showLogDetail(BuildContext context, Log log) {
  final appLocalizations = context.appLocalizations;
  return showNestedSheet<void>(
    context,
    builder: (context) => Scaffold(
      title: appLocalizations.details(appLocalizations.log),
      iconActions: [
        IconButtonData(
          glyph: AppGlyphs.copy,
          tooltip: appLocalizations.copy,
          onPressed: () => _copyLog(context, log),
        ),
      ],
      body: ListTextScope(
        scale: ListTextScale.compact,
        child: _LogDetailView(log: log),
      ),
    ),
  );
}

Future<void> _copyLog(BuildContext context, Log log) async {
  final copySuccess = context.appLocalizations.copySuccess;
  await Clipboard.setData(ClipboardData(text: _copyText(log)));
  dialogs.showBanner(copySuccess);
}

class _LogDetailView extends StatelessWidget {
  final Log log;

  const _LogDetailView({required this.log});

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final payload = log.parsed;
    final route = payload.route;
    return SectionsView(
      bottom: 20,
      children: [
        generateSection(
          title: appLocalizations.basicInfo,
          items: [
            DetailRow.text(title: appLocalizations.time, value: log.dateTime),
            DetailRow.text(
              title: appLocalizations.logLevel,
              value: log.logLevel.name,
            ),
            if (payload.tag.isNotEmpty)
              DetailRow.text(
                title: appLocalizations.source,
                value: payload.tag,
              ),
          ],
        ),
        if (route != null)
          generateSection(
            title: appLocalizations.connections,
            items: [
              DetailRow.text(
                title: appLocalizations.target,
                value: route.destination,
              ),
              if (route.sourceDetail.isNotEmpty)
                DetailRow.text(
                  title: appLocalizations.app,
                  value: route.sourceDetail,
                ),
              if (route.rule.isNotEmpty)
                DetailRow.text(title: appLocalizations.rule, value: route.rule),
              DetailRow.text(
                title: appLocalizations.outboundExit,
                value: route.proxy,
              ),
              if (route.error.isNotEmpty)
                DetailRow.text(
                  title: appLocalizations.error,
                  value: route.error,
                ),
            ],
          ),
        generateSection(
          title: appLocalizations.content,
          items: [
            DecorationListItem(
              minVerticalPadding: 14,
              title: SelectableText(log.payload),
            ),
          ],
        ),
      ],
    );
  }
}
