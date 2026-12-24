import 'dart:io';

import 'package:setup_hooks/src/build_cache.dart';
import 'package:setup_hooks/src/fingerprint.dart';
import 'package:test/test.dart';

void main() {
  late Directory temporaryDirectory;
  late BuildCache cache;
  late File output;
  late int buildCount;

  setUp(() {
    temporaryDirectory = Directory.systemTemp.createTempSync(
      'setup_build_cache_test_',
    );
    cache = BuildCache(rootDir: temporaryDirectory.path);
    output = File('${temporaryDirectory.path}/output/core');
    buildCount = 0;
  });

  tearDown(() {
    temporaryDirectory.deleteSync(recursive: true);
  });

  Future<List<String>> runBuild({
    String fingerprint = 'fingerprint-a',
    Duration delay = Duration.zero,
  }) {
    return cache.run(
      key: 'macos-arm64-core',
      fingerprint: () async => Fingerprint(fingerprint),
      primaryOutput: output.path,
      build: () async {
        buildCount++;
        if (delay > Duration.zero) await Future<void>.delayed(delay);
        output
          ..createSync(recursive: true)
          ..writeAsStringSync('core-$buildCount');
      },
    );
  }

  test('skips build when fingerprint and outputs are unchanged', () async {
    await runBuild();
    await runBuild();

    expect(buildCount, 1);
  });

  test('rebuilds when fingerprint changes', () async {
    await runBuild();
    await runBuild(fingerprint: 'fingerprint-b');

    expect(buildCount, 2);
  });

  test('rebuilds when an output is missing or modified', () async {
    await runBuild();
    output.deleteSync();
    await runBuild();
    expect(buildCount, 2);

    output.writeAsStringSync('externally modified output');
    await runBuild();
    expect(buildCount, 3);
  });

  test('does not write a successful record after a failed build', () async {
    final failingBuild = cache.run(
      key: 'macos-arm64-core',
      fingerprint: () async => const Fingerprint('fingerprint-a'),
      primaryOutput: output.path,
      build: () async {
        buildCount++;
        throw StateError('build failed');
      },
    );

    await expectLater(failingBuild, throwsStateError);
    await runBuild();
    expect(buildCount, 2);
  });

  test('the target lock serializes checks, so only one rebuilds', () async {
    Future<void> locked() => cache.locked(
      'macos',
      () => runBuild(delay: const Duration(milliseconds: 50)),
    );
    await Future.wait([locked(), locked()]);

    expect(buildCount, 1);
  });
}
