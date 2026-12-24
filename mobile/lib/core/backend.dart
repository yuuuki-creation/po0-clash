import 'dart:async';

import 'api/core_api.dart';
import 'desktop/model.dart';

abstract class CoreBackend {
  CoreApi get api;

  Stream<String> get crashes => const Stream.empty();

  /// The newest lifecycle revision issued so far.
  int get lifecycleRevision;

  /// The desktop session the Core runs in, null on Android or while none runs.
  DesktopCoreSession? get session => null;

  /// Whether config writes are bound to [session]: with none, there is no
  /// Core to write to.
  bool get bindsSessions => false;

  /// Asked at each desktop launch: what, if anything, it needs the Helper for.
  Object? Function() helperDemand = _none;

  static Object? _none() => null;

  Future<CoreLifecycleResult> start();

  Future<CoreLifecycleResult> restart();

  Future<CoreLifecycleResult> close();
}
