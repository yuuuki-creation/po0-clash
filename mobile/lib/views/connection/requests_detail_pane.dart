import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/views/dashboard/style.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

const _detailMinWidth = 480.0;
const _listWidth = 392.0;
const _detailMargin = EdgeInsetsDirectional.fromSTEB(4, 0, 12, 12);

/// The bar spans both panes; the list keeps its header to itself, and the
/// pane beside it starts level with the header.
class RequestsSplitLayout extends StatelessWidget {
  static final minWidth = _listWidth + RequestsDetailPane.minWidth;

  final Widget header;
  final Widget list;
  final Widget detail;

  const RequestsSplitLayout({
    super.key,
    required this.header,
    required this.list,
    required this.detail,
  });

  @override
  Widget build(BuildContext context) {
    final barInset = MediaQuery.paddingOf(context).top;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(
          width: _listWidth,
          child: Padding(
            padding: EdgeInsets.only(top: barInset),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                header,
                Expanded(
                  child: MediaQuery.removePadding(
                    context: context,
                    removeTop: true,
                    child: FloatingBarScope(
                      inset: 0,
                      child: TopInsetScope(inset: 0, child: list),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
        Expanded(child: detail),
      ],
    );
  }
}

/// The selection of [segment] shown in a narrow-desktop side sheet.
class RequestsDetailSheet extends StatelessWidget {
  final RequestsSegment segment;
  final TrackerMenuActions menuActions;
  final ValueListenable<int?> selected;
  final ConnectionRows rows;
  final DnsQuery? dnsQuery;
  final int? httpId;
  final String detailTitle;

  const RequestsDetailSheet({
    super.key,
    required this.segment,
    required this.menuActions,
    required this.selected,
    required this.rows,
    required this.dnsQuery,
    required this.httpId,
    required this.detailTitle,
  });

  @override
  Widget build(BuildContext context) => switch (segment) {
    RequestsSegment.connections => TrackerMenuScope(
      actions: menuActions,
      child: TrackerClock(
        child: TrackerInfoDetailSheet(
          selected: selected,
          rows: rows,
          title: detailTitle,
        ),
      ),
    ),
    RequestsSegment.dns => DnsQueryDetailSheet(dnsQuery: dnsQuery!),
    RequestsSegment.http => MitmExchangeView(
      id: httpId!,
      showsConnection: true,
    ),
  };
}

class RequestsDetailPane extends StatelessWidget {
  static final minWidth =
      _detailMinWidth + _detailMargin.start + _detailMargin.end;

  final RequestsSegment segment;
  final ValueListenable<int?> selected;
  final ConnectionRows rows;
  final ValueListenable<DnsQuery?> dnsSelected;
  final ValueListenable<int?> httpSelected;
  final String detailTitle;
  final double top;
  final Widget overview;
  final ValueChanged<TrackerInfo> onOpenConnection;

  const RequestsDetailPane({
    super.key,
    required this.segment,
    required this.selected,
    required this.rows,
    required this.dnsSelected,
    required this.httpSelected,
    required this.detailTitle,
    required this.top,
    required this.overview,
    required this.onOpenConnection,
  });

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([selected, dnsSelected, httpSelected]),
      builder: (context, _) {
        final dnsQuery = dnsSelected.value;
        final httpId = httpSelected.value;
        final detail = switch (segment) {
          RequestsSegment.connections when selected.value != null =>
            TrackerSelectedDetail(
              selected: selected,
              rows: rows,
              title: detailTitle,
            ),
          RequestsSegment.http when httpId != null => MitmExchangeView(
            key: ValueKey(httpId),
            id: httpId,
            inPane: true,
            showsConnection: true,
            onOpenConnection: onOpenConnection,
          ),
          RequestsSegment.dns when dnsQuery != null => DnsQueryDetailView(
            key: ObjectKey(dnsQuery),
            dnsQuery: dnsQuery,
            onOpenConnection: onOpenConnection,
          ),
          _ => null,
        };
        return Padding(
          padding: EdgeInsets.only(
            top: MediaQuery.paddingOf(context).top + top,
            bottom: context.bottomInset,
          ),
          child: Padding(
            padding: _detailMargin,
            child: detail == null ? overview : _DetailCard(detail),
          ),
        );
      },
    );
  }
}

class _DetailCard extends StatelessWidget {
  final Widget detail;

  const _DetailCard(this.detail);

  @override
  Widget build(BuildContext context) {
    final level = context.raisedSurfaceLevel;
    return ClipRSuperellipse(
      borderRadius: AppRadius.all(AppCorner.xxl),
      child: ColoredBox(
        color: level.colorOf(context.colorScheme),
        child: SurfaceScope(
          level: level,
          child: MediaQuery.removePadding(
            context: context,
            removeTop: true,
            removeBottom: true,
            child: BottomInsetScope(
              inset: 0,
              child: TopInsetScope(
                inset: LargeCardInsets.wide.top,
                child: Padding(
                  padding: EdgeInsets.symmetric(
                    horizontal:
                        LargeCardInsets.wide.left - context.listInsets.margin,
                  ),
                  child: detail,
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
