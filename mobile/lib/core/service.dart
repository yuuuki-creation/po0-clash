import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:flutter/foundation.dart';

import 'api/channels/socket_channel.dart';
import 'api/core_api.dart';
import 'api/core_client.dart';
import 'api/rpc_core_api.dart';
import 'backend.dart';
import 'desktop/helper_client.dart';
import 'desktop/launcher.dart';
import 'desktop/lifecycle.dart';
import 'desktop/model.dart';
import 'desktop/privilege.dart';
import 'desktop/transport.dart';
import 'error_message.dart';

class CoreService extends CoreBackend {
  static CoreService? _instance;

  final DesktopCoreLifecycleController _lifecycle;
  final CoreClient? _client;
  @override
  final CoreApi api;
  Future<CoreLifecycleResult>? _closeOperation;

  factory CoreService() {
    return _instance ??= CoreService._create();
  }

  factory CoreService._create() {
    final address = system.isWindows ? windowsPipeName : unixSocketPath;
    final directLauncher = DirectCoreLauncher();

    late final CoreClient client;
    late final CoreService service;
    final lifecycle = DesktopCoreLifecycle(
      transport: IpcCoreTransport(address: address),
      launcherResolver: HelperLauncherResolver(
        hasHelper: system.hasHelperService && !developerBuild,
        directLauncher: directLauncher,
        helperLauncher: HelperLauncher(helperClient),
        helperReady: () => helperClient.readiness(),
        awaitHelper: waitForHelperService,
      ),
      greet: () => client.ready(),
      helperDemand: () => service.helperDemand(),
      verifyPeerPid: system.isWindows,
    );
    client = CoreClient(
      SocketFrameChannel(lifecycle.transport),
      debug: kDebugMode,
    );
    return service = CoreService._(
      lifecycle: lifecycle,
      client: client,
      api: RpcCoreApi(client),
    );
  }

  @visibleForTesting
  CoreService.forTesting({
    required DesktopCoreLifecycleController lifecycle,
    required CoreApi api,
  }) : this._(lifecycle: lifecycle, client: null, api: api);

  CoreService._({
    required DesktopCoreLifecycleController lifecycle,
    required CoreClient? client,
    required this.api,
  }) : _lifecycle = lifecycle,
       _client = client;

  @override
  Stream<String> get crashes => _lifecycle.crashEvents.map((failure) {
    commonPrint.log('Core session lost: $failure', logLevel: LogLevel.warning);
    return coreSessionLostMessage(
      failure.cause,
      currentAppLocalizations,
      code: failure.code,
    );
  });

  @override
  Future<CoreLifecycleResult> start() => _lifecycle.start();

  @override
  int get lifecycleRevision => _lifecycle.revision;

  @override
  DesktopCoreSession? get session => _lifecycle.session;

  @override
  bool get bindsSessions => true;

  @override
  Future<CoreLifecycleResult> restart() => _lifecycle.restart();

  @override
  Future<CoreLifecycleResult> close() {
    return _closeOperation ??= _close();
  }

  Future<CoreLifecycleResult> _close() async {
    try {
      return await _lifecycle.close();
    } finally {
      await _client?.close();
    }
  }
}

final coreService = system.isDesktop ? CoreService() : null;
