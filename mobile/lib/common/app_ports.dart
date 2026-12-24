import 'dart:ui' show Brightness, Color;

import 'package:fl_clash/common/provider_reader.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter/widgets.dart' show BuildContext;

abstract interface class WindowPort {
  Future<WindowProps?> captureNormalGeometry(WindowProps current);

  /// Returns the opacity the sidebar keeps its own color at over the backdrop
  /// now drawn behind the content, or null when none is drawn.
  Future<double?> setBlur({
    required bool enabled,
    required Brightness brightness,
    required Color tint,
  });

  Future<void> show();

  Future<void> hide();

  Future<void> toggle();

  Future<void> close();

  void forceExit();
}

abstract interface class TrayPort {
  bool get listsGroups;

  Future<void> shutdown();

  Future<void> update({
    required TrayState trayState,
    required Traffic traffic,
    required ProviderReader read,
  });
}

abstract interface class NavigationPort {
  List<NavigationItem> getItems({
    bool openLogs,
    bool hasProxies,
    bool capturing,
    bool trafficStatistics,
  });

  Future<void> editProfile(BuildContext context, Profile profile);
}

typedef LogPort = void Function(Log log);

WindowPort? windowPort;
TrayPort? trayPort;
NavigationPort? navigationPort;
LogPort? logPort;
