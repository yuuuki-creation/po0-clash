import 'dart:typed_data';

import 'package:fl_clash/core/api/connection_book.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/views/connection/connection_poller.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/fed_connection_book.dart';
import '../helpers/test_profiles.dart';

class _Book extends ConnectionBook {
  var trackers = <TrackerInfo>[];

  @override
  ({List<TrackerInfo> trackers, Int64List details}) read() => (
    trackers: trackers,
    details: Int64List.fromList([for (final _ in trackers) 7]),
  );
}

void main() {
  testWidgets('a poll goes on from the speeds the log took from the polls '
      'before it', (tester) async {
    final book = FedConnectionBook();
    final container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        connectionBookProvider.overrideWithValue(book),
        coreStatusProvider.overrideWithBuild((_, _) => CoreStatus.connected),
      ],
    );
    addTearDown(container.dispose);
    container.listen(requestsProvider, (_, _) {});
    late WidgetRef ref;
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: Consumer(
          builder: (_, widgetRef, _) {
            ref = widgetRef;
            return const SizedBox();
          },
        ),
      ),
    );
    final now = DateTime.now();
    TrackerInfo connection(int download) => TrackerInfo(
      id: 1,
      download: download,
      start: now.subtract(const Duration(minutes: 1)),
      metadata: const Metadata(host: 'example.com'),
      chains: const [],
      rule: 'MATCH',
      rulePayload: '',
    );
    final notifier = container.read(requestsProvider.notifier)
      ..value = ConnectionLog(10);
    for (final (ago, download) in [(2, 0), (1, 4000)]) {
      final open = connection(download);
      notifier.poll(
        [open],
        Int64List.fromList([trackerDetailHash(open)]),
        now.subtract(Duration(seconds: ago)),
      );
    }
    expect(container.read(requestsProvider).rankSpeedOf(1), 2000);

    book.feed = () => [connection(4000)];
    pollConnections(ref);

    expect(container.read(requestsProvider).rankSpeedOf(1), 1000);
  });

  testWidgets('a poll of the book takes the details hashes the book kept', (
    tester,
  ) async {
    final book = _Book();
    final container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        connectionBookProvider.overrideWithValue(book),
        coreStatusProvider.overrideWithBuild((_, _) => CoreStatus.connected),
      ],
    );
    addTearDown(container.dispose);
    container.listen(requestsProvider, (_, _) {});
    late WidgetRef ref;
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: Consumer(
          builder: (_, widgetRef, _) {
            ref = widgetRef;
            return const SizedBox();
          },
        ),
      ),
    );
    container.read(requestsProvider.notifier).value = ConnectionLog(10);
    TrackerInfo connection(String host) => TrackerInfo(
      id: 1,
      start: DateTime.now(),
      metadata: Metadata(host: host),
      chains: const [],
      rule: 'MATCH',
      rulePayload: '',
    );
    for (final host in ['kept.test', 'moved.test']) {
      book.trackers = [connection(host)];
      pollConnections(ref);
    }

    expect(container.read(requestsProvider)[1]?.metadata.host, 'kept.test');
  });
}
