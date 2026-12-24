import 'package:fl_clash/common/common.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  tearDown(() => loadAppLocalizations(const Locale('en')));

  test('a Developer build names itself in the window title', () {
    for (final locale in const [Locale('en'), Locale('zh')]) {
      loadAppLocalizations(locale);
      expect(appTitle(developerBuild: true), '$appName Developer');
    }
  });

  test('any other build keeps the plain app name', () {
    expect(appTitle(developerBuild: false), appName);
  });
}
