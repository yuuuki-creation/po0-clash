import 'package:drift/native.dart';
import 'package:fl_clash/database/database.dart' as db;
import 'package:flutter_test/flutter_test.dart';

/// Replaces [db.database] with an in-memory instance for the current test and
/// restores the previous handle and closes it during teardown.
db.Database useTestDatabase() {
  final previous = db.database;
  final testDatabase = db.Database(NativeDatabase.memory());
  db.database = testDatabase;
  addTearDown(() async {
    db.database = previous;
    await testDatabase.close();
  });
  return testDatabase;
}
