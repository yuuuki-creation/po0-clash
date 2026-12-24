import 'package:fl_clash/enum/enum.dart';
import 'package:freezed_annotation/freezed_annotation.dart';
import 'package:prism_ui/color.dart';

import 'clash_config.dart';
import 'common.dart';
import 'config.dart';
import 'core.dart';
import 'profile.dart';

part 'generated/state.freezed.dart';
part 'generated/state.g.dart';

@freezed
abstract class SelectValue<T> with _$SelectValue<T> {
  const factory SelectValue(T value) = _SelectValue;
}

@freezed
abstract class ProfilesState with _$ProfilesState {
  const factory ProfilesState({
    required List<Profile> profiles,
    required int? currentProfileId,
  }) = _ProfilesState;
}

@freezed
abstract class TrayState with _$TrayState {
  const factory TrayState({
    required Mode mode,
    required int port,
    required bool autoLaunch,
    required bool systemProxy,
    required bool tunEnable,
    required bool tunActive,
    required bool isStart,
    @Default(false) bool suspended,
    required List<Group> groups,
    @Default({}) Map<String, String> selectedNames,
    required bool showTrayTitle,
    @Default(true) bool monochromeTrayIcon,
    required bool developerBuild,
    @Default({}) Map<HotAction, HotKeyAction> hotKeys,
  }) = _TrayState;
}

@freezed
abstract class TrayDelays with _$TrayDelays {
  const factory TrayDelays({
    @Default({}) Map<String, String> urlOf,
    @Default({}) Map<String, Map<String, int>> byUrl,
  }) = _TrayDelays;

  const TrayDelays._();

  Map<String, int> of(String groupName) => byUrl[urlOf[groupName]] ?? const {};
}

@freezed
abstract class TrayTitleState with _$TrayTitleState {
  const factory TrayTitleState({
    required Traffic traffic,
    required bool showTrayTitle,
  }) = _TrayTitleState;
}

@freezed
abstract class NavigationState with _$NavigationState {
  const factory NavigationState({
    required PageLabel pageLabel,
    required List<NavigationItem> navigationItems,
    required ViewMode viewMode,
    required String? locale,
    required int currentIndex,
  }) = _NavigationState;
}

@freezed
abstract class GroupsState with _$GroupsState {
  const factory GroupsState({required List<Group> value}) = _GroupsState;
}

@freezed
abstract class NavigationItemsState with _$NavigationItemsState {
  const factory NavigationItemsState({required List<NavigationItem> value}) =
      _NavigationItemsState;
}

@freezed
abstract class ProxiesListState with _$ProxiesListState {
  const factory ProxiesListState({
    required List<Group> groups,
    required Set<String> currentUnfoldSet,
    required ProxyCardType proxyCardType,
  }) = _ProxiesListState;
}

@freezed
abstract class ProxiesTabState with _$ProxiesTabState {
  const factory ProxiesTabState({
    required List<Group> groups,
    required String? currentGroupName,
    required ProxyCardType proxyCardType,
  }) = _ProxiesTabState;
}

@freezed
abstract class ProxiesTabControllerState with _$ProxiesTabControllerState {
  const factory ProxiesTabControllerState({
    required List<String> groupNames,
    required String? currentGroupName,
  }) = _ProxiesTabControllerState;
}

@freezed
abstract class MoreToolsSelectorState with _$MoreToolsSelectorState {
  const factory MoreToolsSelectorState({
    required List<NavigationItem> navigationItems,
  }) = _MoreToolsSelectorState;
}

@freezed
abstract class ProxyState with _$ProxyState {
  const factory ProxyState({
    required bool isStart,
    required bool systemProxy,
    required List<String> bassDomain,
    required int port,
    String? pacScript,
  }) = _ProxyState;
}

@freezed
abstract class ThemeColorsSelectorState with _$ThemeColorsSelectorState {
  const factory ThemeColorsSelectorState({
    required int? primaryColor,
    required List<int> primaryColors,
    required ColorStyle colorStyle,
    required bool isDefault,
  }) = _ThemeColorsSelectorState;
}

@freezed
abstract class SystemProxySelectorState with _$SystemProxySelectorState {
  const factory SystemProxySelectorState({
    required bool systemProxy,
    required List<String> bypassDomain,
    String? pacScript,
  }) = _SystemProxySelectorState;
}

@freezed
abstract class DashboardState with _$DashboardState {
  const factory DashboardState({
    required List<DashboardWidget> dashboardWidgets,
  }) = _DashboardState;
}

@freezed
abstract class SelectedProxyState with _$SelectedProxyState {
  const factory SelectedProxyState({
    required String proxyName,
    @Default(false) bool group,
    String? testUrl,
  }) = _SelectedProxyState;
}

@freezed
abstract class SharedState with _$SharedState {
  const factory SharedState({
    VpnOptions? vpnOptions,
    required String stopTip,
    required String startTip,
    required String currentProfileName,
    required String stopText,
    required bool onlyStatisticsProxy,
    @Default(true) bool showStopAction,
    @Default(false) bool mitm,

    /// Where the controller listens, empty when it is closed, for Android's replay.
    @Default('') String externalController,
    @Default(false) bool externalControllerCors,
  }) = _SharedState;

  factory SharedState.fromJson(Map<String, Object?> json) =>
      _$SharedStateFromJson(json);
}

/// Everything the profile build takes from the settings.
@freezed
abstract class ConfigInputs with _$ConfigInputs {
  const factory ConfigInputs({
    required PatchClashConfig patchConfig,
    required bool appendSystemDns,
    required bool bypassPrivateRoute,
    required AuthenticationProps authentication,
    required Tailscale tailscale,
  }) = _ConfigInputs;
}

/// A module as the Core is handed it in `mitm.modules`, with what the profile
/// build still does from its reading: map its [policies] to outbounds and
/// route the TUN by its [network].
@freezed
abstract class MitmModuleSource with _$MitmModuleSource {
  const factory MitmModuleSource({
    required String name,
    required String path,

    /// What was read and agreed to, which the Core runs in place of the file;
    /// without it the module is off and only its [path] keeps its attachments.
    String? text,
    @Default({}) Map<String, String> arguments,
    @Default({}) Map<String, String> attachments,
    @Default({}) Set<String> policies,
    @Default({}) Map<String, Object?> network,
  }) = _MitmModuleSource;
}

@freezed
abstract class MigrationData with _$MigrationData {
  const factory MigrationData({
    Map<String, Object?>? configMap,
    DatabaseSnapshot? snapshot,
  }) = _MigrationData;
}

@freezed
abstract class DatabaseSnapshot with _$DatabaseSnapshot {
  const factory DatabaseSnapshot({
    required bool complete,
    @Default([]) List<Rule> rules,
    @Default([]) List<Script> scripts,
    @Default([]) List<Profile> profiles,
    @Default([]) List<DisabledRule> disabledRules,
    @Default([]) List<ProxyGroup> proxyGroups,
    @Default([]) List<ClashProvider> clashProviders,
    @Default([]) List<CustomProxy> customProxies,
    @Default([]) List<ProxyDialer> proxyDialers,
    @Default([]) List<MitmModule> mitmModules,
    List<IconSet>? iconSets,
  }) = _DatabaseSnapshot;
}

@freezed
abstract class SetupState with _$SetupState {
  const factory SetupState({
    required int? profileId,
    required int? profileLastUpdateDate,
    required ProfileType profileType,
    required List<Rule> rules,
    required List<ProxyGroup> proxyGroups,
    required List<Rule> addedRules,
    required Script? script,
    required ProfileOverrides overrides,
    @Default(false) bool trustInbounds,
    @Default([]) List<ClashProvider> clashProviders,
    @Default({}) Map<String, int> profileProviders,
    @Default([]) List<CustomProxy> appProxies,
    @Default({}) Map<int, String> proxyDialers,
    @Default({}) Map<String, String> exitTargets,
    @Default([]) List<MitmModuleSource> mitmModules,
  }) = _SetupState;
}
