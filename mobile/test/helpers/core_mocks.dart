import 'dart:async';

import 'package:fl_clash/common/recipe.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:mocktail/mocktail.dart';

final class DecodedProxiesReset extends ProxiesReset {
  @override
  final ProxyGroupsDto groups;

  const DecodedProxiesReset(this.groups);
}

/// The Core's general settings; the defaults are a new install's.
GeneralSettings generalSettings({
  String mode = 'rule',
  String logLevel = 'error',
  bool allowLan = false,
  bool ipv6 = false,
  int mixedPort = 7890,
  bool tcpConcurrent = true,
  String findProcessMode = 'strict',
}) => GeneralSettings(
  mode: mode,
  logLevel: logLevel,
  allowLan: allowLan,
  ipv6: ipv6,
  mixedPort: mixedPort,
  tcpConcurrent: tcpConcurrent,
  findProcessMode: findProcessMode,
);

GeneralStateDto generalState(
  int seq, {
  GeneralSettings? general,
  Map<String, String> selections = const {},
  bool fellBack = false,
}) => GeneralStateDto(
  seq: seq,
  general: general ?? generalSettings(),
  selections: selections,
  fellBack: fellBack,
);

class MockCoreApi extends Mock implements CoreApi {}

extension FileCheck on CoreApi {
  /// What `CoreController` asks the Core before it imports a file.
  Future<ProfilePreview> checkFile() => previewProfile(any(), document: true);
}

class MockCoreBackend extends Mock implements CoreBackend {}

typedef CoreMocks = ({
  MockCoreBackend backend,
  MockCoreApi api,
  CoreController controller,
});

/// The model-level helpers of [ModelApi] call [MockCoreApi], so stub the
/// underlying call.
CoreMocks coreMocks() {
  final backend = MockCoreBackend();
  final api = MockCoreApi();
  when(() => backend.api).thenReturn(api);
  when(() => backend.lifecycleRevision).thenReturn(0);
  when(() => backend.bindsSessions).thenReturn(false);
  when(() => backend.crashes).thenAnswer((_) => const Stream<String>.empty());
  registerFallbackValue(const Recipe(source: ''));
  // Every build asks the Core what its recipe makes; a test that cares
  // answers for itself.
  when(
    () => api.previewProfile(any(), document: any(named: 'document')),
  ).thenAnswer((_) async => const ProfilePreview(digest: 'd'));
  return (
    backend: backend,
    api: api,
    controller: CoreController.scoped(backend),
  );
}

void stubSilentFeeds(MockCoreApi api) {
  registerFallbackValue(LogLevel.info);
  when(() => api.watchDns()).thenAnswer((_) => const Stream.empty());
  when(
    () => api.watchEvents(
      delays: any(named: 'delays'),
      state: any(named: 'state'),
    ),
  ).thenAnswer((_) => const Stream.empty());
  when(() => api.general()).thenAnswer(
    (_) async => GeneralStateDto(
      seq: 0,
      general: generalSettings(),
      selections: const {},
    ),
  );
  when(
    () => api.watchConnections(maxBatchMs: any(named: 'maxBatchMs')),
  ).thenAnswer((_) => const Stream.empty());
  when(() => api.watchProxies()).thenAnswer((_) => const Stream.empty());
  when(() => api.watchRoute()).thenAnswer((_) => const Stream.empty());
  when(() => api.watchEngineStatus()).thenAnswer((_) => const Stream.empty());
  when(
    () => api.watchLogs(level: any(named: 'level')),
  ).thenAnswer((_) => const Stream.empty());
  when(
    () => api.watchTraffic(
      intervalMs: any(named: 'intervalMs'),
      onlyProxy: any(named: 'onlyProxy'),
      changesOnly: any(named: 'changesOnly'),
    ),
  ).thenAnswer((_) => const Stream.empty());
}
