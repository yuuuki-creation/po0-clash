import 'dart:io';

import 'package:analyzer/dart/analysis/features.dart';
import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/visitor.dart';
import 'package:path/path.dart' as p;
import 'package:test/test.dart';

import 'sources.dart';

const _listPath = 'test/lint/visible_for_testing.txt';

class _SeamCollector extends RecursiveAstVisitor<void> {
  final names = <String>{};

  @override
  void visitAnnotation(Annotation node) {
    final name = switch (node.name) {
      PrefixedIdentifier(:final identifier) => identifier.name,
      final Identifier other => other.name,
    };
    if (name == 'visibleForTesting' || name == 'VisibleForTesting') {
      names.addAll(_declaredNames(node.parent));
    }
    super.visitAnnotation(node);
  }
}

String? _ownerOf(AstNode node) {
  for (AstNode? parent = node.parent; parent != null; parent = parent.parent) {
    switch (parent) {
      case ClassDeclaration(:final namePart):
      case EnumDeclaration(:final namePart):
      case ExtensionTypeDeclaration(:final namePart):
        return namePart.typeName.lexeme;
      case MixinDeclaration(:final name):
        return name.lexeme;
      case ExtensionDeclaration(:final name):
        return name?.lexeme ?? 'extension';
    }
  }
  return null;
}

Iterable<String> _declaredNames(AstNode node) {
  final names = switch (node) {
    FormalParameter(:final name?) => [name.lexeme],
    FieldDeclaration(:final fields) => [
      for (final variable in fields.variables) variable.name.lexeme,
    ],
    TopLevelVariableDeclaration(:final variables) => [
      for (final variable in variables.variables) variable.name.lexeme,
    ],
    MethodDeclaration(:final name) => [name.lexeme],
    FunctionDeclaration(:final name) => [name.lexeme],
    ConstructorDeclaration(:final name) => [name?.lexeme ?? 'new'],
    ClassDeclaration(:final namePart) => [namePart.typeName.lexeme],
    _ => throw StateError(
      'unsupported @visibleForTesting target ${node.runtimeType}',
    ),
  };
  final owner = _ownerOf(node);
  return [for (final name in names) owner == null ? name : '$owner.$name'];
}

Set<String> visibleForTestingSeams(String path, String source) {
  final result = parseString(
    content: source,
    path: path,
    featureSet: FeatureSet.latestLanguageVersion(),
    throwIfDiagnostics: false,
  );
  final collector = _SeamCollector();
  result.unit.accept(collector);
  return {for (final name in collector.names) '$path $name'};
}

final _kotlinSeam = RegExp(
  r'@(?:androidx\.annotation\.)?VisibleForTesting(?:\([^)]*\))?\s+'
  r'(?:[a-z]+\s+)*(?:val|var|fun|class|object|interface)\s+(?:<[^>]*>\s*)?'
  r'(?:[\w.]+\.)?(\w+)',
);

Set<String> kotlinSeams(String path, String source) => {
  for (final match in _kotlinSeam.allMatches(source)) '$path ${match.group(1)}',
};

Set<String> _scanSeams() => {
  for (final entity in Directory('android').listSync(recursive: true))
    if (entity is File &&
        entity.path.endsWith('.kt') &&
        !entity.path.contains('${p.separator}build${p.separator}'))
      ...kotlinSeams(p.relative(entity.path), entity.readAsStringSync()),
  for (final entity in sourceEntities(uiSourceRoots))
    if (entity is File &&
        entity.path.endsWith('.dart') &&
        !entity.path.endsWith('.g.dart') &&
        !entity.path.endsWith('.freezed.dart'))
      ...visibleForTestingSeams(
        p.relative(entity.path),
        entity.readAsStringSync(),
      ),
};

Set<String> _loadList() {
  final listed = <String>{};
  final lines = File(_listPath).readAsLinesSync();
  for (var i = 0; i < lines.length; i++) {
    final line = lines[i].trim();
    if (line.isEmpty || line.startsWith('#')) {
      continue;
    }
    if (!listed.add(line)) {
      fail('$_listPath:${i + 1}: duplicate entry "$line"');
    }
  }
  return listed;
}

List<String> unlistedSeams(Set<String> found, Set<String> listed) =>
    (found.difference(listed).toList()..sort());

void main() {
  test('reports a seam in UI code the list does not name', () {
    const source = '''
import 'package:flutter/foundation.dart' as foundation;

@visibleForTesting
int topLevel() => 0;

class Card {
  Card({@visibleForTesting this.reader});

  final Object? reader;

  @foundation.visibleForTesting
  static int seed = 0;

  @visibleForTesting
  void tap() {}
}
''';
    final found = visibleForTestingSeams('lib/views/card.dart', source);
    expect(found, {
      'lib/views/card.dart topLevel',
      'lib/views/card.dart Card.reader',
      'lib/views/card.dart Card.seed',
      'lib/views/card.dart Card.tap',
    });
    expect(unlistedSeams(found, {'lib/views/card.dart Card.reader'}), [
      'lib/views/card.dart Card.seed',
      'lib/views/card.dart Card.tap',
      'lib/views/card.dart topLevel',
    ]);
  });

  test('reports a Kotlin seam the list does not name', () {
    const source = '''
class Channel(
    @VisibleForTesting internal val spool: () -> Int = { 0 },
) {
    @VisibleForTesting(otherwise = VisibleForTesting.PRIVATE)
    internal fun trim() {}
}
''';
    expect(kotlinSeams('android/app/Channel.kt', source), {
      'android/app/Channel.kt spool',
      'android/app/Channel.kt trim',
    });
  });

  test('code adds no @visibleForTesting seam beyond the list', () {
    final unlisted = unlistedSeams(_scanSeams(), _loadList());
    expect(
      unlisted,
      isEmpty,
      reason:
          'A test reaches code through what it shows or returns and what a '
          'user does to it, not through a test-only seam. Test the behavior '
          'that way instead of adding the seam to $_listPath:\n'
          '${unlisted.join('\n')}',
    );
  });

  test('the list names only seams that still exist', () {
    final stale = _loadList().difference(_scanSeams()).toList()..sort();
    expect(
      stale,
      isEmpty,
      reason: 'Remove these entries from $_listPath:\n${stale.join('\n')}',
    );
  });
}
