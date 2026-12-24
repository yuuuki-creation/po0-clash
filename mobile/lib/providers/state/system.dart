part of '../state.dart';

@riverpod
ConfigPatch updateParams(Ref ref) {
  final authentication = ref.watch(
    networkSettingProvider.select((state) => state.authentication),
  );
  final options = ref.watch(coreOptionsProvider);
  final hostCredential = ref.watch(hostCredentialProvider);
  final tunDisabled = ref.watch(
    tunAuthorizationStateProvider.select((state) => state is TunDisabled),
  );
  final trafficStatistics = ref.watch(
    appSettingProvider.select((state) => state.trafficStatistics),
  );
  final developerBuild = ref.watch(isDeveloperBuildProvider);
  return ref.watch(
    patchClashConfigProvider.select(
      (state) => configPatchOf(
        effectiveConfigOf(
          state,
          trafficStatistics: trafficStatistics,
          tunAllowed: !tunDisabled,
          developerBuild: developerBuild,
        ),
        authentication: authentication.credentials,
        hostCredential: hostCredential,
        options: options,
      ),
    ),
  );
}

@riverpod
CoreOptions coreOptions(Ref ref) {
  final (:testUrl, :mitmCapture) = ref.watch(
    patchClashConfigProvider.select(
      (state) => (testUrl: state.testUrl, mitmCapture: state.mitm.capture),
    ),
  );
  final (:checkCertificate, :delayTestTimeout) = ref.watch(
    appSettingProvider.select(
      (state) => (
        checkCertificate: state.checkCertificate,
        delayTestTimeout: state.delayTestTimeout,
      ),
    ),
  );
  return CoreOptions(
    testUrl: testUrl,
    skipCertVerify: !checkCertificate,
    delayTestTimeout: delayTestTimeout,
    mitmCapture: mitmCapture,
  );
}

@riverpod
ConfigInputs configInputs(Ref ref) {
  final network = ref.watch(
    networkSettingProvider.select(
      (state) => (
        appendSystemDns: state.appendSystemDns,
        bypassPrivateRoute: state.bypassPrivateRoute,
        authentication: state.authentication,
      ),
    ),
  );
  return ConfigInputs(
    patchConfig: ref.watch(patchClashConfigProvider),
    appendSystemDns: network.appendSystemDns,
    bypassPrivateRoute: network.bypassPrivateRoute,
    authentication: network.authentication,
    tailscale: ref.watch(tailscaleSettingProvider),
  );
}

@riverpod
ConfigInputs setupPatch(Ref ref) {
  return ref.watch(
    configInputsProvider.select(
      (inputs) => inputs.copyWith(
        patchConfig: inputs.patchConfig.setupOnly,
        authentication: defaultAuthenticationProps,
        // Android's VPN service takes it on its next start instead.
        bypassPrivateRoute: system.isDesktop && inputs.bypassPrivateRoute,
      ),
    ),
  );
}

@riverpod
TrayState trayState(Ref ref) {
  final isStart = ref.watch(runTimeProvider.select((state) => state != null));
  final systemProxy = ref.watch(
    networkSettingProvider.select((state) => state.systemProxy),
  );
  final clashConfig = ref.watch(
    patchClashConfigProvider.select(
      (state) => (
        mode: state.mode,
        mixedPort: state.mixedPort,
        tunEnable: state.tun.enable,
      ),
    ),
  );
  final appSetting = ref.watch(
    appSettingProvider.select(
      (state) => (
        autoLaunch: state.autoLaunch,
        showTrayTitle: state.showTrayTitle,
        monochromeTrayIcon: state.monochromeTrayIcon,
      ),
    ),
  );
  final groups = (trayPort?.listsGroups ?? false)
      ? ref.watch(currentGroupsStateProvider).value
      : const <Group>[];
  final developerBuild = ref.watch(isDeveloperBuildProvider);
  final suspended = ref.watch(suspendProvider);
  final hotKeys = _trayHotKeys(ref);

  return TrayState(
    mode: clashConfig.mode,
    port: clashConfig.mixedPort,
    autoLaunch: appSetting.autoLaunch,
    systemProxy: systemProxy,
    tunEnable: clashConfig.tunEnable,
    tunActive: ref.watch(
      updateParamsProvider.select((patch) => patch.tun?.enable ?? false),
    ),
    isStart: isStart,
    suspended: isStart && suspended,
    groups: groups,
    selectedNames: {
      for (final group in groups)
        group.name: ?ref.watch(selectedProxyNameProvider(group.name)),
    },
    showTrayTitle: appSetting.showTrayTitle,
    monochromeTrayIcon: appSetting.monochromeTrayIcon,
    developerBuild: developerBuild,
    hotKeys: hotKeys,
  );
}

Map<HotAction, HotKeyAction> _trayHotKeys(Ref ref) {
  final failures = ref.watch(hotKeyFailuresProvider);
  return {
    for (final hotKeyAction in ref.watch(hotKeyActionsProvider))
      if (isValidHotKey(hotKeyAction.modifiers, hotKeyAction.key) &&
          !failures.containsKey(hotKeyAction.action))
        hotKeyAction.action: hotKeyAction,
  };
}

@riverpod
TrayDelays trayDelays(Ref ref) {
  // Batches running delay results so the native menu does not rebuild per node.
  Timer? refresh;
  ref.listen(delayDataSourceProvider, (_, _) {
    refresh ??= Timer(renderThrottleDuration, ref.invalidateSelf);
  });
  ref.onDispose(() => refresh?.cancel());
  final delayMap = ref.read(delayDataSourceProvider);
  if (delayMap.isEmpty) {
    return const TrayDelays();
  }
  final groups = ref.watch(currentGroupsStateProvider).value;
  final allGroups = ref.watch(groupsProvider);
  final selectedMap = ref.watch(selectedMapProvider);
  final defaultTestUrl = ref.watch(
    patchClashConfigProvider.select((state) => state.testUrl),
  );
  final urlOf = <String, String>{};
  final groupsByUrl = <String, List<Group>>{};
  for (final group in groups) {
    final testUrl = urlOf[group.name] = group.testUrl.takeFirstValid([
      defaultTestUrl,
    ]);
    (groupsByUrl[testUrl] ??= []).add(group);
  }
  final byUrl = <String, Map<String, int>>{};
  for (final entry in groupsByUrl.entries) {
    final testUrl = entry.key;
    final urlGroups = entry.value;
    final delays = byUrl[testUrl] = <String, int>{};
    final raw = delayMap[testUrl];
    if (raw != null && raw.isNotEmpty) {
      var memberCount = 0;
      for (final group in urlGroups) {
        memberCount += group.all.length;
      }
      if (raw.length * urlGroups.length < memberCount) {
        for (final item in raw.entries) {
          final value = item.value;
          if (value == null || value == 0) {
            continue;
          }
          final name = item.key;
          if (urlGroups.any((group) => isGroupMember(group, name))) {
            delays[name] = value;
          }
        }
      } else {
        for (final group in urlGroups) {
          for (final proxy in group.all) {
            final name = proxy.name;
            final value = raw[name];
            if (value == null || value == 0) {
              continue;
            }
            delays[name] = value;
          }
        }
      }
    }
    for (final nested in allGroups) {
      final delay = computeProxyDelayState(
        proxyName: nested.name,
        testUrl: testUrl,
        groups: allGroups,
        selectedMap: selectedMap,
        delayMap: delayMap,
      ).delay;
      if (delay != 0 &&
          urlGroups.any((group) => isGroupMember(group, nested.name))) {
        delays[nested.name] = delay;
      } else {
        delays.remove(nested.name);
      }
    }
  }
  return TrayDelays(urlOf: urlOf, byUrl: byUrl);
}

@riverpod
TrayTitleState trayTitleState(Ref ref) {
  final showTrayTitle = ref.watch(
    appSettingProvider.select((state) => state.showTrayTitle),
  );
  if (!showTrayTitle) {
    return const TrayTitleState(showTrayTitle: false, traffic: Traffic());
  }
  final traffic = ref.watch(
    trafficsProvider.select((state) => state.list.safeLast(const Traffic())),
  );
  return TrayTitleState(showTrayTitle: true, traffic: traffic);
}

@riverpod
HotKeyAction getHotKeyAction(Ref ref, HotAction hotAction) {
  return ref.watch(
    hotKeyActionsProvider.select((state) {
      final index = state.indexWhere((item) => item.action == hotAction);
      return index != -1 ? state[index] : HotKeyAction(action: hotAction);
    }),
  );
}

@riverpod
SharedState sharedState(Ref ref) {
  ref.watch(loadedLocaleProvider);
  final developerBuild = ref.watch(isDeveloperBuildProvider);
  final currentProfileName = ref.watch(
    currentProfileProvider.select((state) => state?.label ?? ''),
  );
  final appSetting = ref.watch(
    appSettingProvider.select(
      (state) => (
        onlyStatisticsProxy: state.onlyStatisticsProxy,
        showStopAction: state.showNotificationStopAction,
      ),
    ),
  );
  return SharedState(
    currentProfileName: currentProfileName,
    onlyStatisticsProxy: appSetting.onlyStatisticsProxy,
    showStopAction: appSetting.showStopAction,
    stopText: currentAppLocalizations.stop,
    stopTip: currentAppLocalizations.stopVpn,
    startTip: currentAppLocalizations.startVpn,
    vpnOptions: ref.watch(vpnOptionsProvider).value,
    mitm: ref.watch(
      patchClashConfigProvider.select((config) => config.mitm.enable),
    ),
    externalController: ref.watch(
      patchClashConfigProvider.select(
        (config) => hostSettingsOf(
          config,
          credential: '',
          developerBuild: developerBuild,
        ).externalController,
      ),
    ),
    externalControllerCors: ref.watch(
      patchClashConfigProvider.select(
        (config) => config.externalControllerCors,
      ),
    ),
  );
}

@Riverpod(keepAlive: true)
Future<List<String>> vpnRouteAddress(Ref ref) async {
  final modules = ref.watch(mitmModuleNetworkProvider.future);
  final routes = ref.watch(
    patchClashConfigProvider.select(
      (state) => Tun(
        routeAddress: state.tun.routeAddress,
        routeExcludeAddress: state.tun.routeExcludeAddress,
      ),
    ),
  );
  final bypassPrivateRoute = ref.watch(
    networkSettingProvider.select((state) => state.bypassPrivateRoute),
  );
  final network = await modules;
  final edit = network.routeExcludeAddress;
  final replacement = edit?.replacement;
  return routes
      .copyWith(
        routeAddress: routes.routeAddress.isEmpty
            ? const []
            : {...routes.routeAddress, ...network.routeAddress}.toList(),
        routeExcludeAddress:
            replacement ??
            {...routes.routeExcludeAddress, ...?edit?.values}.toList(),
      )
      .vpnRouteAddress(
        bypassPrivateRoute: replacement == null && bypassPrivateRoute,
      );
}

@Riverpod(keepAlive: true)
Future<VpnOptions> vpnOptions(Ref ref) async {
  final networkSetting = ref.watch(
    networkSettingProvider.select(
      (state) => (
        bypassDomain: state.bypassDomain,
        authenticated: state.authentication.credentials.isNotEmpty,
      ),
    ),
  );
  final clashConfig = ref.watch(
    patchClashConfigProvider.select(
      (state) => (tun: state.tun, mixedPort: state.mixedPort),
    ),
  );
  final vpnSetting = ref.watch(vpnSettingProvider);
  final developerBuild = ref.watch(isDeveloperBuildProvider);
  final routeAddress = ref.watch(vpnRouteAddressProvider.future);
  final modules = ref.watch(mitmModuleNetworkProvider.future);
  final tun = clashConfig.tun;
  return VpnOptions(
    enable: vpnSetting.enable && !developerBuild,
    // VpnService.setHttpProxy cannot carry credentials, so an authenticated
    // mixed port is left to TUN instead of declared as the system proxy.
    systemProxy:
        vpnSetting.systemProxy &&
        !networkSetting.authenticated &&
        !developerBuild,
    port: clashConfig.mixedPort,
    ipv6: vpnSetting.ipv6,
    dnsHijacking: vpnSetting.dnsHijacking,
    inet4Address: vpnSetting.inet4Address,
    inet6Address: vpnSetting.inet6Address,
    accessControlProps: vpnSetting.accessControlProps,
    allowBypass: vpnSetting.allowBypass,
    bypassDomain:
        (await modules).bypassDomain?.applyTo(networkSetting.bypassDomain) ??
        networkSetting.bypassDomain,
    routeAddress: await routeAddress,
    mtu: tun.mtu,
    congestionController: tun.congestionController,
  );
}

@riverpod
class AccessControlState extends _$AccessControlState
    with AutoDisposeNotifierMixin {
  /// A draft of the saved props, which the access page edits until it saves.
  @override
  AccessControlProps build() =>
      ref.read(vpnSettingProvider.select((state) => state.accessControlProps));
}

@riverpod
bool suspend(Ref ref) {
  final currentSSID = ref.watch(currentSSIDProvider);
  final excludeSSIDs = ref.watch(excludeSSIDsProvider);
  return excludeSSIDs.contains(currentSSID);
}

/// Keeps a start on screen for [minimumStart] so a fast restart does not flash.
@riverpod
class HeldCoreStatus extends _$HeldCoreStatus {
  static const minimumStart = Duration(milliseconds: 1500);

  Timer? _hold;

  @override
  CoreStatus build() {
    ref.onDispose(() => _hold?.cancel());
    ref.listen(coreStatusProvider, (_, next) {
      switch (next) {
        case CoreStatus.connecting:
          _hold ??= Timer(minimumStart, () {
            _hold = null;
            state = ref.read(coreStatusProvider);
          });
          state = next;
        case CoreStatus.disconnected:
          _hold?.cancel();
          _hold = null;
          state = next;
        case CoreStatus.connected:
          if (_hold == null) state = next;
      }
    });
    return ref.read(coreStatusProvider);
  }
}
