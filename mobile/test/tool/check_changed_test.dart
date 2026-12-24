@TestOn('!windows')
library;

import 'dart:io';

import 'package:path/path.dart' as p;
import 'package:test/test.dart';

const _fakeTools = ['flutter', 'dart', 'make', 'cargo', 'node'];
const _coreSet = 'libclash/macos/current';
const _builds = [
  _coreSet,
  'concord/target/.keep',
  'plugins/native/rust/target/.keep',
];

String _hostCoreSet() {
  if (Platform.isMacOS) return _coreSet;
  final machine = (Process.runSync('uname', ['-m']).stdout as String).trim();
  final arch = machine == 'x86_64' ? 'x64' : 'arm64';
  return 'libclash/linux-$arch/current';
}

void main() {
  late Directory repo;
  late File calls;

  void write(String path, [String content = '']) {
    File(p.join(repo.path, path))
      ..createSync(recursive: true)
      ..writeAsStringSync(content);
  }

  ProcessResult git(List<String> arguments) {
    return Process.runSync(
      'git',
      arguments,
      workingDirectory: repo.path,
      environment: {
        'GIT_AUTHOR_NAME': 'Check test',
        'GIT_AUTHOR_EMAIL': 'check-test@example.com',
        'GIT_COMMITTER_NAME': 'Check test',
        'GIT_COMMITTER_EMAIL': 'check-test@example.com',
      },
    );
  }

  ProcessResult check(List<String> paths, {String fail = ''}) {
    return Process.runSync(
      'bash',
      ['tool/check_changed.sh', if (paths.isNotEmpty) '--', ...paths],
      workingDirectory: repo.path,
      environment: {
        'PATH': '${p.join(repo.path, 'bin')}:${Platform.environment['PATH']}',
        'CALLS': calls.path,
        'FAKE_FAIL': fail,
      },
    );
  }

  List<String> invoked() =>
      calls.existsSync() ? calls.readAsLinesSync() : const [];

  String testRun() => invoked().singleWhere(
    (line) => line.startsWith('dart run tool/test.dart'),
  );

  setUp(() {
    repo = Directory.systemTemp.createTempSync('flclash-check-');
    calls = File(p.join(repo.path, 'calls.log'));
    write(
      'tool/check_changed.sh',
      File('tool/check_changed.sh').readAsStringSync(),
    );
    write('pubspec.yaml', 'name: fl_clash\n');
    write(
      '.gitignore',
      'bin/\ncalls.log\nlibclash/\nconcord/target/\nplugins/native/rust/target/\n',
    );
    for (final build in _builds) {
      write(build == _coreSet ? _hostCoreSet() : build);
    }
    for (final tool in _fakeTools) {
      write(
        'bin/$tool',
        '#!/bin/sh\n'
            'echo "$tool \$*" >> "\$CALLS"\n'
            'if [ -n "\$FAKE_FAIL" ]; then\n'
            '  case "$tool \$*" in *"\$FAKE_FAIL"*)\n'
            '    echo "error • broken on purpose • lib/a/b.dart:1:1"; exit 1 ;;\n'
            '  esac\n'
            'fi\n',
      );
      Process.runSync('chmod', ['+x', p.join(repo.path, 'bin', tool)]);
    }
    write('lib/a/b.dart', 'int b() => 1;\n');
    write('test/a/b_test.dart');
    write('test/x/uses_b_test.dart', "import 'package:fl_clash/a/b.dart';\n");
    write('test/y/other_test.dart', "import 'package:fl_clash/a/c.dart';\n");
    write('test/lint/rule_test.dart');
    git(['init', '--quiet', '--initial-branch=main']);
    git(['add', '.']);
    git(['commit', '--quiet', '--message', 'chore: start']);
  });

  tearDown(() => repo.deleteSync(recursive: true));

  test('a lib change runs format, analyze, its tests and the lint suite', () {
    final result = check(['lib/a/b.dart']);

    expect(result.exitCode, 0, reason: '${result.stdout}${result.stderr}');
    expect(
      invoked(),
      containsAll([
        'dart format --output=none --set-exit-if-changed lib/a/b.dart',
        'make --no-print-directory comment-density FILES=lib/a/b.dart',
        'flutter analyze --no-fatal-infos',
      ]),
    );
    expect(
      testRun().split(' '),
      containsAll([
        'test/a/b_test.dart',
        'test/x/uses_b_test.dart',
        'test/lint',
      ]),
    );
    expect(testRun(), isNot(contains('test/y/other_test.dart')));
  });

  test('a helper change runs only the tests that import that file', () {
    write('test/helpers/h.dart');
    write('test/v/v_test.dart', "import '../helpers/h.dart';\n");
    write('test/w/w_test.dart', "import '../other/h.dart';\n");
    write('test/other/h.dart');

    final result = check(['test/helpers/h.dart']);

    expect(result.exitCode, 0, reason: '${result.stdout}${result.stderr}');
    expect(testRun(), contains('test/v/v_test.dart'));
    expect(testRun(), isNot(contains('test/w/w_test.dart')));
    expect(testRun(), isNot(contains('test/lint')));
  });

  test('without paths it takes staged, unstaged and untracked changes', () {
    write('lib/a/b.dart', 'int b() => 2;\n');
    write('tool/hooks/new_hook.sh', 'exit 0\n');
    write('changelog.json', '{}\n');
    git(['add', 'changelog.json']);

    final result = check(const []);

    expect(result.exitCode, 0, reason: '${result.stdout}${result.stderr}');
    expect(result.stdout, contains('3 changed file(s)'));
    expect(
      invoked(),
      containsAll([
        'make --no-print-directory hooks-test',
        'make --no-print-directory changelog-verify',
        'flutter analyze --no-fatal-infos',
      ]),
    );
    expect(testRun(), contains('test/a/b_test.dart'));
  });

  test('a deleted generated file fails the run', () {
    write('lib/models/generated/m.g.dart');
    git(['add', '.']);
    git(['commit', '--quiet', '--message', 'chore: generate']);
    File(p.join(repo.path, 'lib/models/generated/m.g.dart')).deleteSync();

    final result = check(['README.md']);

    expect(result.exitCode, 1);
    expect(result.stdout, contains('---- FAIL generated-files'));
    expect(result.stdout, contains('lib/models/generated/m.g.dart'));
  });

  test('Rust and Concord changes are listed, never built', () {
    final result = check([
      'concord',
      'plugins/native/rust/src/lib.rs',
      'services/helper/src/main.rs',
      'android/core/jni/src/lib.rs',
    ]);

    expect(result.exitCode, 0, reason: '${result.stdout}${result.stderr}');
    expect(result.stdout, contains('needs cargo: make rust-check'));
    expect(result.stdout, contains('needs cargo: make core-gate'));
    expect(
      invoked().where(
        (line) => line.startsWith('cargo') || line.contains('rust-check'),
      ),
      isEmpty,
    );
  });

  test('platform and CI changes are listed as not run', () {
    final result = check([
      'android/app/src/main/kotlin/A.kt',
      'macos/Runner/AppDelegate.swift',
      '.github/workflows/build.yaml',
    ]);

    expect(result.exitCode, 0, reason: '${result.stdout}${result.stderr}');
    expect(result.stdout, contains('not run: Gradle compile'));
    expect(
      result.stdout,
      contains('not run: flutter build <platform> --debug'),
    );
    expect(result.stdout, contains('not run: .github/workflows/build.yaml'));
    expect(invoked().where((line) => line.startsWith('flutter')), isEmpty);
  });

  test('a failing check ends the output with its name, command and output', () {
    final result = check(['lib/a/b.dart'], fail: 'flutter analyze');

    expect(result.exitCode, 1);
    final lines = (result.stdout as String).trimRight().split('\n');
    final header = lines.indexOf(
      '---- FAIL analyze: flutter analyze --no-fatal-infos',
    );
    expect(header, isNonNegative, reason: '${result.stdout}');
    expect(lines[header + 1], contains('broken on purpose'));
    expect(lines.last, 'check_changed: 1 of 5 check(s) failed: analyze');
  });

  test('a tree without a Core build lists its tests as not run', () {
    Directory(p.join(repo.path, 'libclash')).deleteSync(recursive: true);

    final result = check(['lib/a/b.dart']);

    expect(result.exitCode, 0, reason: '${result.stdout}${result.stderr}');
    expect(result.stdout, contains('not run: tests test/a/b_test.dart'));
    expect(result.stdout, contains('no build of the Concord Core'));
    expect(invoked(), contains('flutter analyze --no-fatal-infos'));
    expect(
      invoked().where((line) => line.startsWith('dart run tool/test.dart')),
      isEmpty,
    );
  });

  test('a tree without the native build lists its tests as not run', () {
    Directory(
      p.join(repo.path, 'plugins/native/rust/target'),
    ).deleteSync(recursive: true);

    final result = check(['lib/a/b.dart']);

    expect(result.stdout, contains('no build of the native library'));
    expect(result.stdout, isNot(contains('Concord Core')));
    expect(
      invoked().where((line) => line.startsWith('dart run tool/test.dart')),
      isEmpty,
    );
  });

  test('with the build hooks off the tests run without any build', () {
    for (final dir in ['libclash', 'concord', 'plugins']) {
      Directory(p.join(repo.path, dir)).deleteSync(recursive: true);
    }
    write(
      'pubspec.yaml',
      'name: fl_clash\n'
          'dev_dependencies:\n'
          '  setup:\n'
          '    path: plugins/setup\n'
          'hooks:\n'
          '  user_defines:\n'
          '    setup:\n'
          '      build_assets: false\n'
          '    native:\n'
          '      build_assets: false\n',
    );

    final result = check(['lib/a/b.dart']);

    expect(result.exitCode, 0, reason: '${result.stdout}${result.stderr}');
    expect(testRun(), contains('test/a/b_test.dart'));
  });

  test(
    'a change no check covers runs nothing but the generated file check',
    () {
      final result = check(['.agents/notes.md']);

      expect(result.exitCode, 0, reason: '${result.stdout}${result.stderr}');
      expect(invoked(), isEmpty);
    },
  );
}
