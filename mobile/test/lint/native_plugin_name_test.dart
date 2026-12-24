import 'dart:io';

import 'package:test/test.dart';

// Joined at run time so this file does not hold the name it looks for.
final _formerName = ['rust', 'api'].join('_');
const _releaseHistory = {'CHANGELOG.md', 'changelog.json'};
const _installer = 'windows/packaging/exe/inno_setup.iss';
final _upgradeCleanup = 'Type: files; Name: "{app}\\\\$_formerName.dll"';

List<String> _offenders(String path, File file) {
  final offenders = <String>[];
  if (path.toLowerCase().contains(_formerName)) offenders.add(path);
  if (!file.existsSync()) return offenders;
  final List<String> lines;
  try {
    lines = file.readAsLinesSync();
  } on FileSystemException {
    return offenders;
  }
  for (var i = 0; i < lines.length; i++) {
    if (path == _installer && lines[i] == _upgradeCleanup) continue;
    if (lines[i].toLowerCase().contains(_formerName)) {
      offenders.add('$path:${i + 1}');
    }
  }
  return offenders;
}

void main() {
  group('the installer', () {
    late Directory dir;

    setUp(() => dir = Directory.systemTemp.createTempSync('native_name'));
    tearDown(() => dir.deleteSync(recursive: true));

    List<String> offendersOf(List<String> lines, String ending) {
      final file = File('${dir.path}/inno_setup.iss')
        ..writeAsStringSync('${lines.join(ending)}$ending');
      return _offenders(_installer, file);
    }

    for (final (label, ending) in [('LF', '\n'), ('CRLF', '\r\n')]) {
      test('may delete the former library with $label endings', () {
        expect(
          offendersOf(['[InstallDelete]', _upgradeCleanup, '[Files]'], ending),
          isEmpty,
        );
      });

      test('names it nowhere else with $label endings', () {
        expect(offendersOf([_upgradeCleanup, '; $_formerName.dll'], ending), [
          '$_installer:2',
        ]);
      });
    }
  });

  test('no tracked file uses the former name of the native plugin', () {
    final listed = Process.runSync('git', ['ls-files', '-z']);
    expect(listed.exitCode, 0, reason: '${listed.stderr}');
    final offenders = <String>[
      for (final path in (listed.stdout as String).split('\x00'))
        if (path.isNotEmpty && !_releaseHistory.contains(path))
          ..._offenders(path, File(path)),
    ];
    expect(offenders, isEmpty, reason: offenders.join('\n'));
  });
}
