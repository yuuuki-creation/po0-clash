import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:yaml/yaml.dart';

List<int> _parts(String version) =>
    version.split('.').map(int.parse).toList(growable: false);

int _compare(String a, String b) {
  final left = _parts(a);
  final right = _parts(b);
  for (var i = 0; i < left.length && i < right.length; i++) {
    if (left[i] != right[i]) {
      return left[i].compareTo(right[i]);
    }
  }
  return left.length.compareTo(right.length);
}

void main() {
  test('release builds pin a Flutter that survives a theme change in the '
      'background on Android, draws Linux windows in place and AOT-compiles '
      'the app', () {
    final workflow =
        loadYaml(File('.github/workflows/build.yaml').readAsStringSync())
            as YamlMap;
    final pinned = (workflow['env'] as YamlMap)['FLUTTER_VERSION'] as String;

    expect(
      _compare(pinned, '3.50.3'),
      greaterThanOrEqualTo(0),
      reason:
          'Before 3.50.3, toImageSync on Impeller OpenGLES can crash an '
          'Android app returning to the foreground (flutter/flutter#197137), '
          'Flutter 3.50.0 shifts the Linux window content by half its size '
          'on drivers without glBlitFramebuffer, all NVIDIA ones included '
          '(flutter/flutter#195885, fixed in 3.50.1), and Dart 3.14.0 in '
          '3.50.0 and 3.50.1 stops AOT compilation of '
          'SetupConfigApplier.apply with linearscan.cc "unreachable code" '
          '(fixed by Dart 3.14.2 in 3.50.2)',
    );
  });
}
