import 'dart:io';

import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/common/print.dart';
import 'package:fl_clash/common/system_dns.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:flutter/foundation.dart' show visibleForTesting;
import 'package:flutter/services.dart';
import 'package:path/path.dart' as p;
import 'package:native/native.dart' as native;

typedef ProcessRunner =
    Future<ProcessResult> Function(String executable, List<String> arguments);

@visibleForTesting
ProcessRunner runProcess = Process.run;

Future<ProcessResult> runSystemProcess(
  String executable,
  List<String> arguments,
) => runProcess(executable, arguments);

class System {
  static System? _instance;
  bool _isTV = false;

  System._internal();

  factory System() {
    _instance ??= System._internal();
    return _instance!;
  }

  bool get isDesktop => isWindows || isMacOS || isLinux;

  bool get isWindows => Platform.isWindows;

  bool get isMacOS => Platform.isMacOS;

  bool get isAndroid => Platform.isAndroid;

  bool get isLinux => Platform.isLinux;

  bool get isTV => _isTV;

  /// The OS major version: the API level on Android, the macOS major
  /// version, 10 on Windows 10 and 11 alike, and 0 elsewhere.
  Future<int> init(
    Future<({int sdkInt, bool isTelevision})> Function() androidDevice,
  ) async {
    if (isAndroid) {
      final info = await androidDevice();
      _isTV = info.isTelevision;
      return info.sdkInt;
    }
    return native.osMajorVersion();
  }

  /// A read-only nosuid mount at a path that changes every run: no elevation sticks.
  bool get isAppImage =>
      isLinux && Platform.environment.containsKey('APPIMAGE');

  late final bool _hasSystemd = Directory('/run/systemd/system').existsSync();

  bool get hasHelperService =>
      isWindows || (isLinux && !isAppImage && _hasSystemd);

  /// `SERVICE_DISABLED`, the service start type no start request can override.
  static const _serviceDisabled = 4;

  /// Says nothing of whether it runs; a registration this account cannot
  /// read, or one the SCM has marked for deletion, counts as none.
  bool get helperServiceInstalled {
    if (Platform.isLinux) {
      return File(helperUnitPath).existsSync();
    }
    if (Platform.isWindows) {
      return windowsHelperRegistered(
        dword: (value) =>
            native.readLocalMachineDword(key: helperServiceKey, value: value),
        string: (value) =>
            native.readLocalMachineString(key: helperServiceKey, value: value),
        helperCopy: windowsHelperCopyPath(),
      );
    }
    return false;
  }

  @visibleForTesting
  static bool windowsHelperRegistered({
    required int? Function(String value) dword,
    required String? Function(String value) string,
    required String? helperCopy,
  }) {
    final start = dword('Start');
    if (start == null ||
        start == _serviceDisabled ||
        dword('DeleteFlag') == 1) {
      return false;
    }
    final command = string('ImagePath');
    return command == null ||
        helperCopy == null ||
        isCurrentHelperCommand(command, helperCopy);
  }

  @visibleForTesting
  static bool isCurrentHelperCommand(String command, String helperCopy) {
    final match = RegExp(
      r'^\s*(?:"([^"]+)"|([^\s"]+))\s+--owner-sid\s+(\S+)\s*$',
    ).firstMatch(command);
    if (match == null) {
      return false;
    }
    return p.windows.equals(match[1] ?? match[2]!, helperCopy);
  }

  static const _inheritedAclPermissions =
      'list,search,add_file,add_subdirectory,delete,delete_child,'
      'file_inherit,directory_inherit';

  @visibleForTesting
  static List<String> aclArguments(String homeDirPath, String userName) {
    return [
      '-R',
      '+a',
      'user:$userName allow $_inheritedAclPermissions',
      homeDirPath,
    ];
  }

  Future<void> grantHomeDirAccess(String homeDirPath) async {
    if (!isMacOS) {
      return;
    }
    final userName = Platform.environment['USER'];
    if (userName == null || userName.isEmpty) {
      return;
    }
    try {
      final result = await runProcess(
        'chmod',
        aclArguments(homeDirPath, userName),
      );
      if (result.exitCode != 0) {
        commonPrint.log(
          'chmod +a exited with ${result.exitCode}: ${result.stderr.toString().trim()}',
          logLevel: LogLevel.warning,
        );
      }
    } catch (error) {
      commonPrint.log(
        'chmod +a failed: ${compactError(error)}',
        logLevel: LogLevel.warning,
      );
    }
  }

  Future<void> exit() async {
    if (system.isAndroid) {
      await SystemNavigator.pop();
    }
  }
}

final system = System();

String? windowsHelperCopyPath() {
  final programFiles = native.programFilesDir();
  return programFiles == null
      ? null
      : p.windows.join(programFiles, appHelperService, '$appHelperService.exe');
}

class MacOS implements SystemDnsPort {
  static MacOS? _instance;

  MacOS._internal();

  factory MacOS() {
    _instance ??= MacOS._internal();
    return _instance!;
  }

  @override
  Future<bool> writeDnsServers(String service, List<String> servers) async {
    final result = await _run('networksetup', [
      '-setdnsservers',
      service,
      if (servers.isEmpty) 'Empty',
      if (servers.isNotEmpty) ...servers,
    ]);
    return result != null;
  }

  Future<ProcessResult?> _run(String executable, List<String> arguments) async {
    final label = '$executable ${arguments.first}';
    try {
      final result = await runProcess(executable, arguments);
      if (result.exitCode != 0) {
        commonPrint.log(
          '$label exited with ${result.exitCode}: ${result.stderr.toString().trim()}',
          logLevel: LogLevel.error,
        );
        return null;
      }
      return result;
    } catch (error) {
      commonPrint.log(
        '$label failed: ${compactError(error)}',
        logLevel: LogLevel.error,
      );
      return null;
    }
  }
}

final macOS = system.isMacOS ? MacOS() : null;
