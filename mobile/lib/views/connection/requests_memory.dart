import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

extension RequestsEntryExt on RequestsEntry {
  RequestsSegment get segment => switch (this) {
    RequestsEntry.activeConnections ||
    RequestsEntry.recentConnections => RequestsSegment.connections,
    RequestsEntry.dns => RequestsSegment.dns,
  };

  RecordFilterProps get filters => switch (this) {
    RequestsEntry.activeConnections => RecordFilterProps(
      status: ConnectionStatus.active.name,
    ),
    RequestsEntry.recentConnections ||
    RequestsEntry.dns => const RecordFilterProps(),
  };
}

void rememberRequestsView(
  WidgetRef ref,
  RequestsViewProps Function(RequestsViewProps view) change,
) {
  ref
      .read(appSettingProvider.notifier)
      .update(
        (state) => state.copyWith(requestsView: change(state.requestsView)),
      );
}

void rememberFilters<T extends Object, S extends Enum>(
  WidgetRef ref,
  RequestsSegment segment,
  ConditionFilterController<T, S> filters, {
  RequestsEntry? entry,
}) {
  filters.restore(
    entry != null && entry.segment == segment
        ? entry.filters
        : ref.read(appSettingProvider).requestsView.filtersOf(segment),
  );
  var shown = filters.props;
  filters.addListener(() {
    final previous = shown;
    final next = shown = filters.props;
    if (next == previous) {
      return;
    }
    rememberRequestsView(ref, (view) {
      final kept = view.filtersOf(segment);
      return view.copyWith(
        filters: {...view.filters, segment: _changed(kept, previous, next)},
      );
    });
  });
}

/// The conditions and the picked values change as one filter.
RecordFilterProps _changed(
  RecordFilterProps kept,
  RecordFilterProps previous,
  RecordFilterProps next,
) {
  final refiltered =
      !listEquals(previous.conditions, next.conditions) ||
      !listEquals(previous.facets, next.facets);
  return kept.copyWith(
    status: next.status == previous.status ? kept.status : next.status,
    order: next.order == previous.order ? kept.order : next.order,
    conditions: refiltered ? next.conditions : kept.conditions,
    facets: refiltered ? next.facets : kept.facets,
  );
}
