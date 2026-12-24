import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:path/path.dart';

import '../helpers/app_paths.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late Directory home;
  late Set<String> files;

  setUpAll(() async {
    home = Directory.systemTemp.createTempSync('flclash-backup-rules-');
    await useAppPaths(home);
    final name = basename(await appPath.usageDatabasePath);
    files = {name, '$name-wal', '$name-shm', '$name-journal'};
  });

  tearDownAll(() {
    if (home.existsSync()) home.deleteSync(recursive: true);
  });

  String read(String path) =>
      File(join('android/app/src/main', path)).readAsStringSync();

  Set<String> excluded(String xml, String section) {
    final block = RegExp('<$section>(.*?)</$section>', dotAll: true);
    final scope = block.firstMatch(xml)?.group(1) ?? '';
    return RegExp(
      r'<exclude domain="file" path="([^"]+)"',
    ).allMatches(scope).map((match) => match.group(1)!).toSet();
  }

  test('the traffic statistics stay out of every Android backup', () {
    final manifest = read('AndroidManifest.xml');
    expect(manifest, contains('android:fullBackupContent="@xml/backup_rules"'));
    expect(
      manifest,
      contains('android:dataExtractionRules="@xml/data_extraction_rules"'),
    );

    expect(
      excluded(read('res/xml/backup_rules.xml'), 'full-backup-content'),
      files,
    );
    final extraction = read('res/xml/data_extraction_rules.xml');
    expect(excluded(extraction, 'cloud-backup'), files);
    expect(excluded(extraction, 'device-transfer'), files);
  });
}
