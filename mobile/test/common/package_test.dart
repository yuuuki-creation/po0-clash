import 'package:fl_clash/common/package.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:package_info_plus/package_info_plus.dart';

void main() {
  for (final name in ['clash', 'fl_clash']) {
    test('the User-Agent leads with FlClash on a build named $name', () {
      final info = PackageInfo(
        appName: name,
        packageName: 'test',
        version: '1.2.3',
        buildNumber: '1',
      );
      expect(info.ua, startsWith('FlClash/v1.2.3 clash-verge Platform/'));
    });
  }
}
