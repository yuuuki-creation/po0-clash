import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/views/connection/requests.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';

enum DashboardFeed {
  connections,
  requests,
  dns;

  String get label => switch (this) {
    connections => currentAppLocalizations.liveConnections,
    requests => currentAppLocalizations.recentRequests,
    dns => PageLabel.dns.label,
  };
}

void openDashboardFeed(BuildContext context, DashboardFeed feed) {
  showSnapSheet(
    context,
    builder: (_, controller) => NestedPagedSheet(
      builder: (_) => RequestsView(
        scrollController: controller,
        entry: switch (feed) {
          DashboardFeed.connections => RequestsEntry.activeConnections,
          DashboardFeed.requests => RequestsEntry.recentConnections,
          DashboardFeed.dns => RequestsEntry.dns,
        },
      ),
    ),
  );
}
