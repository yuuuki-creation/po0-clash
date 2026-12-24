import 'dart:io';

import 'package:analyzer/dart/analysis/features.dart';
import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/visitor.dart';
import 'package:analyzer/source/line_info.dart';
import 'package:path/path.dart' as p;
import 'package:test/test.dart';

import 'sources.dart';

const _maxFileLines = 800;
const _maxTestFileLines = 600;
const _maxFunctionLines = 120;
const _ratchetPath = 'test/lint/length_ratchets.txt';
const _testRoots = ['test', 'plugins/prism_ui/test'];

int _defaultFileCeiling(String path) =>
    _testRoots.any((root) => p.isWithin(root, path))
    ? _maxTestFileLines
    : _maxFileLines;

bool _isGeneratedDart(String path) {
  return path.startsWith('lib/l10n/') ||
      path.contains('/generated/') ||
      path.endsWith('.g.dart') ||
      path.endsWith('.freezed.dart');
}

List<File> _dartSourceFiles() {
  final files = <File>[
    for (final entity in sourceEntities())
      if (entity is File &&
          entity.path.endsWith('.dart') &&
          !_isGeneratedDart(p.relative(entity.path)))
        entity,
  ];
  files.sort((a, b) => p.relative(a.path).compareTo(p.relative(b.path)));
  return files;
}

List<File> _testFiles() {
  final files = <File>[
    for (final entity in sourceEntities(_testRoots))
      if (entity is File && entity.path.endsWith('_test.dart')) entity,
  ];
  files.sort((a, b) => p.relative(a.path).compareTo(p.relative(b.path)));
  return files;
}

const _prunedAndroidDirs = {'build', '.gradle', 'test', 'androidTest'};

List<File> _kotlinSourceFiles() {
  final root = Directory('android');
  if (!root.existsSync()) {
    return const [];
  }
  final files = <File>[];
  final queue = <Directory>[root];
  while (queue.isNotEmpty) {
    final dir = queue.removeLast();
    for (final entity in dir.listSync(followLinks: false)) {
      if (entity is Directory) {
        final name = p.basename(entity.path);
        final relative = p.relative(entity.path);
        if (_prunedAndroidDirs.contains(name) || relative == 'android/tests') {
          continue;
        }
        queue.add(entity);
      } else if (entity is File && entity.path.endsWith('.kt')) {
        files.add(entity);
      }
    }
  }
  files.sort((a, b) => p.relative(a.path).compareTo(p.relative(b.path)));
  return files;
}

int _countLines(String content) {
  if (content.isEmpty) {
    return 0;
  }
  var lines = '\n'.allMatches(content).length;
  if (!content.endsWith('\n')) {
    lines++;
  }
  return lines;
}

class _FunctionCollector extends SimpleAstVisitor<void> {
  _FunctionCollector(this.lineInfo);

  final LineInfo lineInfo;
  final List<(String name, int lines)> entries = [];

  int _linesOf(AnnotatedNode node) {
    final start = lineInfo
        .getLocation(node.firstTokenAfterCommentAndMetadata.offset)
        .lineNumber;
    final end = lineInfo.getLocation(node.endToken.end).lineNumber;
    return end - start + 1;
  }

  static String _accessorPrefix({
    required bool isGetter,
    required bool isSetter,
  }) => isGetter
      ? 'get '
      : isSetter
      ? 'set '
      : '';

  void _record(Map<String, int> seen, String base, AnnotatedNode node) {
    final count = (seen[base] ?? 0) + 1;
    seen[base] = count;
    entries.add((count == 1 ? base : '$base#$count', _linesOf(node)));
  }

  void _visitMembers(String owner, NodeList<ClassMember> members) {
    final seen = <String, int>{};
    for (final member in members) {
      if (member is MethodDeclaration) {
        final kind = _accessorPrefix(
          isGetter: member.isGetter,
          isSetter: member.isSetter,
        );
        _record(seen, '$owner.$kind${member.name.lexeme}', member);
      } else if (member is ConstructorDeclaration) {
        final ctor = member.name?.lexeme ?? 'new';
        entries.add(('$owner.$ctor', _linesOf(member)));
      }
    }
  }

  void _visitBody(String owner, ClassBody body) {
    if (body is BlockClassBody) {
      _visitMembers(owner, body.members);
    }
  }

  @override
  void visitCompilationUnit(CompilationUnit node) {
    final extCount = <String, int>{};
    final topSeen = <String, int>{};
    for (final decl in node.declarations) {
      if (decl is FunctionDeclaration) {
        final kind = _accessorPrefix(
          isGetter: decl.isGetter,
          isSetter: decl.isSetter,
        );
        _record(topSeen, '$kind${decl.name.lexeme}', decl);
      } else if (decl is ClassDeclaration) {
        _visitBody(decl.namePart.typeName.lexeme, decl.body);
      } else if (decl is MixinDeclaration) {
        _visitMembers(decl.name.lexeme, decl.body.members);
      } else if (decl is EnumDeclaration) {
        _visitMembers(decl.namePart.typeName.lexeme, decl.body.members);
      } else if (decl is ExtensionDeclaration) {
        final target =
            decl.name?.lexeme ??
            'extension(${decl.onClause?.extendedType.toSource() ?? '?'})';
        final count = (extCount[target] ?? 0) + 1;
        extCount[target] = count;
        final owner = count == 1 ? target : '$target#$count';
        _visitMembers(owner, decl.body.members);
      } else if (decl is ExtensionTypeDeclaration) {
        _visitBody(decl.namePart.typeName.lexeme, decl.body);
      }
    }
  }
}

typedef _Ratchets = ({
  Map<String, int> files,
  Map<String, int> functions,
  Set<String> exemptFiles,
});

_Ratchets _loadRatchets() {
  final files = <String, int>{};
  final functions = <String, int>{};
  final exemptFiles = <String>{};
  final rawLines = File(_ratchetPath).readAsLinesSync();
  for (var i = 0; i < rawLines.length; i++) {
    final line = rawLines[i].trim();
    if (line.isEmpty || line.startsWith('#')) {
      continue;
    }
    final parts = line.split(RegExp(r'\s+'));
    if (parts case ['file-exempt', final path]) {
      if (!exemptFiles.add(path)) {
        fail('$_ratchetPath:${i + 1}: duplicate file-exempt entry "$path"');
      }
      continue;
    }
    if (parts.length != 3) {
      fail('$_ratchetPath:${i + 1}: expected "<kind> <key> <limit>"');
    }
    final kind = parts[0];
    final key = parts[1];
    final limit = int.tryParse(parts[2]);
    if (limit == null) {
      fail('$_ratchetPath:${i + 1}: invalid line limit "${parts[2]}"');
    }
    switch (kind) {
      case 'file-lines':
        if (files.containsKey(key)) {
          fail('$_ratchetPath:${i + 1}: duplicate file-lines entry "$key"');
        }
        files[key] = limit;
      case 'fn-lines':
        if (functions.containsKey(key)) {
          fail('$_ratchetPath:${i + 1}: duplicate fn-lines entry "$key"');
        }
        functions[key] = limit;
      default:
        fail('$_ratchetPath:${i + 1}: unknown ratchet kind "$kind"');
    }
  }
  return (files: files, functions: functions, exemptFiles: exemptFiles);
}

Map<String, int> _measureFiles() {
  final counts = <String, int>{};
  for (final file in [
    ..._dartSourceFiles(),
    ..._kotlinSourceFiles(),
    ..._testFiles(),
  ]) {
    counts[p.relative(file.path)] = _countLines(file.readAsStringSync());
  }
  return counts;
}

Map<String, int> _measureFunctions() {
  final counts = <String, int>{};
  final features = FeatureSet.latestLanguageVersion();
  for (final file in _dartSourceFiles()) {
    final relative = p.relative(file.path);
    final result = parseString(
      content: file.readAsStringSync(),
      path: relative,
      featureSet: features,
      throwIfDiagnostics: false,
    );
    final collector = _FunctionCollector(result.lineInfo);
    result.unit.accept(collector);
    for (final (name, lines) in collector.entries) {
      counts['$relative::$name'] = lines;
    }
  }
  return counts;
}

List<String> _fileOffenders(Map<String, int> fileLines, _Ratchets ratchets) => [
  for (final MapEntry(key: path, value: lines) in fileLines.entries)
    if (!ratchets.exemptFiles.contains(path))
      if (ratchets.files[path] ?? _defaultFileCeiling(path) case final limit
          when lines > limit)
        '$path: $lines lines (ceiling $limit)',
];

void main() {
  test(
    'a test file is held to the test ceiling unless the ratchet lists it',
    () {
      final ratchets = (
        files: {'test/listed_test.dart': 700},
        functions: <String, int>{},
        exemptFiles: <String>{},
      );
      expect(
        _fileOffenders({
          'test/a_test.dart': _maxTestFileLines + 1,
          'plugins/prism_ui/test/b_test.dart': _maxTestFileLines + 1,
          'test/listed_test.dart': 700,
          'lib/a.dart': _maxTestFileLines + 1,
        }, ratchets),
        [
          'test/a_test.dart: 601 lines (ceiling 600)',
          'plugins/prism_ui/test/b_test.dart: 601 lines (ceiling 600)',
        ],
      );
    },
  );

  late _Ratchets ratchets;
  late Map<String, int> fileLines;
  late Map<String, int> fnLines;

  setUpAll(() {
    ratchets = _loadRatchets();
    fileLines = _measureFiles();
    fnLines = _measureFunctions();
  });

  test('no source file exceeds its line ceiling', () {
    final offenders = _fileOffenders(fileLines, ratchets);
    expect(
      offenders,
      isEmpty,
      reason:
          'Files exceeded their line ceiling (default $_maxFileLines, '
          '$_maxTestFileLines for a test, or $_ratchetPath). Split the file '
          'instead of raising the ratchet:\n'
          '${offenders.join('\n')}',
    );
  });

  test('no Dart function or method exceeds its line ceiling', () {
    final offenders = <String>[];
    for (final MapEntry(key: key, value: lines) in fnLines.entries) {
      final limit = ratchets.functions[key] ?? _maxFunctionLines;
      if (lines > limit) {
        offenders.add('$key: $lines lines (ceiling $limit)');
      }
    }
    expect(
      offenders,
      isEmpty,
      reason:
          'Functions exceeded their line ceiling (default $_maxFunctionLines, '
          'or $_ratchetPath). Split the function instead of raising the '
          'ratchet:\n${offenders.join('\n')}',
    );
  });

  test('length ratchets stay tight and have no stale entries', () {
    final stale = <String>[];
    for (final MapEntry(key: path, value: ceiling) in ratchets.files.entries) {
      final actual = fileLines[path];
      if (actual == null) {
        stale.add('file-lines $path $ceiling — file no longer exists');
      } else if (actual <= _defaultFileCeiling(path)) {
        stale.add(
          'file-lines $path $ceiling — now $actual lines '
          '(<= ${_defaultFileCeiling(path)}); remove this entry',
        );
      } else if (actual < ceiling) {
        stale.add(
          'file-lines $path $ceiling — shrank to $actual lines; tighten ceiling',
        );
      }
    }
    for (final path in ratchets.exemptFiles) {
      final actual = fileLines[path];
      if (actual == null) {
        stale.add('file-exempt $path — file no longer exists');
      } else if (actual <= _defaultFileCeiling(path)) {
        stale.add(
          'file-exempt $path — now $actual lines '
          '(<= ${_defaultFileCeiling(path)}); remove this entry',
        );
      } else if (ratchets.files.containsKey(path)) {
        stale.add('file-exempt $path — also has a file-lines ceiling');
      }
    }
    for (final MapEntry(key: key, value: ceiling)
        in ratchets.functions.entries) {
      final actual = fnLines[key];
      if (actual == null) {
        stale.add('fn-lines $key $ceiling — symbol no longer exists');
      } else if (actual <= _maxFunctionLines) {
        stale.add(
          'fn-lines $key $ceiling — now $actual lines (<= $_maxFunctionLines); '
          'remove this entry',
        );
      } else if (actual < ceiling) {
        stale.add(
          'fn-lines $key $ceiling — shrank to $actual lines; tighten ceiling',
        );
      }
    }
    expect(
      stale,
      isEmpty,
      reason:
          'Update $_ratchetPath so ceilings only move down:\n'
          '${stale.join('\n')}',
    );
  });
}
