import 'dart:convert';
import 'dart:io';

import 'package:test/test.dart';

const _self = 'test/lint/agent_doc_names_test.dart';

const _engine = 'Flutter engine source a workaround is pinned to';
const _platform = 'platform tool, API or trace name';

/// Names the guidance mentions although neither the repository nor a Dart
/// dependency carries them.
const _absent = <String, String>{
  '.claude/CLAUDE.md': 'a file the repository must not hold',
  '.codex/hooks.json': 'a Codex surface described before one exists',
  '.codex/rules': 'a Codex surface described before one exists',
  'lib/a/b.dart': 'a placeholder in an example',
  'test/a/b_test.dart': 'a placeholder in an example',
  'routeMode_config': 'the key a broken lookup shows, quoted as the symptom',
  'process_linux.cc': 'Dart VM source',
  'inputTypeFromTextInputType': _engine,
  'FlutterDartProject.mm': _engine,
  'enableImpeller': _engine,
  'FlutterSurfaceManager.mm': _engine,
  'WindowsLifecycleManager': _engine,
  'windows_lifecycle_manager.cc': _engine,
  'FlutterEngine.mm': _engine,
  'handleWillBecomeActive': _engine,
  'fl_window_state_monitor.cc': _engine,
  'FlViewRendererSubsurface': _engine,
  'fl_view_renderer_subsurface.cc': _engine,
  'round_superellipse_param.cc': _engine,
  'set_impeller_switch': _engine,
  'FLUTTER_ENGINE_SWITCHES': _engine,
  'size_allocate': _platform,
  'viewWillAppear': _platform,
  'NSStatusBarWindow': _platform,
  'java_home': _platform,
  'panZoom': _platform,
  'latchBuffer': _platform,
  'ANDROID_SERIAL': _platform,
};

/// Guidance that describes code outside the repository, so only its paths
/// are checked.
const _foreignNames = {
  '.agents/ios-measurements.md': 'UIKit and SwiftUI internals measured on iOS',
};

final _fence = RegExp(r'^\s*```');
final _span = RegExp(r'`([^`]+)`');
final _word = RegExp(r'[A-Za-z_][A-Za-z0-9_]*');
final _symbol = RegExp(r'^@?([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)(?:\(.*\))?$');
final _codeName = RegExp(r'[a-z0-9][A-Z]|[A-Za-z0-9]_[A-Za-z0-9]|^_[A-Za-z]');
final _pathChars = RegExp(r'^(?!\.\w+$)[\w.\-/]+$');
final _packageUri = RegExp(r'^package:(\w+)/([\w.\-/]+)$');
final _source = RegExp(
  r'\.(dart|rs|kt|kts|java|swift|m|mm|h|c|cc|cpp|go|py|sh|ps1|frag|glsl'
  r'|gradle|cmake|iss|nsi)$',
);
final _data = RegExp(r'\.(md|yaml|yml|toml|json|arb|txt|xml|plist|html|css)$');

List<String> _listed(String directory) {
  final listed = Process.runSync('git', [
    '-C',
    directory,
    'ls-files',
    '-z',
  ], stdoutEncoding: utf8);
  expect(listed.exitCode, 0, reason: '$directory: ${listed.stderr}');
  return [
    for (final path in (listed.stdout as String).split('\x00'))
      if (path.isNotEmpty) path,
  ];
}

/// The files of the repository and of every checked out submodule, listed
/// one by one: a worktree's submodules need not be active in its git config.
List<String> _tracked() {
  final submodules = [
    for (final match in RegExp(
      r'^\s*path\s*=\s*(.+?)\s*$',
      multiLine: true,
    ).allMatches(File('.gitmodules').readAsStringSync()))
      match[1]!,
  ];
  return [
    ..._listed('.'),
    for (final submodule in submodules)
      if (FileSystemEntity.typeSync('$submodule/.git') !=
          FileSystemEntityType.notFound)
        for (final path in _listed(submodule)) '$submodule/$path',
  ];
}

/// Which of [paths] git ignores: build outputs and local configuration the
/// guidance names but no checkout tracks.
/// Each is also asked with a slash: `/target/` never matches an absent path.
Set<String> _ignored(List<String> paths, [String directory = '.']) {
  if (paths.isEmpty) return const {};
  final asked = {
    for (final path in paths) ...{
      path: path,
      if (!path.endsWith('/')) '$path/': path,
    },
  };
  final result = Process.runSync('git', [
    '-C',
    directory,
    'check-ignore',
    '--no-index',
    ...asked.keys,
  ], stdoutEncoding: utf8);
  expect(result.exitCode, anyOf(0, 1), reason: '${result.stderr}');
  return {
    for (final line in const LineSplitter().convert(result.stdout as String))
      asked[line]!,
  };
}

Iterable<(int, String)> _spans(String doc) sync* {
  final lines = doc.split('\n');
  var fenced = false;
  for (var i = 0; i < lines.length; i++) {
    if (_fence.hasMatch(lines[i])) {
      fenced = !fenced;
      continue;
    }
    if (fenced) continue;
    for (final match in _span.allMatches(lines[i])) {
      yield (i + 1, match[1]!.trim());
    }
  }
}

/// Library directories of the Dart SDK and of every package the root package
/// resolves, which is where the framework names the guidance uses live.
List<Directory> _dependencyLibraries() {
  final config =
      jsonDecode(File('.dart_tool/package_config.json').readAsStringSync())
          as Map<String, dynamic>;
  final base = Directory('.dart_tool').absolute.uri;
  final roots = [
    if (config['flutterRoot'] case final String flutter)
      Uri.parse(flutter).resolve('bin/cache/dart-sdk/lib/'),
    for (final package in config['packages'] as List<dynamic>)
      if (package case {
        'rootUri': final String root,
        'packageUri': final String lib,
      })
        base.resolve(root.endsWith('/') ? root : '$root/').resolve(lib),
  ];
  return [
    for (final root in roots)
      if (!root.path.contains('/plugins/')) Directory.fromUri(root),
  ];
}

class _Repository {
  _Repository(List<String> tracked)
    : files = tracked.toSet(),
      topLevel = {for (final file in tracked) file.split('/').first} {
    for (final file in tracked) {
      for (var i = file.indexOf('/'); i > 0; i = file.indexOf('/', i + 1)) {
        dirs.add(file.substring(0, i));
      }
      if (file.endsWith('.md') || file == _self) continue;
      final String source;
      try {
        source = File(file).readAsStringSync();
      } on FileSystemException {
        continue;
      }
      for (final match in _word.allMatches(source)) {
        words.add(match[0]!);
      }
    }
  }

  final Set<String> files;
  final Set<String> topLevel;
  final dirs = <String>{};
  final words = <String>{};

  bool hasPath(String path) {
    final trimmed = path.endsWith('/')
        ? path.substring(0, path.length - 1)
        : path;
    if (files.contains(trimmed) || dirs.contains(trimmed)) return true;
    final suffix = '/$trimmed';
    return files.any((file) => file.endsWith(suffix)) ||
        dirs.any((dir) => dir.endsWith(suffix));
  }

  /// Whether [path] has to name something tracked: it starts at a top level
  /// entry, or names a source file. Other spellings with a slash are URLs,
  /// channels, ratios, or build outputs, which the index does not hold.
  bool claims(String path) {
    final first = path.split('/').first;
    if (path.contains('/')) {
      return topLevel.contains(first) || _source.hasMatch(path);
    }
    return _source.hasMatch(path);
  }
}

typedef _Claim = ({String doc, int line, String name});

void main() {
  test('a directory a submodule ignores counts before it is built', () {
    final root = Directory.systemTemp.createTempSync('agent_doc_names');
    addTearDown(() => root.deleteSync(recursive: true));
    final submodule = Directory('${root.path}/sub')..createSync();
    for (final repository in [root, submodule]) {
      final init = Process.runSync('git', ['init', '-q', repository.path]);
      expect(init.exitCode, 0, reason: '${init.stderr}');
    }
    File('${submodule.path}/.gitignore').writeAsStringSync('/target/\n');

    expect(_ignored(['sub/target', 'sub/src'], root.path), {'sub/target'});
  });

  test('every code name and path the agent guidance names exists', () {
    if (!File('concord/Cargo.toml').existsSync()) {
      markTestSkipped('the concord submodule is not checked out');
      return;
    }
    final tracked = _tracked();
    final repository = _Repository(tracked);
    final docs = [
      for (final file in tracked)
        if (file == 'AGENTS.md' ||
            file.startsWith('.agents/') && file.endsWith('.md'))
          file,
    ];

    final names = <_Claim>[];
    final paths = <_Claim>[];
    for (final doc in docs) {
      for (final (line, span) in _spans(File(doc).readAsStringSync())) {
        if (_packageUri.firstMatch(span) case final match?) {
          final plugin = 'plugins/${match[1]}';
          if (repository.dirs.contains(plugin)) {
            paths.add((doc: doc, line: line, name: '$plugin/lib/${match[2]}'));
          }
        } else if (_symbol.firstMatch(span) case final match?
            when !_source.hasMatch(span) && !_data.hasMatch(span)) {
          if (_foreignNames.containsKey(doc)) continue;
          for (final part in match[1]!.split('.')) {
            if (_codeName.hasMatch(part)) {
              names.add((doc: doc, line: line, name: part));
            }
          }
        } else if (_pathChars.hasMatch(span) &&
            !span.startsWith('/') &&
            repository.claims(span)) {
          paths.add((doc: doc, line: line, name: span));
        }
      }
    }

    final unknown = {
      for (final claim in names)
        if (!repository.words.contains(claim.name) &&
            !_absent.containsKey(claim.name))
          claim.name,
    };
    for (final library in _dependencyLibraries()) {
      if (unknown.isEmpty) break;
      if (!library.existsSync()) continue;
      for (final entity in library.listSync(recursive: true)) {
        if (entity is! File || !entity.path.endsWith('.dart')) continue;
        final source = entity.readAsStringSync();
        unknown.removeWhere(
          (name) =>
              source.contains(name) &&
              RegExp('\\b${RegExp.escape(name)}\\b').hasMatch(source),
        );
        if (unknown.isEmpty) break;
      }
    }
    final ignored = _ignored([
      for (final claim in paths)
        if (!repository.hasPath(claim.name)) claim.name,
    ]);

    final problems = <String>[];
    final used = <String>{};
    for (final claim in names) {
      if (repository.words.contains(claim.name)) continue;
      if (_absent.containsKey(claim.name)) {
        used.add(claim.name);
        continue;
      }
      if (!unknown.contains(claim.name)) continue;
      problems.add(
        '${claim.doc}:${claim.line}: `${claim.name}` is declared nowhere',
      );
    }
    for (final claim in paths) {
      if (repository.hasPath(claim.name) || ignored.contains(claim.name)) {
        continue;
      }
      if (_absent.containsKey(claim.name)) {
        used.add(claim.name);
        continue;
      }
      problems.add(
        '${claim.doc}:${claim.line}: `${claim.name}` is no tracked path',
      );
    }
    for (final name in _absent.keys) {
      if (!used.contains(name)) {
        problems.add('$_self lists `$name`, which no guidance names any more');
      }
    }
    expect(problems, isEmpty, reason: problems.join('\n'));
  });
}
