import 'dart:io';

import 'package:fl_clash/providers/app_data.dart';
import 'package:fl_clash/plugins/service.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:path/path.dart';
import 'package:path_provider/path_provider.dart';

import '../test/helpers/app_paths.dart';
import '../test/helpers/preferences.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  late Directory home;
  late Directory spool;

  setUpAll(() async {
    home = Directory.systemTemp.createTempSync('flclash-app-data-');
    await useAppPaths(home);
    final support = await getApplicationSupportDirectory();
    spool = Directory(join(support.parent.path, 'no_backup', 'usage-spool'));
    expect(await Service().init(), isEmpty);
  });

  tearDownAll(() {
    if (home.existsSync()) home.deleteSync(recursive: true);
  });

  test('clearing the data removes the traffic statistics the service kept, so '
      'that a reopen has nothing to import', () async {
    await mockPreferences();
    spool.createSync(recursive: true);
    File(join(spool.path, '1796556672021.json')).writeAsStringSync(
      '{"id":1796556672021,"entries":[{"slot":1796556600000,"app":"a",'
      '"domain":"example.com","host":"a.example.com","node":"HK",'
      '"direct":false,"up":40,"down":2}]}',
    );
    expect(await Service().listUsage(), ['1796556672021.json']);

    await clearAppData();

    expect(await Service().listUsage(), isEmpty);
    expect(spool.existsSync(), isFalse);
  });
}
