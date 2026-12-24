import 'dart:io';

import 'package:test/test.dart';

import 'sources.dart';

final _passwordInputType = RegExp(
  r'\benableSuggestions:(?!\s*true\b)|\bTextInputType\.visiblePassword\b',
);

const _secretFields = {
  'lib/features/form/form_row.dart',
  'lib/views/profiles/custom/custom_proxy_pem_field.dart',
};

void main() {
  test('only secret fields ask Android for a password keyboard', () {
    final offenders = <String>[];

    for (final entity in sourceEntities()) {
      if (entity is! File ||
          !entity.path.endsWith('.dart') ||
          entity.path.contains('/generated/') ||
          _secretFields.contains(entity.path)) {
        continue;
      }
      final lines = entity.readAsLinesSync();
      for (var i = 0; i < lines.length; i++) {
        if (_passwordInputType.hasMatch(lines[i])) {
          offenders.add(
            '${entity.path}:${i + 1} — ${lines[i].trim()} makes Android input '
            'methods treat the field as a password, with no clipboard or '
            'Chinese input; keep autocorrect: false alone.',
          );
        }
      }
    }

    expect(offenders, isEmpty, reason: offenders.join('\n'));
  });
}
