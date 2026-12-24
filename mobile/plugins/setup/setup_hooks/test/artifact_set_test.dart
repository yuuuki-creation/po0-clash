import 'dart:convert';
import 'dart:io';

import 'package:path/path.dart' as p;
import 'package:setup_hooks/src/artifact_set.dart';
import 'package:setup_hooks/src/error.dart';
import 'package:test/test.dart';

void main() {
  late Directory root;
  late String dir;

  const coreSha256 =
      '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';

  setUp(() {
    root = Directory.systemTemp.createTempSync('setup_artifact_set_');
    root = Directory(root.resolveSymbolicLinksSync());
    dir = p.join(root.path, 'libclash', 'linux-x64');
  });

  tearDown(() => root.deleteSync(recursive: true));

  String source(String name, String content, {bool executable = false}) {
    final file = File(p.join(root.path, 'sources', content, name))
      ..createSync(recursive: true)
      ..writeAsStringSync(content);
    if (executable && !Platform.isWindows) {
      Process.runSync('chmod', ['755', file.path]);
    }
    return file.path;
  }

  String setDir() =>
      p.join(dir, File(p.join(dir, currentName)).readAsLinesSync().single);

  /// What an installer copies: each file the manifest of the set `current`
  /// names lists, failing on a missing one.
  Map<String, String> installed() {
    final set = setDir();
    final manifest =
        jsonDecode(File(p.join(set, manifestName)).readAsStringSync()) as Map;
    return {
      for (final name in (manifest['files'] as List).cast<String>())
        name: File(p.join(set, name)).readAsStringSync(),
    };
  }

  Map<String, String> set(String version) => {
    'Po0ClashCore': source('Po0ClashCore', 'core-$version', executable: true),
    'libconcord_tsnet.so': source('libconcord_tsnet.so', 'library-$version'),
  };

  test('installers copy what the manifest of the current set lists', () async {
    final published = await publishSet(dir, set('a'), coreSha256: coreSha256);

    expect(setDir(), published);
    expect(installed(), {
      'Po0ClashCore': 'core-a',
      'libconcord_tsnet.so': 'library-a',
      manifestName: allOf(
        contains('"coreSha256":"$coreSha256"'),
        contains(
          '"files":["Po0ClashCore","libconcord_tsnet.so","$manifestName"]',
        ),
      ),
    });
    if (!Platform.isWindows) {
      final mode = File(p.join(published, 'Po0ClashCore')).statSync().mode;
      expect(mode & 0x49, 0x49);
    }
  });

  test('without a Helper the manifest lists the set but not itself', () async {
    await publishSet(dir, set('a'));

    expect(installed(), {
      'Po0ClashCore': 'core-a',
      'libconcord_tsnet.so': 'library-a',
    });
  });

  test(
    'a publish that fails after one file keeps the last whole set',
    () async {
      await publishSet(dir, set('a'));

      // The second name's directory does not exist in a new set, so its copy
      // fails after the Core's.
      await expectLater(
        publishSet(dir, {
          'Po0ClashCore': source('Po0ClashCore', 'core-b'),
          'missing/libconcord_tsnet.so': source('lib', 'library-b'),
        }),
        throwsA(isA<FileSystemException>()),
      );

      expect(installed(), {
        'Po0ClashCore': 'core-a',
        'libconcord_tsnet.so': 'library-a',
      });

      await publishSet(dir, set('b'));
      expect(installed()['Po0ClashCore'], 'core-b');
    },
  );

  test('a new set leaves the sets published before it', () async {
    final old = await publishSet(dir, set('a'));

    final published = await publishSet(dir, set('b'));

    expect(published, isNot(old));
    expect(installed()['Po0ClashCore'], 'core-b');
    expect(File(p.join(old, 'Po0ClashCore')).readAsStringSync(), 'core-a');
  });

  test('an unchanged set writes nothing', () async {
    final published = await publishSet(dir, set('a'));
    final old = DateTime(2000);
    final current = File(p.join(dir, currentName))..setLastModifiedSync(old);
    final core = File(p.join(published, 'Po0ClashCore'))
      ..setLastModifiedSync(old);

    expect(await publishSet(dir, set('a')), published);
    expect(current.lastModifiedSync(), old);
    expect(core.lastModifiedSync(), old);
  });

  test('going back to an earlier set reuses it', () async {
    final first = await publishSet(dir, set('a'));
    await publishSet(dir, set('b'));

    expect(await publishSet(dir, set('a')), first);
    expect(installed()['Po0ClashCore'], 'core-a');
  });

  group('a set that no longer holds what it was published with fails', () {
    final damages = <String, void Function(String set)>{
      'a member removed': (set) =>
          File(p.join(set, 'libconcord_tsnet.so')).deleteSync(),
      'a member with other bytes': (set) =>
          File(p.join(set, 'libconcord_tsnet.so')).writeAsStringSync('other'),
      'the manifest removed': (set) =>
          File(p.join(set, manifestName)).deleteSync(),
      if (!Platform.isWindows)
        'the Core without its execute bit': (set) =>
            Process.runSync('chmod', ['644', p.join(set, 'Po0ClashCore')]),
    };
    for (final MapEntry(key: damage, value: apply) in damages.entries) {
      test(damage, () async {
        final published = await publishSet(dir, set('a'));
        apply(published);

        await expectLater(
          publishSet(dir, set('a')),
          throwsA(isA<BuildException>()),
        );
      });
    }
  });

  test('a target leaves the other targets\' sets alone', () async {
    final arm = p.join(root.path, 'libclash', 'linux-arm64');
    final x64 = await publishSet(dir, set('a'));

    await publishSet(arm, set('b'));

    expect(setDir(), x64);
    expect(installed()['Po0ClashCore'], 'core-a');
  });

  test('refuses an invalid Core SHA256', () {
    expect(
      publishSet(dir, set('a'), coreSha256: 'bad'),
      throwsA(isA<BuildException>()),
    );
  });
}
