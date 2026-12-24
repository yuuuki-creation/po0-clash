import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';
import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/common/dialog.dart';
import 'package:fl_clash/common/linux_elevation.dart';
import 'package:fl_clash/common/path.dart';
import 'package:fl_clash/common/print.dart';
import 'package:fl_clash/common/system.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:flutter/foundation.dart' show visibleForTesting;
import 'package:prism_ui/banner.dart';

import 'helper_client.dart';

class CorePrivilege {
  CorePrivilege._();

  /// [corePath] is handed to `Process.run` as an argv entry, so it must stay
  /// verbatim. Shell-quoting or escaping it here reaches `stat` as part of the
  /// file name and turns every path containing a space into a miss.
  @visibleForTesting
  static List<String> statArguments(String corePath, {required bool isMacOS}) {
    return isMacOS
        ? ['-f', '%Su:%Sg %Sp', corePath]
        : ['-c', '%U:%G %A', corePath];
  }

  /// Execute for others fails it, so an older `+sx` Core is re-authorized.
  @visibleForTesting
  static bool isPrivilegedStatOutput(
    String output, {
    required String ownerPrefix,
  }) {
    final trimmed = output.trim();
    if (!trimmed.startsWith(ownerPrefix)) {
      return false;
    }
    final mode = trimmed.split(RegExp(r'\s+')).last;
    return mode.length >= 10 &&
        mode[3] == 's' &&
        mode[9] != 'x' &&
        mode[9] != 't';
  }

  @visibleForTesting
  static String macOSElevationShell(String corePath) {
    final path = _shellEscape(corePath);
    return '[ -f $path ] && [ ! -L $path ] && '
        'chown -h root:admin $path && chmod 4750 $path';
  }

  @visibleForTesting
  static String appleScriptElevationCommand(String corePath) {
    final escaped = macOSElevationShell(
      corePath,
    ).replaceAll(r'\', r'\\').replaceAll('"', r'\"');
    return 'do shell script "$escaped" with administrator privileges';
  }

  @visibleForTesting
  static String linuxElevationShell(String corePath) {
    final path = _shellEscape(corePath);
    return 'group=\$(id -g "\${PKEXEC_UID:-\$SUDO_UID}") && '
        '[ -f $path ] && [ ! -L $path ] && '
        'chown -h "root:\$group" $path && '
        'chmod 4750 $path';
  }

  Future<bool> _isInAdminGroup() async {
    try {
      final result = await runSystemProcess('id', ['-Gn']);
      return result.exitCode == 0 &&
          result.stdout
              .toString()
              .trim()
              .split(RegExp(r'\s+'))
              .contains('admin');
    } on ProcessException {
      return false;
    }
  }

  Future<bool> checkIsAdmin() async {
    if (system.hasHelperService) {
      return await helperClient.readiness() == HelperReadiness.ready;
    }
    if (system.isMacOS) {
      final result = await runSystemProcess(
        'stat',
        statArguments(appPath.corePath, isMacOS: true),
      );
      return isPrivilegedStatOutput(
        result.stdout.toString(),
        ownerPrefix: 'root:admin',
      );
    }
    if (system.isLinux) {
      final result = await runSystemProcess(
        'stat',
        statArguments(appPath.corePath, isMacOS: false),
      );
      return isPrivilegedStatOutput(
        result.stdout.toString(),
        ownerPrefix: 'root:',
      );
    }
    return true;
  }

  static String _shellEscape(String value) {
    return "'${value.replaceAll("'", "'\\''")}'";
  }

  Future<AuthorizeCode> authorizeCore() async {
    if (system.isAndroid) {
      return AuthorizeCode.error;
    }
    if (system.isWindows) {
      return await windows?.registerService() ?? AuthorizeCode.error;
    }
    if (system.hasHelperService) {
      return await linux?.registerService() ?? AuthorizeCode.error;
    }
    if (system.isAppImage) {
      commonPrint.log(
        'TUN cannot be authorized inside an AppImage: '
        'the bundled Core is on a read-only nosuid mount',
        logLevel: LogLevel.error,
      );
      return AuthorizeCode.error;
    }
    final isAdmin = await checkIsAdmin();
    if (isAdmin) {
      return AuthorizeCode.none;
    }

    if (system.isMacOS) {
      if (!await _isInAdminGroup()) {
        commonPrint.log(
          'TUN needs an administrator account: only the admin group may run '
          'the elevated Core',
          logLevel: LogLevel.error,
        );
        return AuthorizeCode.error;
      }
      final arguments = ['-e', appleScriptElevationCommand(appPath.corePath)];
      final result = await runSystemProcess('osascript', arguments);
      if (result.exitCode != 0) {
        return AuthorizeCode.error;
      }
      return AuthorizeCode.success;
    } else if (system.isLinux) {
      final elevated = await linuxElevation.elevate([
        '/bin/sh',
        '-c',
        linuxElevationShell(appPath.corePath),
      ]);
      return elevated ? AuthorizeCode.success : AuthorizeCode.error;
    }
    return AuthorizeCode.error;
  }
}

final corePrivilege = CorePrivilege._();

// Coupled to `EXIT_CODE_INSECURE_INSTALL_DIR` in `services/helper/src/service/windows.rs`.
const helperInsecureInstallDirExitCode = 78;

enum HelperInstallResult { launched, failed, insecureInstallDir }

final class _ShellExecuteInfoW extends Struct {
  @Uint32()
  external int cbSize;
  @Uint32()
  external int fMask;
  @IntPtr()
  external int hwnd;
  external Pointer<Utf16> lpVerb;
  external Pointer<Utf16> lpFile;
  external Pointer<Utf16> lpParameters;
  external Pointer<Utf16> lpDirectory;
  @Int32()
  external int nShow;
  @IntPtr()
  external int hInstApp;
  external Pointer<Void> lpIDList;
  external Pointer<Utf16> lpClass;
  @IntPtr()
  external int hkeyClass;
  @Uint32()
  external int dwHotKey;
  @IntPtr()
  external int hIconOrMonitor;
  @IntPtr()
  external int hProcess;
}

class Windows {
  static Windows? _instance;
  static const _swHide = 0;
  static const _swShowNormal = 1;
  static const _seeMaskNoCloseProcess = 0x00000040;
  static const _seeMaskFlagNoUi = 0x00000400;
  static const _stillActive = 259;
  late DynamicLibrary _shell32;
  late DynamicLibrary _kernel32;

  Windows._internal() {
    _shell32 = DynamicLibrary.open('shell32.dll');
    _kernel32 = DynamicLibrary.open('kernel32.dll');
  }

  factory Windows() {
    _instance ??= Windows._internal();
    return _instance!;
  }

  /// Returns `null` if launching fails (including UAC cancel); returns `0` when
  /// [waitExit] is omitted or no process handle is returned, or the child exit
  /// code (259 if still running when [waitExit] elapses).
  Future<int?> runas(
    String command,
    String arguments, {
    bool showWindow = true,
    Duration? waitExit,
  }) async {
    final commandPtr = command.toNativeUtf16();
    final argumentsPtr = arguments.toNativeUtf16();
    final operationPtr = 'runas'.toNativeUtf16();
    final info = calloc<_ShellExecuteInfoW>();
    final exitCode = calloc<Uint32>();
    try {
      info.ref
        ..cbSize = sizeOf<_ShellExecuteInfoW>()
        ..fMask =
            _seeMaskFlagNoUi | (waitExit != null ? _seeMaskNoCloseProcess : 0)
        ..lpVerb = operationPtr
        ..lpFile = commandPtr
        ..lpParameters = argumentsPtr
        ..nShow = showWindow ? _swShowNormal : _swHide;
      final shellExecuteEx = _shell32
          .lookupFunction<
            Int32 Function(Pointer<_ShellExecuteInfoW>),
            int Function(Pointer<_ShellExecuteInfoW>)
          >('ShellExecuteExW');
      if (shellExecuteEx(info) == 0) {
        commonPrint.log(
          'windows runas failed: $command $arguments',
          logLevel: LogLevel.warning,
        );
        return null;
      }
      if (waitExit == null) {
        return 0;
      }
      final process = info.ref.hProcess;
      if (process == 0) {
        return 0;
      }
      final getExitCodeProcess = _kernel32
          .lookupFunction<
            Int32 Function(IntPtr, Pointer<Uint32>),
            int Function(int, Pointer<Uint32>)
          >('GetExitCodeProcess');
      final closeHandle = _kernel32
          .lookupFunction<Int32 Function(IntPtr), int Function(int)>(
            'CloseHandle',
          );
      try {
        final stopwatch = Stopwatch()..start();
        while (getExitCodeProcess(process, exitCode) != 0 &&
            exitCode.value == _stillActive &&
            stopwatch.elapsed < waitExit) {
          await Future<void>.delayed(const Duration(milliseconds: 100));
        }
      } finally {
        closeHandle(process);
      }
      commonPrint.log('windows runas exit code: ${exitCode.value}');
      return exitCode.value;
    } finally {
      calloc.free(info);
      calloc.free(exitCode);
      calloc.free(commandPtr);
      calloc.free(argumentsPtr);
      calloc.free(operationPtr);
    }
  }

  /// The installer may be another administrator, so this process names the owner.
  @visibleForTesting
  static String installArguments(int ownerPid) =>
      'install --owner-pid $ownerPid';

  @visibleForTesting
  static HelperInstallResult helperInstallResultOf(int? exitCode) =>
      switch (exitCode) {
        null => HelperInstallResult.failed,
        helperInsecureInstallDirExitCode =>
          HelperInstallResult.insecureInstallDir,
        0 || _stillActive => HelperInstallResult.launched,
        _ => HelperInstallResult.failed,
      };

  Future<HelperInstallResult> _runasInstall() async {
    final exitCode = await runas(
      appPath.helperPath,
      installArguments(pid),
      showWindow: false,
      waitExit: const Duration(seconds: 12),
    );
    return helperInstallResultOf(exitCode);
  }

  Future<AuthorizeCode> registerService() {
    return registerHelperService(_runasInstall);
  }
}

typedef ElevatedHelperInstaller = Future<HelperInstallResult> Function();

@visibleForTesting
Future<AuthorizeCode> registerHelperService(
  ElevatedHelperInstaller install,
) async {
  final readiness = await helperClient.readiness();
  switch (readiness) {
    case HelperReadiness.ready:
      commonPrint.log('helper service is ready');
      return AuthorizeCode.none;
    case HelperReadiness.manifestMissing:
      commonPrint.log(
        'Core manifest is missing or invalid; Helper service unavailable, '
        'falling back to direct Core',
        logLevel: LogLevel.warning,
      );
      dialogs.showBanner(
        currentAppLocalizations.helperCorruptTip,
        level: BannerLevel.error,
      );
      return AuthorizeCode.error;
    case HelperReadiness.notReady:
      break;
  }

  commonPrint.log(
    'helper service is unavailable, requesting elevated installation',
    logLevel: LogLevel.warning,
  );
  switch (await install()) {
    case HelperInstallResult.failed:
      commonPrint.log(
        'failed to launch elevated helper installation',
        logLevel: LogLevel.error,
      );
      return AuthorizeCode.error;
    case HelperInstallResult.insecureInstallDir:
      commonPrint.log(
        'helper service rejected insecure installation directory permissions',
        logLevel: LogLevel.error,
      );
      return AuthorizeCode.insecureInstallDir;
    case HelperInstallResult.launched:
      break;
  }

  final isRunning = await waitForHelperService();
  commonPrint.log(
    isRunning
        ? 'helper service installation completed'
        : 'helper service did not become ready after installation',
    logLevel: isRunning ? LogLevel.info : LogLevel.error,
  );
  return isRunning ? AuthorizeCode.success : AuthorizeCode.error;
}

Future<bool> waitForHelperService({
  Duration timeout = const Duration(seconds: 6),
}) async {
  const interval = Duration(seconds: 1);
  final stopwatch = Stopwatch()..start();
  while (true) {
    final remaining = timeout - stopwatch.elapsed;
    if (remaining <= Duration.zero) return false;
    final isRunning =
        await helperClient.readiness(timeout: remaining, logFailure: false) ==
        HelperReadiness.ready;
    if (isRunning) return true;
    final delay = timeout - stopwatch.elapsed;
    if (delay <= Duration.zero) return false;
    await Future.delayed(delay < interval ? delay : interval);
  }
}

final windows = system.isWindows ? Windows() : null;

class Linux {
  static Linux? _instance;

  Linux._internal();

  factory Linux() {
    _instance ??= Linux._internal();
    return _instance!;
  }

  /// An autostarted session can beat systemd to starting the installed Helper.
  Future<AuthorizeCode> registerService() async {
    if (await _isHelperStillStarting()) {
      commonPrint.log(
        'waiting for the helper service to start with the system',
      );
      if (await waitForHelperService(timeout: const Duration(seconds: 30))) {
        commonPrint.log('helper service started with the system');
        return AuthorizeCode.success;
      }
    }
    return registerHelperService(
      () async => await installService()
          ? HelperInstallResult.launched
          : HelperInstallResult.failed,
    );
  }

  Future<bool> _isHelperStillStarting() async {
    if (!system.helperServiceInstalled ||
        FileSystemEntity.typeSync(helperSocketPath) !=
            FileSystemEntityType.notFound) {
      return false;
    }
    try {
      final result = await Process.run('systemctl', ['is-system-running']);
      final state = result.stdout.toString().trim();
      return state == 'starting' || state == 'initializing';
    } catch (_) {
      return false;
    }
  }

  /// pkexec and sudo both name the requesting user to the installer, which is
  /// where the unit takes the account it grants the Helper socket to.
  @visibleForTesting
  Future<bool> installService() {
    return linuxElevation.elevate([appPath.helperPath, 'install']);
  }
}

final linux = system.isLinux && system.hasHelperService ? Linux() : null;
