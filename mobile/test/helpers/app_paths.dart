import 'dart:io';

import 'package:fl_clash/common/path.dart';

/// Resolves every directory [appPath] hands out to [root], the system
/// temporary directory to [temp] when given.
Future<void> useAppPaths(Directory root, {Directory? temp}) {
  Future<Directory> resolve() async => root;
  Future<Directory> resolveTemp() async => temp ?? root;
  AppPath.supportDirectory = resolve;
  AppPath.temporaryDirectory = resolveTemp;
  AppPath.cacheDirectory = resolve;
  AppPath.downloadDirectory = resolve;
  return appPath.rebind();
}
