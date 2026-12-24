import 'package:fl_clash/providers/usage.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('a label is shown trimmed', () {
    expect(usableLabel('Mail'), 'Mail');
    expect(usableLabel('  Mail  '), 'Mail');
  });

  test('a label with nothing to show is no label, so the package name '
      'stands', () {
    expect(usableLabel(''), isNull);
    expect(usableLabel(' \u3000\n'), isNull);
    expect(usableLabel(null), isNull);
  });
}
