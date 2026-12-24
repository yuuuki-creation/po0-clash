import 'dart:io';

import 'package:test/test.dart';

import 'sources.dart';

void main() {
  test('section containers own the opening gap', () {
    final legacy = RegExp(r'\b(?:sectionsTopPadding|atTop)\b');
    expect([
      for (final file in sourceEntities(uiSourceRoots).whereType<File>())
        if (file.path.endsWith('.dart') &&
            legacy.hasMatch(file.readAsStringSync()))
          file.path,
    ], isEmpty);
  });
}
