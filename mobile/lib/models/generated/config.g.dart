// GENERATED CODE - DO NOT MODIFY BY HAND

part of '../config.dart';

// **************************************************************************
// JsonSerializableGenerator
// **************************************************************************

_Filter _$FilterFromJson(Map<String, dynamic> json) =>
    _Filter(label: json['label'] as String, regex: json['regex'] as String);

Map<String, dynamic> _$FilterToJson(_Filter instance) => <String, dynamic>{
  'label': instance.label,
  'regex': instance.regex,
};

_AppSettingProps _$AppSettingPropsFromJson(
  Map<String, dynamic> json,
) => _AppSettingProps(
  locale: json['locale'] as String?,
  dashboardWidgets: json['dashboardWidgets'] == null
      ? defaultDashboardWidgets
      : dashboardWidgetsFromJson(json['dashboardWidgets'] as List?),
  dashboardSlots: json['dashboardSlots'] == null
      ? defaultDashboardSlots
      : dashboardSlotsFromJson(json['dashboardSlots'] as List?),
  statusCardStyle:
      $enumDecodeNullable(_$StatusCardStyleEnumMap, json['statusCardStyle']) ??
      StatusCardStyle.bloom,
  statusCardExitAddress: json['statusCardExitAddress'] as bool? ?? true,
  memoryTrend: json['memoryTrend'] as bool? ?? false,
  onlyStatisticsProxy: json['onlyStatisticsProxy'] as bool? ?? false,
  trafficStatistics: json['trafficStatistics'] as bool? ?? true,
  showNotificationStopAction:
      json['showNotificationStopAction'] as bool? ?? true,
  autoLaunch: json['autoLaunch'] as bool? ?? false,
  silentLaunch: json['silentLaunch'] as bool? ?? false,
  autoRun: json['autoRun'] as bool? ?? false,
  openLogs: json['openLogs'] as bool? ?? false,
  closeConnections: json['closeConnections'] as bool? ?? true,
  delayTestTimeout:
      (json['delayTestTimeout'] as num?)?.toInt() ?? defaultDelayTestTimeout,
  tabAnimation:
      $enumDecodeNullable(
        _$TabAnimationEnumMap,
        _readTabAnimation(json, 'tabAnimation'),
      ) ??
      TabAnimation.fade,
  floatingNavigationBar: json['floatingNavigationBar'] as bool? ?? true,
  autoCheckUpdate: json['autoCheckUpdate'] as bool? ?? true,
  updateChannel:
      $enumDecodeNullable(_$UpdateChannelEnumMap, json['updateChannel']) ??
      UpdateChannel.stable,
  sidebarExpanded:
      _readSidebarExpanded(json, 'sidebarExpanded') as bool? ?? true,
  acceptedDisclaimerVersion:
      (json['acceptedDisclaimerVersion'] as num?)?.toInt() ?? 0,
  minimizeOnExit: json['minimizeOnExit'] as bool? ?? true,
  hidden: json['hidden'] as bool? ?? false,
  developerMode: json['developerMode'] as bool? ?? false,
  restoreStrategy:
      $enumDecodeNullable(_$RestoreStrategyEnumMap, json['restoreStrategy']) ??
      RestoreStrategy.compatible,
  showTrayTitle: json['showTrayTitle'] as bool? ?? true,
  monochromeTrayIcon: json['monochromeTrayIcon'] as bool? ?? true,
  checkCertificate: json['checkCertificate'] as bool? ?? true,
  userAgents:
      (_readUserAgents(json, 'userAgents') as List<dynamic>?)
          ?.map((e) => e as String)
          .toList() ??
      defaultUserAgents,
  filters:
      (json['filters'] as List<dynamic>?)
          ?.map((e) => Filter.fromJson(e as Map<String, dynamic>))
          .toList() ??
      defaultFilters,
  hideIp: json['hideIp'] as bool? ?? false,
  editorLineWrap: json['editorLineWrap'] as bool? ?? false,
  editorFontSize:
      $enumDecodeNullable(_$EditorFontSizeEnumMap, json['editorFontSize']) ??
      EditorFontSize.standard,
  serviceOrder:
      (json['serviceOrder'] as List<dynamic>?)
          ?.map((e) => e as String)
          .toList() ??
      const [],
  disabledServices:
      (json['disabledServices'] as List<dynamic>?)
          ?.map((e) => e as String)
          .toList() ??
      const [],
  tableColumnWidths:
      (json['tableColumnWidths'] as Map<String, dynamic>?)?.map(
        (k, e) => MapEntry(
          k,
          (e as Map<String, dynamic>).map(
            (k, e) => MapEntry(k, (e as num).toDouble()),
          ),
        ),
      ) ??
      const {},
  usagePeriod:
      $enumDecodeNullable(_$UsagePeriodEnumMap, json['usagePeriod']) ??
      UsagePeriod.day,
  requestsView: json['requestsView'] == null
      ? const RequestsViewProps()
      : RequestsViewProps.fromJson(
          json['requestsView'] as Map<String, dynamic>,
        ),
);

Map<String, dynamic> _$AppSettingPropsToJson(_AppSettingProps instance) =>
    <String, dynamic>{
      'locale': instance.locale,
      'dashboardWidgets': instance.dashboardWidgets
          .map((e) => _$DashboardWidgetEnumMap[e]!)
          .toList(),
      'dashboardSlots': instance.dashboardSlots
          .map((e) => _$DashboardWidgetEnumMap[e]!)
          .toList(),
      'statusCardStyle': _$StatusCardStyleEnumMap[instance.statusCardStyle]!,
      'statusCardExitAddress': instance.statusCardExitAddress,
      'memoryTrend': instance.memoryTrend,
      'onlyStatisticsProxy': instance.onlyStatisticsProxy,
      'trafficStatistics': instance.trafficStatistics,
      'showNotificationStopAction': instance.showNotificationStopAction,
      'autoLaunch': instance.autoLaunch,
      'silentLaunch': instance.silentLaunch,
      'autoRun': instance.autoRun,
      'openLogs': instance.openLogs,
      'closeConnections': instance.closeConnections,
      'delayTestTimeout': instance.delayTestTimeout,
      'tabAnimation': _$TabAnimationEnumMap[instance.tabAnimation]!,
      'floatingNavigationBar': instance.floatingNavigationBar,
      'autoCheckUpdate': instance.autoCheckUpdate,
      'updateChannel': _$UpdateChannelEnumMap[instance.updateChannel]!,
      'sidebarExpanded': instance.sidebarExpanded,
      'acceptedDisclaimerVersion': instance.acceptedDisclaimerVersion,
      'minimizeOnExit': instance.minimizeOnExit,
      'hidden': instance.hidden,
      'developerMode': instance.developerMode,
      'restoreStrategy': _$RestoreStrategyEnumMap[instance.restoreStrategy]!,
      'showTrayTitle': instance.showTrayTitle,
      'monochromeTrayIcon': instance.monochromeTrayIcon,
      'checkCertificate': instance.checkCertificate,
      'userAgents': instance.userAgents,
      'filters': instance.filters,
      'hideIp': instance.hideIp,
      'editorLineWrap': instance.editorLineWrap,
      'editorFontSize': _$EditorFontSizeEnumMap[instance.editorFontSize]!,
      'serviceOrder': instance.serviceOrder,
      'disabledServices': instance.disabledServices,
      'tableColumnWidths': instance.tableColumnWidths,
      'usagePeriod': _$UsagePeriodEnumMap[instance.usagePeriod]!,
      'requestsView': instance.requestsView,
    };

const _$StatusCardStyleEnumMap = {
  StatusCardStyle.classic: 'classic',
  StatusCardStyle.bloom: 'bloom',
};

const _$TabAnimationEnumMap = {
  TabAnimation.slide: 'slide',
  TabAnimation.fade: 'fade',
};

const _$UpdateChannelEnumMap = {
  UpdateChannel.stable: 'stable',
  UpdateChannel.pre: 'pre',
};

const _$RestoreStrategyEnumMap = {
  RestoreStrategy.compatible: 'compatible',
  RestoreStrategy.override: 'override',
};

const _$EditorFontSizeEnumMap = {
  EditorFontSize.standard: 'standard',
  EditorFontSize.large: 'large',
  EditorFontSize.extraLarge: 'extraLarge',
};

const _$UsagePeriodEnumMap = {
  UsagePeriod.day: 'day',
  UsagePeriod.week: 'week',
  UsagePeriod.month: 'month',
};

const _$DashboardWidgetEnumMap = {
  DashboardWidget.currentOutbound: 'currentOutbound',
  DashboardWidget.networkSpeed: 'networkSpeed',
  DashboardWidget.outboundMode: 'outboundMode',
  DashboardWidget.vpnButton: 'vpnButton',
  DashboardWidget.networkTakeover: 'networkTakeover',
  DashboardWidget.serviceStatus: 'serviceStatus',
  DashboardWidget.profiles: 'profiles',
  DashboardWidget.proxyGroups: 'proxyGroups',
  DashboardWidget.connectionStats: 'connectionStats',
  DashboardWidget.intranetIp: 'intranetIp',
  DashboardWidget.memoryInfo: 'memoryInfo',
  DashboardWidget.usageToday: 'usageToday',
};

_RequestsViewProps _$RequestsViewPropsFromJson(Map<String, dynamic> json) =>
    _RequestsViewProps(
      segment:
          $enumDecodeNullable(_$RequestsSegmentEnumMap, json['segment']) ??
          RequestsSegment.connections,
      filters:
          (json['filters'] as Map<String, dynamic>?)?.map(
            (k, e) => MapEntry(
              $enumDecode(_$RequestsSegmentEnumMap, k),
              RecordFilterProps.fromJson(e as Map<String, dynamic>),
            ),
          ) ??
          const {},
    );

Map<String, dynamic> _$RequestsViewPropsToJson(_RequestsViewProps instance) =>
    <String, dynamic>{
      'segment': _$RequestsSegmentEnumMap[instance.segment]!,
      'filters': instance.filters.map(
        (k, e) => MapEntry(_$RequestsSegmentEnumMap[k]!, e),
      ),
    };

const _$RequestsSegmentEnumMap = {
  RequestsSegment.connections: 'connections',
  RequestsSegment.http: 'http',
  RequestsSegment.dns: 'dns',
};

_RecordFilterProps _$RecordFilterPropsFromJson(Map<String, dynamic> json) =>
    _RecordFilterProps(
      status: json['status'] as String?,
      order:
          $enumDecodeNullable(_$ConnectionOrderEnumMap, json['order']) ??
          ConnectionOrder.time,
      conditions:
          (json['conditions'] as List<dynamic>?)
              ?.map((e) => ConditionProps.fromJson(e as Map<String, dynamic>))
              .toList() ??
          const [],
      facets:
          (json['facets'] as List<dynamic>?)
              ?.map((e) => FacetProps.fromJson(e as Map<String, dynamic>))
              .toList() ??
          const [],
    );

Map<String, dynamic> _$RecordFilterPropsToJson(_RecordFilterProps instance) =>
    <String, dynamic>{
      'status': instance.status,
      'order': _$ConnectionOrderEnumMap[instance.order]!,
      'conditions': instance.conditions,
      'facets': instance.facets,
    };

const _$ConnectionOrderEnumMap = {
  ConnectionOrder.time: 'time',
  ConnectionOrder.total: 'total',
  ConnectionOrder.speed: 'speed',
};

_ConditionProps _$ConditionPropsFromJson(Map<String, dynamic> json) =>
    _ConditionProps(
      field: json['field'] as String,
      value: json['value'] as String,
      excludes: json['excludes'] as bool? ?? false,
      match:
          $enumDecodeNullable(_$ConditionMatchEnumMap, json['match']) ??
          ConditionMatch.contains,
    );

Map<String, dynamic> _$ConditionPropsToJson(_ConditionProps instance) =>
    <String, dynamic>{
      'field': instance.field,
      'value': instance.value,
      'excludes': instance.excludes,
      'match': _$ConditionMatchEnumMap[instance.match]!,
    };

const _$ConditionMatchEnumMap = {
  ConditionMatch.contains: 'contains',
  ConditionMatch.equals: 'equals',
};

_FacetProps _$FacetPropsFromJson(Map<String, dynamic> json) => _FacetProps(
  kind: $enumDecode(_$RecordFacetKindEnumMap, json['kind']),
  value: json['value'] as String,
);

Map<String, dynamic> _$FacetPropsToJson(_FacetProps instance) =>
    <String, dynamic>{
      'kind': _$RecordFacetKindEnumMap[instance.kind]!,
      'value': instance.value,
    };

const _$RecordFacetKindEnumMap = {
  RecordFacetKind.network: 'network',
  RecordFacetKind.rule: 'rule',
  RecordFacetKind.mitm: 'mitm',
  RecordFacetKind.app: 'app',
  RecordFacetKind.proxy: 'proxy',
  RecordFacetKind.level: 'level',
  RecordFacetKind.type: 'type',
  RecordFacetKind.initiator: 'initiator',
  RecordFacetKind.cache: 'cache',
  RecordFacetKind.rcode: 'rcode',
};

_AccessControlProps _$AccessControlPropsFromJson(Map<String, dynamic> json) =>
    _AccessControlProps(
      enable: json['enable'] as bool? ?? false,
      mode:
          $enumDecodeNullable(_$AccessControlModeEnumMap, json['mode']) ??
          AccessControlMode.rejectSelected,
      acceptList:
          (json['acceptList'] as List<dynamic>?)
              ?.map((e) => e as String)
              .toList() ??
          const [],
      rejectList:
          (json['rejectList'] as List<dynamic>?)
              ?.map((e) => e as String)
              .toList() ??
          const [],
      sort:
          $enumDecodeNullable(_$AccessSortTypeEnumMap, json['sort']) ??
          AccessSortType.none,
      isFilterSystemApp: json['isFilterSystemApp'] as bool? ?? true,
      isFilterNonInternetApp: json['isFilterNonInternetApp'] as bool? ?? true,
    );

Map<String, dynamic> _$AccessControlPropsToJson(_AccessControlProps instance) =>
    <String, dynamic>{
      'enable': instance.enable,
      'mode': _$AccessControlModeEnumMap[instance.mode]!,
      'acceptList': instance.acceptList,
      'rejectList': instance.rejectList,
      'sort': _$AccessSortTypeEnumMap[instance.sort]!,
      'isFilterSystemApp': instance.isFilterSystemApp,
      'isFilterNonInternetApp': instance.isFilterNonInternetApp,
    };

const _$AccessControlModeEnumMap = {
  AccessControlMode.acceptSelected: 'acceptSelected',
  AccessControlMode.rejectSelected: 'rejectSelected',
};

const _$AccessSortTypeEnumMap = {
  AccessSortType.none: 'none',
  AccessSortType.name: 'name',
  AccessSortType.time: 'time',
};

_WindowProps _$WindowPropsFromJson(Map<String, dynamic> json) => _WindowProps(
  width: (json['width'] as num?)?.toDouble() ?? 0,
  height: (json['height'] as num?)?.toDouble() ?? 0,
  top: (json['top'] as num?)?.toDouble(),
  left: (json['left'] as num?)?.toDouble(),
  scale: (json['scale'] as num?)?.toDouble(),
);

Map<String, dynamic> _$WindowPropsToJson(_WindowProps instance) =>
    <String, dynamic>{
      'width': instance.width,
      'height': instance.height,
      'top': instance.top,
      'left': instance.left,
      'scale': instance.scale,
    };

_VpnProps _$VpnPropsFromJson(Map<String, dynamic> json) => _VpnProps(
  enable: json['enable'] as bool? ?? true,
  systemProxy: json['systemProxy'] as bool? ?? true,
  ipv6: json['ipv6'] as bool? ?? false,
  allowBypass: json['allowBypass'] as bool? ?? true,
  dnsHijacking: json['dnsHijacking'] as bool? ?? false,
  inet4Address: json['inet4Address'] as String? ?? '',
  inet6Address: json['inet6Address'] as String? ?? '',
  accessControlProps: json['accessControlProps'] == null
      ? defaultAccessControlProps
      : AccessControlProps.fromJson(
          json['accessControlProps'] as Map<String, dynamic>,
        ),
);

Map<String, dynamic> _$VpnPropsToJson(_VpnProps instance) => <String, dynamic>{
  'enable': instance.enable,
  'systemProxy': instance.systemProxy,
  'ipv6': instance.ipv6,
  'allowBypass': instance.allowBypass,
  'dnsHijacking': instance.dnsHijacking,
  'inet4Address': instance.inet4Address,
  'inet6Address': instance.inet6Address,
  'accessControlProps': instance.accessControlProps,
};

_AuthenticationProps _$AuthenticationPropsFromJson(Map<String, dynamic> json) =>
    _AuthenticationProps(
      enable: json['enable'] as bool? ?? false,
      username: json['username'] as String? ?? '',
      password: json['password'] as String? ?? '',
    );

Map<String, dynamic> _$AuthenticationPropsToJson(
  _AuthenticationProps instance,
) => <String, dynamic>{
  'enable': instance.enable,
  'username': instance.username,
  'password': instance.password,
};

_NetworkProps _$NetworkPropsFromJson(Map<String, dynamic> json) =>
    _NetworkProps(
      systemProxy: json['systemProxy'] as bool? ?? true,
      bypassDomain:
          (json['bypassDomain'] as List<dynamic>?)
              ?.map((e) => e as String)
              .toList() ??
          defaultBypassDomain,
      pacMode: json['pacMode'] as bool? ?? false,
      pacScript: json['pacScript'] as String? ?? defaultPacScript,
      bypassPrivateRoute: json['bypassPrivateRoute'] as bool? ?? true,
      appendSystemDns: json['appendSystemDns'] as bool? ?? false,
      authentication: json['authentication'] == null
          ? defaultAuthenticationProps
          : AuthenticationProps.fromJson(
              json['authentication'] as Map<String, dynamic>?,
            ),
    );

Map<String, dynamic> _$NetworkPropsToJson(_NetworkProps instance) =>
    <String, dynamic>{
      'systemProxy': instance.systemProxy,
      'bypassDomain': instance.bypassDomain,
      'pacMode': instance.pacMode,
      'pacScript': instance.pacScript,
      'bypassPrivateRoute': instance.bypassPrivateRoute,
      'appendSystemDns': instance.appendSystemDns,
      'authentication': instance.authentication,
    };

_ProxiesStyleProps _$ProxiesStylePropsFromJson(Map<String, dynamic> json) =>
    _ProxiesStyleProps(
      type:
          $enumDecodeNullable(_$ProxiesTypeEnumMap, json['type']) ??
          ProxiesType.list,
      sortType:
          $enumDecodeNullable(_$ProxiesSortTypeEnumMap, json['sortType']) ??
          ProxiesSortType.none,
      layout:
          $enumDecodeNullable(_$ProxiesLayoutEnumMap, json['layout']) ??
          ProxiesLayout.standard,
      iconStyle: json['iconStyle'] == null
          ? ProxiesIconStyle.filled
          : proxiesIconStyleSafeFromJson(json['iconStyle']),
      cardType: json['cardType'] == null
          ? ProxyCardType.standard
          : proxyCardTypeSafeFromJson(json['cardType']),
      hideTimeoutProxies: json['hideTimeoutProxies'] as bool? ?? false,
    );

Map<String, dynamic> _$ProxiesStylePropsToJson(_ProxiesStyleProps instance) =>
    <String, dynamic>{
      'type': _$ProxiesTypeEnumMap[instance.type]!,
      'sortType': _$ProxiesSortTypeEnumMap[instance.sortType]!,
      'layout': _$ProxiesLayoutEnumMap[instance.layout]!,
      'iconStyle': _$ProxiesIconStyleEnumMap[instance.iconStyle]!,
      'cardType': _$ProxyCardTypeEnumMap[instance.cardType]!,
      'hideTimeoutProxies': instance.hideTimeoutProxies,
    };

const _$ProxiesTypeEnumMap = {ProxiesType.tab: 'tab', ProxiesType.list: 'list'};

const _$ProxiesSortTypeEnumMap = {
  ProxiesSortType.none: 'none',
  ProxiesSortType.delay: 'delay',
  ProxiesSortType.name: 'name',
};

const _$ProxiesLayoutEnumMap = {
  ProxiesLayout.loose: 'loose',
  ProxiesLayout.standard: 'standard',
  ProxiesLayout.tight: 'tight',
};

const _$ProxiesIconStyleEnumMap = {
  ProxiesIconStyle.filled: 'filled',
  ProxiesIconStyle.plain: 'plain',
  ProxiesIconStyle.hidden: 'hidden',
};

const _$ProxyCardTypeEnumMap = {
  ProxyCardType.loose: 'loose',
  ProxyCardType.standard: 'standard',
  ProxyCardType.compact: 'compact',
};

_TextScale _$TextScaleFromJson(Map<String, dynamic> json) => _TextScale(
  enable: json['enable'] as bool? ?? false,
  scale: (json['scale'] as num?)?.toDouble() ?? 1.0,
);

Map<String, dynamic> _$TextScaleToJson(_TextScale instance) =>
    <String, dynamic>{'enable': instance.enable, 'scale': instance.scale};

_ThemeProps _$ThemePropsFromJson(Map<String, dynamic> json) => _ThemeProps(
  primaryColor: (json['primaryColor'] as num?)?.toInt(),
  primaryColors:
      (json['primaryColors'] as List<dynamic>?)
          ?.map((e) => (e as num).toInt())
          .toList() ??
      defaultPrimaryColors,
  themeMode:
      $enumDecodeNullable(_$ThemeModeEnumMap, json['themeMode']) ??
      ThemeMode.system,
  colorStyle:
      $enumDecodeNullable(
        _$ColorStyleEnumMap,
        _readColorStyle(json, 'colorStyle'),
      ) ??
      ColorStyle.vivid,
  pureBlack: json['pureBlack'] as bool? ?? false,
  sidebarBlur: json['sidebarBlur'] as bool? ?? false,
  filledPrefixIcons: json['filledPrefixIcons'] as bool? ?? false,
  liquidGlass:
      $enumDecodeNullable(
        _$LiquidGlassModeEnumMap,
        _readLiquidGlass(json, 'liquidGlass'),
      ) ??
      LiquidGlassMode.none,
  textScale: json['textScale'] == null
      ? const TextScale()
      : TextScale.fromJson(json['textScale'] as Map<String, dynamic>),
  fontFamily: json['systemFontFamily'] as String?,
);

Map<String, dynamic> _$ThemePropsToJson(_ThemeProps instance) =>
    <String, dynamic>{
      'primaryColor': instance.primaryColor,
      'primaryColors': instance.primaryColors,
      'themeMode': _$ThemeModeEnumMap[instance.themeMode]!,
      'colorStyle': _$ColorStyleEnumMap[instance.colorStyle]!,
      'pureBlack': instance.pureBlack,
      'sidebarBlur': instance.sidebarBlur,
      'filledPrefixIcons': instance.filledPrefixIcons,
      'liquidGlass': _$LiquidGlassModeEnumMap[instance.liquidGlass]!,
      'textScale': instance.textScale,
      'systemFontFamily': instance.fontFamily,
    };

const _$ThemeModeEnumMap = {
  ThemeMode.system: 'system',
  ThemeMode.light: 'light',
  ThemeMode.dark: 'dark',
};

const _$ColorStyleEnumMap = {
  ColorStyle.vivid: 'vivid',
  ColorStyle.tinted: 'tinted',
  ColorStyle.soft: 'soft',
  ColorStyle.monochrome: 'monochrome',
};

const _$LiquidGlassModeEnumMap = {
  LiquidGlassMode.none: 'none',
  LiquidGlassMode.standard: 'standard',
  LiquidGlassMode.ultra: 'ultra',
};

_TailscaleInbound _$TailscaleInboundFromJson(Map<String, dynamic> json) =>
    _TailscaleInbound(
      tcp:
          (json['tcp'] as List<dynamic>?)
              ?.map((e) => (e as num).toInt())
              .toList() ??
          const [],
      udp:
          (json['udp'] as List<dynamic>?)
              ?.map((e) => (e as num).toInt())
              .toList() ??
          const [],
    );

Map<String, dynamic> _$TailscaleInboundToJson(_TailscaleInbound instance) =>
    <String, dynamic>{'tcp': instance.tcp, 'udp': instance.udp};

_Tailscale _$TailscaleFromJson(Map<String, dynamic> json) => _Tailscale(
  enable: json['enable'] as bool? ?? false,
  hostname: json['hostname'] as String? ?? '',
  authKey: json['authKey'] as String? ?? '',
  controlUrl: json['controlUrl'] as String? ?? '',
  ephemeral: json['ephemeral'] as bool? ?? false,
  acceptRoutes: json['acceptRoutes'] as bool? ?? false,
  exitNode: json['exitNode'] as String? ?? '',
  exitNodeAllowLanAccess: json['exitNodeAllowLanAccess'] as bool? ?? false,
  inbound: json['inbound'] == null
      ? const TailscaleInbound()
      : TailscaleInbound.fromJson(json['inbound'] as Map<String, dynamic>),
);

Map<String, dynamic> _$TailscaleToJson(_Tailscale instance) =>
    <String, dynamic>{
      'enable': instance.enable,
      'hostname': instance.hostname,
      'authKey': instance.authKey,
      'controlUrl': instance.controlUrl,
      'ephemeral': instance.ephemeral,
      'acceptRoutes': instance.acceptRoutes,
      'exitNode': instance.exitNode,
      'exitNodeAllowLanAccess': instance.exitNodeAllowLanAccess,
      'inbound': instance.inbound,
    };

_Config _$ConfigFromJson(Map<String, dynamic> json) => _Config(
  currentProfileId: (json['currentProfileId'] as num?)?.toInt(),
  hotKeyActions:
      (json['hotKeyActions'] as List<dynamic>?)
          ?.map((e) => HotKeyAction.fromJson(e as Map<String, dynamic>))
          .toList() ??
      const [],
  appSettingProps: json['appSettingProps'] == null
      ? defaultAppSettingProps
      : AppSettingProps.safeFromJson(
          json['appSettingProps'] as Map<String, Object?>?,
        ),
  davProps: json['davProps'] == null
      ? null
      : DAVProps.fromJson(json['davProps'] as Map<String, dynamic>),
  networkProps: json['networkProps'] == null
      ? defaultNetworkProps
      : NetworkProps.fromJson(json['networkProps'] as Map<String, dynamic>?),
  vpnProps: json['vpnProps'] == null
      ? defaultVpnProps
      : VpnProps.fromJson(json['vpnProps'] as Map<String, dynamic>?),
  themeProps: ThemeProps.safeFromJson(
    json['themeProps'] as Map<String, Object?>?,
  ),
  proxiesStyleProps: json['proxiesStyleProps'] == null
      ? defaultProxiesStyleProps
      : ProxiesStyleProps.fromJson(
          json['proxiesStyleProps'] as Map<String, dynamic>?,
        ),
  windowProps: json['windowGeometry'] == null
      ? defaultWindowProps
      : WindowProps.fromJson(json['windowGeometry'] as Map<String, dynamic>?),
  patchClashConfig: json['patchClashConfig'] == null
      ? defaultClashConfig
      : PatchClashConfig.fromJson(
          json['patchClashConfig'] as Map<String, dynamic>,
        ),
  excludeSSIDs:
      (json['excludeSSIDs'] as List<dynamic>?)
          ?.map((e) => e as String)
          .toList() ??
      const [],
  tailscale: json['tailscale'] == null
      ? defaultTailscale
      : Tailscale.fromJson(json['tailscale'] as Map<String, dynamic>),
);

Map<String, dynamic> _$ConfigToJson(_Config instance) => <String, dynamic>{
  'currentProfileId': instance.currentProfileId,
  'hotKeyActions': instance.hotKeyActions,
  'appSettingProps': instance.appSettingProps,
  'davProps': instance.davProps,
  'networkProps': instance.networkProps,
  'vpnProps': instance.vpnProps,
  'themeProps': instance.themeProps,
  'proxiesStyleProps': instance.proxiesStyleProps,
  'windowGeometry': instance.windowProps,
  'patchClashConfig': instance.patchClashConfig,
  'excludeSSIDs': instance.excludeSSIDs,
  'tailscale': instance.tailscale,
};
