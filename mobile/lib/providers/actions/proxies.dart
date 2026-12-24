part of '../action.dart';

class _DelayTestTarget {
  const _DelayTestTarget({
    required this.proxyName,
    required this.testUrl,
    required this.key,
  });

  final String proxyName;
  final String testUrl;
  final String key;
}

typedef _DelayTestBatch = ({List<Proxy> proxies, String? testUrl});

/// The tests queued or running, shared by every request until all have settled.
class _DelayWindow {
  final TaskPool pool = TaskPool(maxConcurrentDelayTests);
  final Map<String, Future<void>> probes = {};
  final Completer<void> cancelled = Completer<void>();
}

@Riverpod(keepAlive: true)
class ProxiesAction extends _$ProxiesAction {
  CoreController get _core => ref.read(coreHandlerProvider);

  _DelayWindow? _delayWindow;

  final Map<String, String> _pendingSelectedRollback = {};

  Future<void>? _groupBuild;

  Future<void>? _nextGroupBuild;

  /// Outlives a failed watch, so that the next reload reopens it.
  StreamSubscription<ProxyUpdate>? _groupsFeed;

  Completer<void> _groupsSnapshot = Completer<void>()..complete();

  @override
  void build() {
    ref.onDispose(() => _delayWindow?.cancelled.complete());
    ref.onDispose(closeGroupsFeed);
    ref.listen(coreStatusProvider, (_, next) {
      if (next != CoreStatus.connected) {
        cancelDelayTests();
      }
    });
  }

  void cancelDelayTests() {
    final window = _delayWindow;
    _delayWindow = null;
    window?.cancelled.complete();
    ref.read(pendingDelayTestsProvider.notifier).clear();
  }

  void openGroupsFeed() {
    ref.read(proxyWorkerProvider).onFailed = _recoverGroupsFeed;
    _watchGroups();
  }

  void closeGroupsFeed() {
    unawaited(_groupsFeed?.cancel());
    _groupsFeed = null;
    // A cancelled watch reports nothing more.
    _releaseGroupsWaiters();
  }

  /// A new watch lists at once what the open one reports only after a debounce.
  Future<void> reloadGroups() {
    if (_groupsFeed != null) {
      _watchGroups();
    }
    return groupsListed();
  }

  Future<void> groupsListed() async {
    await _groupsSnapshot.future;
    if (ref.mounted) {
      await updateGroups();
    }
  }

  void _watchGroups() {
    final updates = _core.api.watchProxies();
    unawaited(_groupsFeed?.cancel());
    if (_groupsSnapshot.isCompleted) {
      _groupsSnapshot = Completer<void>();
    }
    final worker = ref.read(proxyWorkerProvider);
    _groupsFeed = updates.listen(
      (update) {
        worker.apply(update);
        if (update is ProxiesReset) {
          _releaseGroupsWaiters();
        }
        unawaited(updateGroups());
      },
      onError: (Object error) {
        commonPrint.log(
          'proxies feed: ${compactError(error)}',
          logLevel: coreFailureLogLevel(error),
        );
        _releaseGroupsWaiters();
      },
      onDone: _releaseGroupsWaiters,
    );
  }

  void _releaseGroupsWaiters() {
    if (!_groupsSnapshot.isCompleted) {
      _groupsSnapshot.complete();
    }
  }

  void _recoverGroupsFeed(Object error) {
    if (_groupsFeed == null) {
      return;
    }
    commonPrint.log(
      'proxy worker failed, reopening proxies feed: ${compactError(error)}',
      logLevel: coreFailureLogLevel(error),
    );
    final worker = ref.read(proxyWorkerProvider);
    // Rearmed only by a good build: a snapshot that always fails would loop.
    worker
      ..onFailed = null
      ..onBuilt = () {
        worker
          ..onBuilt = null
          ..onFailed = _recoverGroupsFeed;
      };
    try {
      _watchGroups();
    } catch (reopenError) {
      commonPrint.log(
        'proxies feed reopen failed: ${compactError(reopenError)}',
        logLevel: coreFailureLogLevel(reopenError),
      );
    }
  }

  void updateGroupsDebounce([Duration? duration]) {
    debouncer.call(FunctionTag.updateGroups, updateGroups, duration: duration);
  }

  void changeProxyDebounce(String groupName, String proxyName) {
    _pendingSelectedRollback.putIfAbsent(
      groupName,
      () => _currentSelectedName(groupName),
    );
    ref
        .read(profilesActionProvider.notifier)
        .updateCurrentSelectedMap(groupName, proxyName);
    debouncer.call((FunctionTag.changeProxy, groupName), (
      String groupName,
      String proxyName,
    ) async {
      await changeProxy(groupName: groupName, proxyName: proxyName);
      updateGroupsDebounce();
    }, args: [groupName, proxyName]);
  }

  String _currentSelectedName(String groupName) {
    return ref.read(currentProfileProvider)?.selectedMap[groupName] ?? '';
  }

  /// One build at a time; a call ends with the first build begun after it.
  Future<void> updateGroups() {
    if (_nextGroupBuild case final next?) {
      return next;
    }
    final running = _groupBuild;
    if (running == null) {
      return _startGroupBuild();
    }
    return _nextGroupBuild = running.then((_) {
      _nextGroupBuild = null;
      return _startGroupBuild();
    });
  }

  Future<void> _startGroupBuild() =>
      _groupBuild = _buildGroups().whenComplete(() => _groupBuild = null);

  Future<void> _buildGroups() async {
    try {
      final sortType = ref.read(
        proxiesStyleSettingProvider.select((state) => state.sortType),
      );
      final DelayMap delayMap = sortType == ProxiesSortType.delay
          ? ref.read(delayDataSourceProvider)
          : const {};
      final groups = await ref
          .read(proxyWorkerProvider)
          .build(
            sortType: sortType,
            delayMap: delayMap,
            defaultTestUrl: ref.read(
              patchClashConfigProvider.select((state) => state.testUrl),
            ),
            selectedMap: ref.read(
              currentProfileProvider.select(
                (state) => state?.selectedMap ?? {},
              ),
            ),
          );
      if (groups == null || !ref.mounted) {
        return;
      }
      ref.read(groupsProvider.notifier).value = groups;
    } catch (e) {
      commonPrint.log(
        'updateGroups failed: $e',
        logLevel: coreFailureLogLevel(e),
      );
    }
  }

  void updateCurrentGroupName(String groupName) {
    final profile = ref.read(currentProfileProvider);
    if (profile == null || profile.currentGroupName == groupName) return;
    ref
        .read(profilesProvider.notifier)
        .put(profile.copyWith(currentGroupName: groupName));
  }

  void updateCurrentUnfoldSet(Set<String> value) {
    final currentProfile = ref.read(currentProfileProvider);
    if (currentProfile == null) return;
    ref
        .read(profilesProvider.notifier)
        .put(currentProfile.copyWith(unfoldSet: value));
  }

  void setDelays(Iterable<Delay> delays) {
    ref.read(delayDataSourceProvider.notifier).setDelays(delays);
  }

  Future<void> changeProxy({
    required String groupName,
    required String proxyName,
  }) async {
    final profilesAction = ref.read(profilesActionProvider.notifier);
    final rollbackName =
        _pendingSelectedRollback.remove(groupName) ??
        _currentSelectedName(groupName);
    profilesAction.updateCurrentSelectedMap(groupName, proxyName);
    final sync = ref.read(coreStateSyncProvider);
    final bool changed;
    sync.selectStarted(groupName);
    try {
      final result = await _core.api.selectProxy(groupName, proxyName);
      sync.selectEnded(groupName, result.seq);
      changed = result.changed;
    } catch (error) {
      commonPrint.log(
        'changeProxy($groupName -> $proxyName) failed: $error',
        logLevel: coreFailureLogLevel(error),
      );
      profilesAction.updateCurrentSelectedMap(groupName, rollbackName);
      sync.selectEnded(groupName, null);
      dialogs.showBanner(
        currentAppLocalizations.changeProxyFailedTip,
        level: BannerLevel.error,
      );
      return;
    }
    if (!changed) {
      return;
    }
    try {
      if (ref.read(appSettingProvider).closeConnections) {
        await _core.api.closeConnections();
      } else {
        await _core.api.resetNetwork();
      }
    } catch (error) {
      commonPrint.log(
        'changeProxy($groupName -> $proxyName) connection reset failed: $error',
        logLevel: coreFailureLogLevel(error),
      );
    }
    // After the reset, which closes the probes out through the tunnel too.
    ref.read(routeTrackerProvider.notifier).markPicked();
  }

  Future<void> updateProvider(
    ExternalProvider provider, {
    bool showLoading = false,
  }) async {
    final operation = showLoading
        ? ref
              .read(updatingKeysProvider.notifier)
              .start(provider.updatingKey, scope: UpdatingScope.core)
        : null;
    try {
      final clashProvidersAction = ref.read(
        clashProvidersActionProvider.notifier,
      );
      final ruleSet = await clashProvidersAction.remoteProviderOf(provider);
      if (ruleSet != null) {
        await clashProvidersAction.syncRemote(ruleSet);
      }
      await _core.api.updateProvider(provider.name);
      ref
          .read(providersProvider.notifier)
          .setProvider(await _core.api.getExternalProvider(provider.name));
    } finally {
      if (operation != null) {
        ref
            .read(updatingKeysProvider.notifier)
            .stop(provider.updatingKey, operation);
      }
    }
  }

  Future<void> sideLoadExternalProvider(
    ExternalProvider provider,
    String data, {
    bool showLoading = false,
  }) async {
    final operation = showLoading
        ? ref
              .read(updatingKeysProvider.notifier)
              .start(provider.updatingKey, scope: UpdatingScope.core)
        : null;
    try {
      await _core.api.sideLoadProvider(provider.name, data);
      ref
          .read(providersProvider.notifier)
          .setProvider(await _core.api.getExternalProvider(provider.name));
    } finally {
      if (operation != null) {
        ref
            .read(updatingKeysProvider.notifier)
            .stop(provider.updatingKey, operation);
      }
    }
  }

  Future<void> addToLocalProxies(String proxyName) async {
    final appLocalizations = currentAppLocalizations;
    final definition = await _core.api.proxyDefinition(proxyName);
    if (definition == null) {
      throw MessageException(
        appLocalizations.customIssueMissingProxies(proxyName),
      );
    }
    final (proxies, groupNames) = await (
      database.customProxiesDao.query().get(),
      database.proxyGroupsDao.names().get(),
    ).wait;
    final (:name, :added) = importProxy(
      definition,
      existing: [for (final proxy in proxies) proxy.definition],
      groupNames: groupNames.toSet(),
    );
    if (added == null) {
      dialogs.showBanner(appLocalizations.alreadyInLocalProxies(name));
      return;
    }
    final order = indexing.generateKeyBetween(
      proxies.map((proxy) => proxy.order).nonNulls.lastOrNull,
      null,
    );
    await database.customProxies.put(
      CustomProxy.fromDefinition(added).copyWith(order: order).toCompanion(),
    );
    dialogs.showBanner(appLocalizations.addedToLocalProxies(name));
  }

  /// A tap on one node does not wait behind the tests already queued.
  Future<void> proxyDelayTest(Proxy proxy, [String? testUrl]) {
    return _runDelayTests([
      (proxies: [proxy], testUrl: testUrl),
    ], queued: false);
  }

  Future<void> delayTest(List<Proxy> proxies, [String? testUrl]) async {
    await _runDelayTests([(proxies: proxies, testUrl: testUrl)]);
    ref.read(sortNumProvider.notifier).add();
  }

  Future<void> delayTestGroups(List<Group> groups) async {
    await _runDelayTests([
      for (final group in groups) (proxies: group.all, testUrl: group.testUrl),
    ]);
    ref.read(sortNumProvider.notifier).add();
  }

  Future<void> delayTestPageGroup(
    String groupName, {
    bool matchSearch = true,
  }) async {
    final group = ref.read(groupsProvider).getGroup(groupName);
    if (group == null) {
      return;
    }
    final testing = ref.read(delayTestingGroupsProvider.notifier);
    if (!testing.start(groupName)) {
      return;
    }
    try {
      final query = SearchQuery(
        matchSearch ? ref.read(queryProvider(QueryTag.proxies)) : '',
      );
      await delayTest(
        group.all.whereMatches(query, (proxy) => proxy.searchFields).toList(),
        group.testUrl,
      );
    } finally {
      testing.stop(groupName);
    }
  }

  List<_DelayTestTarget> _resolveDelayTestTargets(
    List<_DelayTestBatch> batches,
  ) {
    final groups = ref.read(groupsProvider);
    final selectedMap = ref.read(
      currentProfileProvider.select((state) => state?.selectedMap ?? {}),
    );
    final seen = <String>{};
    final targets = <_DelayTestTarget>[];
    for (final batch in batches) {
      final fallbackTestUrl = ref.read(realTestUrlProvider(batch.testUrl));
      for (final proxy in batch.proxies) {
        final state = computeRealSelectedProxyState(
          proxy.name,
          groups: groups,
          selectedMap: selectedMap,
        );
        if (state.proxyName.isEmpty) {
          continue;
        }
        final currentTestUrl = state.testUrl.takeFirstValid([fallbackTestUrl]);
        final key = delayTestKey(currentTestUrl, state.proxyName);
        if (!seen.add(key)) {
          continue;
        }
        targets.add(
          _DelayTestTarget(
            proxyName: state.proxyName,
            testUrl: currentTestUrl,
            key: key,
          ),
        );
      }
    }
    return targets;
  }

  Future<void> _runDelayTests(
    List<_DelayTestBatch> batches, {
    bool queued = true,
  }) async {
    final targets = _resolveDelayTestTargets(batches);
    if (targets.isEmpty) {
      return;
    }
    final window = _delayWindow ??= _DelayWindow();
    final pending = ref.read(pendingDelayTestsProvider.notifier);
    final timeout = ref.read(appSettingProvider).delayTestTimeout;
    final added = [
      for (final target in targets)
        if (!window.probes.containsKey(target.key)) target,
    ];
    pending.queue(added.map((target) => target.key));
    for (final target in added) {
      Future<void> probe() => _probeDelay(window, target, timeout);
      final settled = queued ? window.pool.run(probe) : probe();
      window.probes[target.key] = settled.whenComplete(() {
        window.probes.remove(target.key);
        if (window.cancelled.isCompleted) {
          return;
        }
        pending.finish(target.key);
        if (window.probes.isEmpty) {
          _delayWindow = null;
        }
      });
    }
    await Future.wait([
      for (final target in targets) window.probes[target.key]!,
    ]);
  }

  Future<void> _probeDelay(
    _DelayWindow window,
    _DelayTestTarget target,
    int timeout,
  ) async {
    if (window.cancelled.isCompleted) {
      return;
    }
    ref.read(pendingDelayTestsProvider.notifier).start(target.key);
    try {
      final result = await _core.api.testDelay(
        target.proxyName,
        url: target.testUrl,
        timeout: timeout,
        abort: window.cancelled.future,
      );
      if (!window.cancelled.isCompleted) {
        ref.read(delayDataSourceProvider.notifier).setDelay(delayOf(result));
      }
    } catch (error) {
      if (window.cancelled.isCompleted) {
        return;
      }
      commonPrint.log(
        'Delay test failed for ${target.proxyName}: $error',
        logLevel: coreFailureLogLevel(error),
      );
      if (error is CoreMethodException && error.isCoreUnavailable) {
        cancelDelayTests();
      }
    }
  }
}
