import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'requests_memory.dart';

class DnsSegmentController {
  final WidgetRef _ref;
  final bool Function() _isMounted;
  final bool Function() _isShowing;
  final void Function(VoidCallback) _updateWhenRouteSettled;

  final feed = DnsQueryFeed();
  final filters = dnsFilters();
  final selected = ValueNotifier<DnsQuery?>(null);
  late final _refreshTag = (FunctionTag.dnsQueries, this);
  ProviderSubscription<int>? _queriesSubscription;

  List<DnsQuery>? _offered;
  var _behind = false;

  DnsSegmentController({
    required WidgetRef ref,
    required RequestsEntry? entry,
    required bool Function() isMounted,
    required bool Function() isShowing,
    required void Function(VoidCallback) updateWhenRouteSettled,
  }) : _ref = ref,
       _isMounted = isMounted,
       _isShowing = isShowing,
       _updateWhenRouteSettled = updateWhenRouteSettled {
    rememberFilters(ref, RequestsSegment.dns, filters, entry: entry);
    feed.addListener(_offer);
    _setQueries(_ref.read(dnsQueriesProvider).list);
    _queriesSubscription = _ref.listenManual(
      dnsQueriesProvider.select((state) => state.revision),
      (_, _) {
        throttler.call(_refreshTag, () {
          if (!_isMounted()) {
            return;
          }
          _updateWhenRouteSettled(() {
            if (!_isMounted()) {
              return;
            }
            _setQueries(_ref.read(dnsQueriesProvider).list);
          });
        }, duration: renderThrottleDuration);
      },
    );
  }

  CoreController get _core => _ref.read(coreHandlerProvider);

  void follow() {
    feed.following = true;
    _setQueries(_ref.read(dnsQueriesProvider).list);
  }

  void catchUpIfBehind() {
    if (!_behind) {
      return;
    }
    _behind = false;
    _setQueries(_ref.read(dnsQueriesProvider).list);
  }

  void search(String query) => feed.search(query);

  bool select(DnsQuery dnsQuery, {required bool split}) {
    if (split && identical(selected.value, dnsQuery)) {
      selected.value = null;
      return false;
    }
    selected.value = dnsQuery;
    return true;
  }

  void clearSelection() => selected.value = null;

  Future<void> clearCache(AppLocalizations appLocalizations) async {
    var cleared = false;
    try {
      await _core.api.clearDnsCache();
      cleared = true;
    } catch (error) {
      commonPrint.log(
        'clearDnsCache error: $error',
        logLevel: coreFailureLogLevel(error),
      );
    }
    if (!_isMounted()) {
      return;
    }
    dialogs.showBanner(
      cleared
          ? appLocalizations.dnsCacheCleared
          : appLocalizations.clearDnsCacheFailed,
      level: cleared ? BannerLevel.success : BannerLevel.error,
    );
  }

  void dispose() {
    throttler.cancel(_refreshTag);
    _queriesSubscription?.close();
    _queriesSubscription = null;
    feed
      ..removeListener(_offer)
      ..dispose();
    filters.dispose();
    selected.dispose();
  }

  void _setQueries(List<DnsQuery> dnsQueries) {
    if (!_isShowing() && feed.following) {
      _behind = true;
      return;
    }
    feed.offer(dnsQueries);
  }

  void _offer() {
    final shown = feed.items;
    if (identical(shown, _offered)) {
      return;
    }
    _offered = shown;
    filters.offer(shown);
    final current = selected.value;
    if (current != null && !shown.any((query) => identical(query, current))) {
      selected.value = null;
    }
  }
}
