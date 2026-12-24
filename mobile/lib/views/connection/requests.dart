import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'capture_hosts.dart';
import 'capture_overview.dart';
import 'http_capture.dart';
import 'requests_connections.dart';
import 'requests_detail_pane.dart';
import 'requests_dns.dart';
import 'requests_memory.dart';

/// Every connection of this run, open or closed, newest first, and in a
/// segment of their own the DNS queries. The log the Core's events keep is
/// shown as it changes; polling the open connections adds their speeds and
/// settles what the events missed.
class RequestsView extends ConsumerStatefulWidget {
  final ScrollController? scrollController;

  /// What the page opens on, in place of what was last picked on it.
  final RequestsEntry? entry;
  final MitmQuery? httpQuery;

  const RequestsView({
    super.key,
    this.scrollController,
    this.entry,
    @visibleForTesting this.httpQuery,
  });

  @override
  ConsumerState<RequestsView> createState() => _RequestsViewState();
}

class _RequestsViewState extends ConsumerState<RequestsView>
    with
        WidgetsBindingObserver,
        ActivePollingMixin<RequestsView>,
        RouteMotionHoldMixin<RequestsView>,
        ConnectionCountersMixin<RequestsView> {
  late final ConnectionsSegmentController _connections;
  late final DnsSegmentController _dns;
  late final HttpSegmentController _http;
  ProviderSubscription<bool>? _httpVisibilitySubscription;

  var _query = '';
  late var _segment =
      widget.entry?.segment ??
      ref.read(appSettingProvider).requestsView.segment;

  /// Each segment shown so far, kept as it was left while another shows.
  final _bodies = <RequestsSegment, Widget>{};
  final _kept = <RequestsSegment, Offstage>{};
  final _scrollControllers = <RequestsSegment, ScrollController>{};

  BuildContext? _sheet;

  /// Whether the detail stands beside the list rather than in a sheet.
  var _split = false;

  @override
  void initState() {
    super.initState();
    if (_segment == RequestsSegment.http &&
        !_showsHttp(ref.read(patchClashConfigProvider))) {
      _segment = RequestsSegment.connections;
    }
    _connections = ConnectionsSegmentController(
      ref: ref,
      entry: widget.entry,
      isMounted: () => mounted,
      isShowing: () => isPageActive && _segment == RequestsSegment.connections,
      updateWhenRouteSettled: (update) =>
          updateWhenRouteSettled(update, key: RequestsSegment.connections),
      onSelectionGone: _closeSheet,
    );
    _dns = DnsSegmentController(
      ref: ref,
      entry: widget.entry,
      isMounted: () => mounted,
      isShowing: () => isPageActive && _segment == RequestsSegment.dns,
      updateWhenRouteSettled: (update) =>
          updateWhenRouteSettled(update, key: RequestsSegment.dns),
    );
    _http = HttpSegmentController(
      ref: ref,
      httpQuery: widget.httpQuery,
      isMounted: () => mounted,
    );
    _httpVisibilitySubscription = ref.listenManual(
      patchClashConfigProvider.select(_showsHttp),
      (_, shows) {
        if (!shows && _segment == RequestsSegment.http) {
          _setSegment(RequestsSegment.connections);
        }
      },
    );
  }

  @override
  void dispose() {
    _httpVisibilitySubscription?.close();
    _httpVisibilitySubscription = null;
    for (final controller in _scrollControllers.values) {
      if (controller != widget.scrollController) {
        controller.dispose();
      }
    }
    _connections.dispose();
    _dns.dispose();
    _http.dispose();
    super.dispose();
  }

  @override
  bool get showsConnectionTraffic => _segment == RequestsSegment.connections;

  @override
  Duration get pollInterval => const Duration(seconds: 1);

  @override
  Future<void> poll(PollGuard isCurrent) async {
    _connections.poll();
    if (_segment == RequestsSegment.http) {
      await _http.poll();
    }
  }

  void _setSegment(RequestsSegment segment) {
    if (segment == _segment) {
      return;
    }
    setState(() => _segment = segment);
    syncConnectionCounters();
    switch (segment) {
      case RequestsSegment.http:
        unawaited(_http.poll());
      case _:
        _catchUpShown();
    }
    _searchShown();
  }

  void _pickSegment(RequestsSegment segment) {
    _setSegment(segment);
    rememberRequestsView(ref, (view) => view.copyWith(segment: segment));
  }

  @override
  void didActivatePage() => updateWhenRouteSettled(_catchUpShown);

  void _catchUpShown() {
    switch (_segment) {
      case RequestsSegment.connections:
        _connections.catchUpIfBehind();
      case RequestsSegment.dns:
        _dns.catchUpIfBehind();
      case RequestsSegment.http:
        break;
    }
  }

  void _openConnection(TrackerInfo trackerInfo) {
    _setSegment(RequestsSegment.connections);
    _connections.selectId(trackerInfo.id);
  }

  void _search(String query) {
    _query = query;
    _searchShown();
  }

  /// A hidden segment takes the search when shown.
  void _searchShown() {
    switch (_segment) {
      case RequestsSegment.connections:
        _connections.search(_query);
      case RequestsSegment.dns:
        _dns.search(_query);
      case RequestsSegment.http:
        _http.search(_query);
    }
  }

  void _selectDns(DnsQuery dnsQuery) {
    if (ViewScope.isMobileOf(context, listen: false)) {
      showDnsQueryDetail(context, dnsQuery);
      return;
    }
    if (_dns.select(dnsQuery, split: _split)) {
      _showSelected();
    }
  }

  void _selectHttp(MitmExchangeSummary exchange) {
    if (ViewScope.isMobileOf(context, listen: false)) {
      showNestedSheet<void>(
        context,
        builder: (_) =>
            MitmExchangeView(id: exchange.id, showsConnection: true),
      );
      return;
    }
    if (_http.select(exchange, split: _split)) {
      _showSelected();
    }
  }

  void _showSelected() {
    if (!_split && _sheet == null) {
      _openSheet();
    }
  }

  void _select(TrackerInfo trackerInfo) {
    if (_connections.select(trackerInfo, split: _split)) {
      _showSelected();
    }
  }

  /// The selection of the segment shown, which closing the sheet drops.
  Future<void> _openSheet() async {
    final segment = _segment;
    final dnsQuery = _dns.selected.value;
    final httpId = _http.selected.value;
    await showNestedSheet<void>(
      context,
      builder: (context) {
        _sheet = context;
        return RequestsDetailSheet(
          segment: segment,
          menuActions: _connections.menuActions,
          selected: _connections.selected,
          rows: _connections.rows,
          dnsQuery: dnsQuery,
          httpId: httpId,
          detailTitle: connectionDetailTitle(context),
        );
      },
    );
    _sheet = null;
    if (mounted && !_split) {
      _dropSelectionsBut(null);
    }
  }

  void _dropSelectionsBut(RequestsSegment? kept) {
    if (kept != RequestsSegment.connections) {
      _connections.clearSelection();
    }
    if (kept != RequestsSegment.dns) {
      _dns.clearSelection();
    }
    if (kept != RequestsSegment.http) {
      _http.clearSelection();
    }
  }

  bool get _hasSelection => switch (_segment) {
    RequestsSegment.connections => _connections.selected.value != null,
    RequestsSegment.dns => _dns.selected.value != null,
    RequestsSegment.http => _http.selected.value != null,
  };

  void _closeSheet() {
    final sheet = _sheet;
    if (sheet != null && sheet.mounted) {
      SheetProvider.of(sheet)?.nestedNavigatorPop?.call();
    }
  }

  List<PopupMenuItem> _buildMenuItems({
    required bool hasActive,
    required bool offersCapture,
  }) {
    final appLocalizations = context.appLocalizations;
    final section = offersCapture ? const PopupMenuSection() : null;
    return [
      if (offersCapture)
        ...httpCaptureMenuItems(
          ref,
          appLocalizations,
          mitm: ref.watch(
            patchClashConfigProvider.select((state) => state.mitm),
          ),
        ),
      ...switch (_segment) {
        RequestsSegment.connections => [
          PopupMenuItem(
            label: appLocalizations.closeActiveConnections,
            danger: true,
            section: section,
            onPressed: hasActive
                ? () => _connections.closeActiveConnections(appLocalizations)
                : null,
          ),
        ],
        RequestsSegment.http => const <PopupMenuItem>[],
        RequestsSegment.dns => [
          PopupMenuItem(
            label: appLocalizations.clearDnsCache,
            section: section,
            onPressed: () => _dns.clearCache(appLocalizations),
          ),
        ],
      },
    ];
  }

  @override
  Widget build(BuildContext context) {
    final hasActive = ref.watch(
      requestsProvider.select((log) => log.activeCount > 0),
    );
    final showsHttp = ref.watch(patchClashConfigProvider.select(_showsHttp));
    final offersCapture = ref.watch(
      patchClashConfigProvider.select(_offersCapture),
    );
    final body = Stack(
      fit: StackFit.passthrough,
      children: [
        for (final segment in RequestsSegment.values)
          if (segment == _segment || _bodies.containsKey(segment))
            _keptSegment(segment),
      ],
    );
    final mobile = ViewScope.isMobileOf(context);
    return TrackerMenuScope(
      actions: _connections.menuActions,
      child: TrackerClock(
        child: WidthBuilder(
          builder: (context, width) {
            final split = !mobile && width >= RequestsSplitLayout.minWidth;
            if (split != _split) {
              _split = split;
              WidgetsBinding.instance.addPostFrameCallback(
                (_) => _settleDetail(),
              );
            }
            return _buildPage(
              body,
              mobile: mobile,
              split: split,
              hasActive: hasActive,
              showsHttp: showsHttp,
              offersCapture: offersCapture,
            );
          },
        ),
      ),
    );
  }

  /// A hidden segment's list keeps its place and its clock stops; one that
  /// follows the end leaves the changes it misses until it shows.
  Widget _keptSegment(RequestsSegment segment) {
    final shown = segment == _segment;
    if (_kept[segment] case final kept? when kept.offstage != shown) {
      return kept;
    }
    return _kept[segment] = Offstage(
      key: ValueKey(segment),
      offstage: !shown,
      child: ExcludeFocus(
        excluding: !shown,
        child: TickerMode(
          enabled: shown,
          child: _bodies[segment] ??= _buildSegment(segment),
        ),
      ),
    );
  }

  Widget _buildSegment(RequestsSegment segment) {
    // The segment the page opens on is built first.
    final scrollController = _scrollControllers[segment] =
        _scrollControllers.isEmpty
        ? widget.scrollController ?? sheetScrollController(context)
        : sheetScrollController(context);
    return switch (segment) {
      RequestsSegment.connections => ConnectionsSegmentList(
        controller: _connections,
        scrollController: scrollController,
      ),
      RequestsSegment.http => HttpSegmentList(
        controller: _http,
        scrollController: scrollController,
        onSelect: _selectHttp,
      ),
      RequestsSegment.dns => DnsQueryList(
        feed: _dns.feed,
        filters: _dns.filters,
        scrollController: scrollController,
        selected: _dns.selected,
        onSelect: _selectDns,
        onFollow: _dns.follow,
      ),
    };
  }

  /// The selection moves between the sheet and the pane as the page's width
  /// crosses where the pane fits.
  void _settleDetail() {
    if (!mounted) {
      return;
    }
    if (_split) {
      _closeSheet();
      return;
    }
    _dropSelectionsBut(_segment);
    if (_hasSelection && _sheet == null) {
      _openSheet();
    }
  }

  Widget _buildPage(
    Widget body, {
    required bool mobile,
    required bool split,
    required bool hasActive,
    required bool showsHttp,
    required bool offersCapture,
  }) {
    final list = mobile
        ? body
        : TrackerSelection(
            selected: _connections.selected,
            onSelect: _select,
            child: body,
          );
    final header = _RequestsHeader(
      segment: _segment,
      showsHttp: showsHttp,
      onChanged: _pickSegment,
      connectionsFilters: _connections.filters,
      httpFilters: _http.filters,
      dnsFilters: _dns.filters,
    );
    return Scaffold(
      title: PageLabel.requests.label,
      searchState: AppBarSearchState(onSearch: _search),
      header: split ? null : header,
      menuItems: _buildMenuItems(
        hasActive: hasActive,
        offersCapture: offersCapture,
      ),
      body: split
          ? RequestsSplitLayout(
              header: header,
              list: list,
              detail: RequestsDetailPane(
                segment: _segment,
                selected: _connections.selected,
                rows: _connections.rows,
                dnsSelected: _dns.selected,
                httpSelected: _http.selected,
                detailTitle: connectionDetailTitle(context),
                top: _headerTop,
                overview: CaptureOverview(
                  http: _http,
                  filter: switch (_segment) {
                    RequestsSegment.connections => HostFilter<TrackerInfo>(
                      _connections.filters,
                      ConnectionField.host,
                    ),
                    RequestsSegment.http => HostFilter<MitmExchangeSummary>(
                      _http.filters,
                      HttpField.host,
                    ),
                    RequestsSegment.dns => HostFilter<DnsQuery>(
                      _dns.filters,
                      DnsField.domain,
                    ),
                  },
                ),
                onOpenConnection: _openConnection,
              ),
            )
          : list,
    );
  }
}

class _RequestsHeader extends StatelessWidget {
  final RequestsSegment segment;
  final bool showsHttp;
  final ValueChanged<RequestsSegment> onChanged;
  final ConnectionFilterController connectionsFilters;
  final HttpFilterController httpFilters;
  final DnsFilterController dnsFilters;

  const _RequestsHeader({
    required this.segment,
    required this.showsHttp,
    required this.onChanged,
    required this.connectionsFilters,
    required this.httpFilters,
    required this.dnsFilters,
  });

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(top: _headerTop, bottom: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 12,
        children: [
          Padding(
            padding: EdgeInsets.symmetric(
              horizontal: context.listInsets.margin,
            ),
            child: SegmentedControl<RequestsSegment>(
              segments: [
                (
                  RequestsSegment.connections,
                  context.appLocalizations.connections,
                ),
                if (showsHttp) (RequestsSegment.http, 'HTTP'),
                (RequestsSegment.dns, 'DNS'),
              ],
              value: segment,
              onChanged: onChanged,
            ),
          ),
          switch (segment) {
            RequestsSegment.connections => ConditionFilterRow(
              controller: connectionsFilters,
              order: (context) =>
                  connectionOrderButton(context, connectionsFilters),
            ),
            RequestsSegment.http => ConditionFilterRow(controller: httpFilters),
            RequestsSegment.dns => ConditionFilterRow(controller: dnsFilters),
          },
        ],
      ),
    );
  }
}

bool _showsHttp(PatchClashConfig state) => httpCapturing(state);

bool _offersCapture(PatchClashConfig state) => state.mitm.enable;

const _headerTop = 4.0;
