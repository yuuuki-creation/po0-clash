import 'dart:typed_data';

import 'package:fl_clash/core/api/connection_book.dart';
import 'package:fl_clash/models/models.dart';

/// A book that, once [feed] is set, lists what it returns on each read.
class FedConnectionBook extends ConnectionBook {
  List<TrackerInfo> Function()? feed;

  @override
  ({List<TrackerInfo> trackers, Int64List details}) read() {
    final feed = this.feed;
    if (feed == null) {
      return super.read();
    }
    final trackers = feed();
    return (
      trackers: trackers,
      details: Int64List.fromList([
        for (final tracker in trackers) trackerDetailHash(tracker),
      ]),
    );
  }
}
