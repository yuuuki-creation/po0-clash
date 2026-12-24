import 'dart:convert';
import 'dart:io';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import 'error.dart';

final _log = Logger('util');

/// Recovers the toolchains that Xcode's and Gradle's stripped PATH would hide.
final String? _toolSearchPath = _resolveToolSearchPath();

String? _resolveToolSearchPath() {
  if (Platform.isWindows) return null;
  final entries = (Platform.environment['PATH'] ?? '').split(':');
  final home = Platform.environment['HOME'];
  final candidates = [
    '/opt/homebrew/bin',
    '/usr/local/bin',
    if (home != null && home.isNotEmpty) ...[p.join(home, '.cargo', 'bin')],
  ];
  final missing = candidates
      .where((dir) => !entries.contains(dir) && Directory(dir).existsSync())
      .toList();
  if (missing.isEmpty) return null;
  return [...entries, ...missing].join(':');
}

Map<String, String>? _withToolSearchPath(Map<String, String>? environment) {
  final path = _toolSearchPath;
  if (path == null) return environment;
  return {...?environment, 'PATH': path};
}

ProcessResult runCommand(
  String executable,
  List<String> arguments, {
  String? workingDirectory,
  Map<String, String>? environment,
}) {
  _log.finer('Running: $executable ${arguments.join(' ')}');
  if (environment != null && environment.isNotEmpty) {
    _log.finer('  env: $environment');
  }
  final result = Process.runSync(
    executable,
    arguments,
    workingDirectory: workingDirectory,
    environment: _withToolSearchPath(environment),
    stdoutEncoding: systemEncoding,
    stderrEncoding: systemEncoding,
  );
  final out = (result.stdout as String).trim();
  final err = (result.stderr as String).trim();
  if (out.isNotEmpty) _log.finest(out);
  if (err.isNotEmpty) _log.finest(err);
  if (result.exitCode != 0) {
    throw CommandFailedException(
      executable: executable,
      arguments: arguments,
      exitCode: result.exitCode,
      stdout: out,
      stderr: err,
    );
  }
  return result;
}

/// Where Cargo writes when run in [workingDirectory] under [environment].
String cargoTargetDir(
  String workingDirectory,
  Map<String, String> environment,
) {
  final dir = environment['CARGO_TARGET_DIR'];
  return p.normalize(
    p.join(workingDirectory, dir == null || dir.isEmpty ? 'target' : dir),
  );
}

typedef StreamedCommand =
    Future<void> Function(
      String executable,
      List<String> arguments, {
      String? workingDirectory,
      Map<String, String>? environment,
    });

/// The hooks runner drops SDKROOT, and Xcode's build phases put the toolchain's
/// clang, which has no default SDK, ahead of /usr/bin/clang on PATH.
String macosSdkRoot() =>
    (runCommand('xcrun', ['--sdk', 'macosx', '--show-sdk-path']).stdout
            as String)
        .trim();

Future<void> runCommandStream(
  String executable,
  List<String> arguments, {
  String? workingDirectory,
  Map<String, String>? environment,
}) async {
  _log.info('exec: $executable ${arguments.join(' ')}');
  final process = await Process.start(
    executable,
    arguments,
    workingDirectory: workingDirectory,
    environment: _withToolSearchPath(environment),
    includeParentEnvironment: true,
    runInShell: Platform.isWindows,
  );
  process.stdout.transform(utf8.decoder).transform(const LineSplitter()).listen(
    (line) {
      if (line.isNotEmpty) _log.info(line);
    },
  );
  process.stderr.transform(utf8.decoder).transform(const LineSplitter()).listen(
    (line) {
      if (line.isNotEmpty) _log.warning(line);
    },
  );
  final exitCode = await process.exitCode;
  if (exitCode != 0) {
    throw CommandFailedException(
      executable: executable,
      arguments: arguments,
      exitCode: exitCode,
      stdout: '',
      stderr: '',
    );
  }
}

void ensureDir(String dirPath) {
  final dir = Directory(dirPath);
  if (!dir.existsSync()) {
    dir.createSync(recursive: true);
  }
}
