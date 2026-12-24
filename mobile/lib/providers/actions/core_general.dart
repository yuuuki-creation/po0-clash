part of '../action.dart';

/// Takes the general settings the Core reports into the saved ones.
@Riverpod(keepAlive: true)
class CoreGeneralAction extends _$CoreGeneralAction {
  @override
  void build() {}

  void adopt(GeneralSettings general) {
    final setup = ref.read(setupActionProvider.notifier);
    if (Mode.values.asNameMap()[general.mode] case final mode?
        when mode != ref.read(patchClashConfigProvider).mode) {
      setup.changeMode(mode);
    }
    final mixedPort = general.mixedPort;
    final refusedPort = !isUsableMixedPort(mixedPort);
    final keptPort = ref.read(patchClashConfigProvider).mixedPort;
    if (!refusedPort && mixedPort != keptPort) {
      commonPrint.log('mixed-port $keptPort -> $mixedPort from the Core');
    }
    final lookupForced = ref.read(appSettingProvider).trafficStatistics;
    ref.read(patchClashConfigProvider.notifier).update((state) {
      final overrides = state.generalOverrideKeys;
      return state.copyWith(
        logLevel:
            LogLevel.values.asNameMap()[general.logLevel] ?? state.logLevel,
        allowLan: general.allowLan,
        mixedPort: refusedPort ? state.mixedPort : mixedPort,
        // The Core echoes the forced mode, which is not the user's pick.
        findProcessMode: lookupForced
            ? state.findProcessMode
            : FindProcessMode.values.asNameMap()[general.findProcessMode] ??
                  FindProcessMode.strict,
        ipv6: overrides.contains(GeneralOverrideKey.ipv6)
            ? general.ipv6
            : state.ipv6,
        tcpConcurrent: overrides.contains(GeneralOverrideKey.tcpConcurrent)
            ? general.tcpConcurrent
            : state.tcpConcurrent,
      );
    });
    if (refusedPort) {
      dialogs.showMixedPortReset(mixedPort, keptPort);
      setup.updateConfigDebounce();
    }
  }
}
