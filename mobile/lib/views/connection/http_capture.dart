import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'requests_memory.dart';

bool httpCapturing(PatchClashConfig state) => state.mitm.capturesHttp;

/// No listed host and no module to list one: capture records nothing.
bool httpCaptureHasNoHost(PatchClashConfig state, bool hasModule) =>
    !hasModule && state.mitm.hostname.every((line) => line.startsWith('-'));

void _update(WidgetRef ref, Mitm Function(Mitm) update) {
  ref
      .read(patchClashConfigProvider.notifier)
      .update((state) => state.copyWith(mitm: update(state.mitm)));
}

List<PopupMenuItem> httpCaptureMenuItems(
  WidgetRef ref,
  AppLocalizations appLocalizations, {
  required Mitm mitm,
}) {
  final limit = mitm.captureLimit;
  return [
    PopupMenuItem(
      label: appLocalizations.turnOn,
      subtitle: appLocalizations.httpCaptureMemoryOnly,
      checked: mitm.capture,
      section: PopupMenuSection(title: appLocalizations.httpCapture),
      onPressed: () => _update(ref, (state) => state.copyWith(capture: true)),
    ),
    PopupMenuItem(
      label: appLocalizations.turnOff,
      checked: !mitm.capture,
      onPressed: () => _update(ref, (state) => state.copyWith(capture: false)),
    ),
    PopupMenuItem(
      label: appLocalizations.httpCaptureLimit,
      subtitle: '$limit',
      subItems: [
        for (final option
            in mitmCaptureOptions.contains(limit)
                ? mitmCaptureOptions
                : ([...mitmCaptureOptions, limit]..sort()))
          PopupMenuItem(
            label: '$option',
            checked: option == limit,
            onPressed: () =>
                _update(ref, (state) => state.copyWith(captureEntries: option)),
          ),
      ],
    ),
  ];
}

class HttpSegmentController {
  final WidgetRef _ref;
  final MitmQuery? _httpQuery;
  final bool Function() _isMounted;

  final feed = HttpRequestFeed();
  final filters = httpFilters();
  final selected = ValueNotifier<int?>(null);
  ProviderSubscription<bool>? _capturingSubscription;
  ProviderSubscription<CoreStatus>? _coreStatusSubscription;

  List<MitmExchangeSummary>? _offered;
  var _runs = 0;

  HttpSegmentController({
    required WidgetRef ref,
    required MitmQuery? httpQuery,
    required bool Function() isMounted,
  }) : _ref = ref,
       _httpQuery = httpQuery,
       _isMounted = isMounted {
    rememberFilters(ref, RequestsSegment.http, filters);
    feed.addListener(_offer);
    _capturingSubscription = _ref.listenManual(
      patchClashConfigProvider.select(httpCapturing),
      (_, capturing) {
        if (!capturing) {
          selected.value = null;
          feed.reset();
          feed.hovered = false;
        }
      },
    );
    _coreStatusSubscription = _ref.listenManual(coreStatusProvider, (
      previous,
      next,
    ) {
      if (previous == CoreStatus.connected && next != CoreStatus.connected) {
        feed.reset();
        selected.value = null;
      }
    });
  }

  CoreController get _core => _ref.read(coreHandlerProvider);

  Future<void> poll() async {
    final query =
        _httpQuery ??
        (_ref.read(coreStatusProvider) == CoreStatus.connected
            ? _core.api.queryMitmExchanges
            : null);
    if (query == null || !httpCapturing(_ref.read(patchClashConfigProvider))) {
      return;
    }
    try {
      await feed.read(query);
    } catch (error) {
      commonPrint.log(
        'queryMitmExchanges error: $error',
        logLevel: coreFailureLogLevel(error),
      );
    }
    if (!_isMounted()) {
      return;
    }
    final restarted = feed.runs != _runs;
    _runs = feed.runs;
    final current = selected.value;
    if (current != null &&
        (restarted || !feed.items.any((item) => item.id == current))) {
      selected.value = null;
    }
  }

  void search(String query) => feed.search(query);

  bool select(MitmExchangeSummary exchange, {required bool split}) {
    if (split && selected.value == exchange.id) {
      selected.value = null;
      return false;
    }
    selected.value = exchange.id;
    return true;
  }

  void clearSelection() => selected.value = null;

  void dispose() {
    _capturingSubscription?.close();
    _capturingSubscription = null;
    _coreStatusSubscription?.close();
    _coreStatusSubscription = null;
    feed
      ..removeListener(_offer)
      ..dispose();
    filters.dispose();
    selected.dispose();
  }

  void _offer() {
    final shown = feed.items;
    if (identical(shown, _offered)) {
      return;
    }
    _offered = shown;
    filters.offer(shown);
  }
}

class HttpSegmentList extends ConsumerWidget {
  final HttpSegmentController controller;
  final ScrollController scrollController;
  final ValueChanged<MitmExchangeSummary> onSelect;

  const HttpSegmentList({
    super.key,
    required this.controller,
    required this.scrollController,
    required this.onSelect,
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final hasModule = ref.watch(
      mitmModulesProvider.select(
        (state) => state.value?.any((module) => module.enabled) == true,
      ),
    );
    final noHost = ref.watch(
      patchClashConfigProvider.select(
        (state) => httpCaptureHasNoHost(state, hasModule),
      ),
    );
    return HttpRequestList(
      feed: controller.feed,
      filters: controller.filters,
      scrollController: scrollController,
      selected: controller.selected,
      onSelect: onSelect,
      emptyDescription: noHost ? appLocalizations.httpCaptureNoHosts : null,
    );
  }
}
