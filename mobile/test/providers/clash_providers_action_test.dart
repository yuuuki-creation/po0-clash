import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/database/database.dart' as db;
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/core.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:riverpod/riverpod.dart';

import '../helpers/app_paths.dart';
import '../helpers/core_mocks.dart';
import '../helpers/database.dart';
import '../helpers/test_profiles.dart';

class _RecordingSetupAction extends SetupAction {
  final forced = <bool>[];

  int get applies => forced.length;

  @override
  void applyProfileDebounce({bool silence = false, bool force = false}) {
    forced.add(force);
  }
}

/// Only a change the current custom profile can see is worth a reapply.
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  const profileId = 1;
  const standardProfileId = 2;
  const otherCustomId = 4;
  const rules = ClashProvider(
    id: 11,
    label: 'Ad block',
    behavior: RuleProviderBehavior.domain,
    format: RuleProviderFormat.text,
  );

  late Directory home;
  late db.Database testDatabase;
  late ProviderContainer container;
  late _RecordingSetupAction setup;
  late RuleSetInfo inspected;
  late Exception? inspectError;
  late Completer<void>? inspectGate;
  late Completer<void> inspecting;
  late List<({String name, String url})> inspects;
  late List<String> reloads;
  late Exception? reloadError;

  setUpAll(() async {
    home = Directory.systemTemp.createTempSync('flclash-providers-action-');
    await useAppPaths(home);
  });

  tearDownAll(() {
    if (home.existsSync()) home.deleteSync(recursive: true);
  });

  setUp(() async {
    testDatabase = useTestDatabase();
    setup = _RecordingSetupAction();
    const profile = Profile(
      id: profileId,
      label: 'Custom',
      type: ProfileType.custom,
      autoUpdateDuration: Duration.zero,
    );
    const standardProfile = Profile(
      id: standardProfileId,
      label: 'Standard',
      autoUpdateDuration: Duration.zero,
    );
    const otherCustom = Profile(
      id: otherCustomId,
      label: 'Other custom',
      type: ProfileType.custom,
      autoUpdateDuration: Duration.zero,
    );
    for (final item in [profile, standardProfile, otherCustom]) {
      await testDatabase.profiles.put(item.toCompanion());
    }
    inspected = (
      behavior: RuleProviderBehavior.domain,
      format: RuleProviderFormat.text,
    );
    inspectError = null;
    inspectGate = null;
    inspecting = Completer();
    inspects = [];
    reloads = [];
    reloadError = null;
    final cacheRoot = Directory(await appPath.providerCacheRootPath);
    if (cacheRoot.existsSync()) cacheRoot.deleteSync(recursive: true);
    final mocks = coreMocks();
    when(() => mocks.api.updateProvider(any())).thenAnswer((invocation) async {
      reloads.add(invocation.positionalArguments.single as String);
      if (reloadError case final error?) throw error;
    });
    when(
      () => mocks.api.inspectRuleSet(any(), url: any(named: 'url')),
    ).thenAnswer((invocation) async {
      final name = invocation.positionalArguments.single as String;
      final url = invocation.namedArguments[#url] as String? ?? '';
      if (!inspecting.isCompleted) inspecting.complete();
      await inspectGate?.future;
      inspects.add((name: name, url: url));
      if (inspectError case final error?) throw error;
      if (url.isNotEmpty) {
        File(await appPath.getProviderCachePath(name))
          ..createSync(recursive: true)
          ..writeAsStringSync('downloaded');
      }
      return RuleSetInfoDto(
        behavior: inspected.behavior.name,
        format: inspected.format.name,
      );
    });
    container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(
          () => TestProfiles([profile, standardProfile, otherCustom]),
        ),
        setupActionProvider.overrideWith(() => setup),
        coreHandlerProvider.overrideWithValue(mocks.controller),
      ],
    );
    addTearDown(container.dispose);
    container.listen(currentProfileProvider, (_, _) {});
    container.read(currentProfileIdProvider.notifier).value = profileId;
    container.listen(clashProvidersProvider, (_, _) {});
    await pumpEventQueue();
  });

  ClashProvidersAction action() =>
      container.read(clashProvidersActionProvider.notifier);

  Future<void> useIn(int owner, String name, {required int id}) async {
    await testDatabase.proxyGroups.put(
      ProxyGroup(
        id: id,
        name: 'Auto',
        type: GroupType.URLTest,
        use: [name],
        order: 'a',
      ).toCompanion(owner),
    );
  }

  Future<void> ruleSetIn(int owner, String name, {required int id}) async {
    await testDatabase.rulesDao.putRule(
      Rule(
        id: id,
        ruleAction: RuleAction.RULE_SET,
        ruleProvider: name,
        ruleTarget: 'DIRECT',
        order: 'a',
      ),
      profileId: owner,
    );
  }

  Future<String?> ruleSetOf(int owner) async =>
      (await testDatabase.rulesDao.queryProfileRules(owner).get())
          .single
          .ruleProvider;

  test('a rule set a rule references reapplies', () async {
    await ruleSetIn(profileId, 'Ad block', id: 30);

    await action().putProvider(rules);
    await pumpEventQueue();

    expect(setup.forced, [false]);
  });

  test('new content for a used rule set forces a reapply', () async {
    await ruleSetIn(profileId, 'Ad block', id: 30);

    await action().putProvider(rules, content: 'payload: []'.codeUnits);
    await pumpEventQueue();

    expect(setup.forced, [true]);
  });

  test('renaming a used rule set reapplies under its old name', () async {
    await ruleSetIn(profileId, 'Ad block', id: 30);

    await action().putProvider(
      rules.copyWith(label: 'Renamed'),
      previous: rules,
    );
    await pumpEventQueue();

    expect(setup.applies, 1);
  });

  test('a rule set a rule still references is deleted', () async {
    await ruleSetIn(profileId, 'Ad block', id: 30);
    await testDatabase.clashProvidersDao.putAll([rules.toCompanion()]);
    await pumpEventQueue();

    action().delProvider(rules);
    await pumpEventQueue();

    expect(await testDatabase.clashProvidersDao.query().get(), isEmpty);
    expect(setup.applies, 0);
  });

  test('a rule set names every custom profile whose rules use it', () async {
    await ruleSetIn(profileId, 'Ad block', id: 30);
    await ruleSetIn(standardProfileId, 'Ad block', id: 31);
    await ruleSetIn(otherCustomId, 'Ad block', id: 32);

    expect((await action().profilesUsing(rules)).map((profile) => profile.id), [
      profileId,
      otherCustomId,
    ]);
  });

  test('a rule set only a custom profile\'s DNS names is in use, and its '
      'changes reapply', () async {
    container
        .read(profilesProvider.notifier)
        .updateProfile(
          profileId,
          (profile) => profile.copyWith(
            overrides: const ProfileOverrides(
              dns: Dns(nameserverPolicy: {'rule-set:Ad block': '223.5.5.5'}),
              dnsOverrideKeys: {DnsOverrideKey.nameserverPolicy},
            ),
          ),
        );

    expect((await action().profilesUsing(rules)).map((profile) => profile.id), [
      profileId,
    ]);
    await action().putProvider(rules);
    await pumpEventQueue();
    expect(setup.forced, [false]);
  });

  test('renaming a rule set renames it in every custom profile', () async {
    await ruleSetIn(profileId, 'Ad block', id: 30);
    await ruleSetIn(otherCustomId, 'Ad block', id: 31);
    await ruleSetIn(standardProfileId, 'Ad block', id: 32);
    container
        .read(profilesProvider.notifier)
        .updateProfile(
          otherCustomId,
          (profile) => profile.copyWith(
            overrides: const ProfileOverrides(
              sniffer: Sniffer(forceDomain: ['rule-set:Ad block']),
              snifferOverrideKeys: {SnifferOverrideKey.forceDomain},
            ),
          ),
        );
    await testDatabase.clashProvidersDao.putAll([rules.toCompanion()]);
    await pumpEventQueue();

    await action().putProvider(
      rules.copyWith(label: 'Renamed'),
      previous: rules,
    );
    await pumpEventQueue();

    expect(await ruleSetOf(profileId), 'Renamed');
    expect(await ruleSetOf(otherCustomId), 'Renamed');
    expect(await ruleSetOf(standardProfileId), 'Ad block');
    expect(
      container
          .read(profilesProvider)
          .getProfile(otherCustomId)!
          .overrides
          .sniffer
          .forceDomain,
      ['rule-set:Renamed'],
    );
  });

  group('what a delete names', () {
    ProfilesAction profiles() =>
        container.read(profilesActionProvider.notifier);

    Future<void> targetIn(int owner, String target, {required int id}) =>
        testDatabase.rulesDao.putRule(
          Rule(id: id, content: 'x', ruleTarget: target, order: 'a'),
          profileId: owner,
        );

    test('a local proxy is used by the custom profiles naming it where no '
        'group of theirs takes the name', () async {
      await targetIn(profileId, 'HK', id: 30);
      await targetIn(standardProfileId, 'HK', id: 31);
      await targetIn(otherCustomId, 'HK', id: 32);
      await testDatabase.proxyGroups.put(
        const ProxyGroup(
          id: 40,
          name: 'HK',
          type: GroupType.Selector,
          proxies: ['DIRECT'],
        ).toCompanion(otherCustomId),
      );

      expect(
        (await profiles().proxyUsers({'HK'})).map((profile) => profile.id),
        [profileId],
      );
      expect(await profiles().proxyUsers({'US'}), isEmpty);
    });

    test('a group is in use while the rest of its profile names it', () async {
      Future<void> group(int id, String name, List<String> proxies) =>
          testDatabase.proxyGroups.put(
            ProxyGroup(
              id: id,
              name: name,
              type: GroupType.Selector,
              proxies: proxies,
            ).toCompanion(profileId),
          );
      await group(40, 'Auto', ['DIRECT']);
      await group(41, 'Parent', ['Auto']);
      await group(42, 'Ruled', ['DIRECT']);
      await targetIn(profileId, 'Ruled', id: 30);

      expect(await profiles().groupsInUse(profileId, {40}), {'Auto'});
      expect(await profiles().groupsInUse(profileId, {40, 41}), isEmpty);
      expect(await profiles().groupsInUse(profileId, {42}), {'Ruled'});
      expect(await profiles().groupsInUse(otherCustomId, {40}), isEmpty);
    });
  });

  test('a rule set no rule references does not reapply', () async {
    await action().putProvider(rules);
    await pumpEventQueue();

    expect(setup.applies, 0);
  });

  test('a subscription profile never reapplies for a provider', () async {
    await ruleSetIn(standardProfileId, 'Ad block', id: 30);
    container.read(currentProfileIdProvider.notifier).value = standardProfileId;

    await action().putProvider(rules);
    await pumpEventQueue();

    expect(setup.applies, 0);
  });

  test('a rename follows the custom profiles and leaves a standard extension '
      'naming its own set', () async {
    await testDatabase.clashProvidersDao.putAll([rules.toCompanion()]);
    await ruleSetIn(profileId, 'Ad block', id: 30);
    await ruleSetIn(standardProfileId, 'Ad block', id: 31);
    await pumpEventQueue();

    final saved = await action().putProvider(
      rules.copyWith(label: 'Renamed "rules"'),
      previous: rules,
    );
    await pumpEventQueue();

    expect(saved.label, 'Renamed "rules"');
    expect(await ruleSetOf(profileId), 'Renamed "rules"');
    expect(await ruleSetOf(standardProfileId), 'Ad block');
  });

  Future<ClashProvider> stored(int id) async =>
      (await testDatabase.clashProvidersDao.query().get()).singleWhere(
        (provider) => provider.id == id,
      );

  Future<String?> read(Future<String> path) async {
    final file = File(await path);
    return file.existsSync() ? file.readAsStringSync() : null;
  }

  test('saved content takes the behavior and format the Core reads', () async {
    inspected = (
      behavior: RuleProviderBehavior.ipcidr,
      format: RuleProviderFormat.yaml,
    );
    const local = ClashProvider(id: 40, label: 'Local');

    await action().putProvider(local, content: 'IP-CIDR,10.0.0.0/8'.codeUnits);
    await pumpEventQueue();

    expect(inspects.single, (name: '${local.fileName}.new', url: ''));
    final saved = await stored(local.id);
    expect(saved.behavior, RuleProviderBehavior.ipcidr);
    expect(saved.format, RuleProviderFormat.yaml);
    expect(await read(saved.path), 'IP-CIDR,10.0.0.0/8');
    final staged = await appPath.getProviderCachePath('${local.fileName}.new');
    expect(File(staged).existsSync(), isFalse);
  });

  test('content the Core rejects leaves the saved set as it was', () async {
    await ruleSetIn(profileId, 'Ad block', id: 30);
    File(await rules.path)
      ..createSync(recursive: true)
      ..writeAsStringSync('example.com');
    inspectError = const CoreMethodException(
      code: 'rule_set_invalid',
      message: 'invalid',
    );

    await expectLater(
      action().putProvider(rules, content: '<html></html>'.codeUnits),
      throwsA(isA<CoreMethodException>()),
    );
    await pumpEventQueue();

    expect(await read(rules.path), 'example.com');
    expect(await testDatabase.clashProvidersDao.query().get(), isEmpty);
    expect(setup.applies, 0);
    final staged = await appPath.getProviderCachePath('${rules.fileName}.new');
    expect(File(staged).existsSync(), isFalse);
  });

  test('a new remote set downloads, and a rename alone does not', () async {
    const remote = ClashProvider(
      id: 41,
      label: 'Remote',
      url: 'https://example.com/r.list',
    );
    await ruleSetIn(profileId, 'Remote', id: 30);

    await action().putProvider(remote);
    await pumpEventQueue();

    expect(inspects.single, (name: remote.fileName, url: remote.url));
    expect(setup.forced, [true]);
    final saved = await stored(remote.id);
    expect(saved.behavior, RuleProviderBehavior.domain);
    expect(await read(saved.path), 'downloaded');

    await action().putProvider(
      saved.copyWith(label: 'Renamed'),
      previous: saved,
    );
    await pumpEventQueue();

    expect(inspects, hasLength(1));
    expect(setup.forced, [true, false]);
  });

  group('a deleted remote set', () {
    const remote = ClashProvider(
      id: 42,
      label: 'Gone',
      url: 'https://a.test/r',
    );

    test('stays deleted when auto update reaches its snapshot', () async {
      final first = remote.copyWith(
        id: 41,
        label: 'First',
        url: 'https://b.test/r',
      );
      await testDatabase.clashProvidersDao.putAll([
        first.toCompanion(),
        remote.toCompanion(),
      ]);
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      inspectGate = Completer();
      final updating = container
          .read(resourcesActionProvider.notifier)
          .autoUpdate();
      await inspecting.future;
      action().delProvider(remote);
      await pumpEventQueue();
      expect(await testDatabase.clashProvidersDao.query().get(), [first]);
      inspectGate!.complete();
      await updating;
      await pumpEventQueue();

      expect(
        (await testDatabase.clashProvidersDao.query().get()).single.id,
        first.id,
      );
      expect(File(await remote.path).existsSync(), isFalse);
    });

    for (final method in ['syncRemote', 'prepare']) {
      test('stays deleted when $method receives its snapshot', () async {
        await testDatabase.clashProvidersDao.putAll([remote.toCompanion()]);
        await pumpEventQueue();
        action().delProvider(remote);
        await pumpEventQueue();
        expect(await testDatabase.clashProvidersDao.query().get(), isEmpty);

        if (method == 'syncRemote') {
          await action().syncRemote(remote);
        } else {
          await action().prepare(remote);
        }

        expect(await testDatabase.clashProvidersDao.query().get(), isEmpty);
        expect(File(await remote.path).existsSync(), isFalse);
      });
    }
  });

  test('a rejected remote import reload logs the rule set and error', () async {
    const url = 'https://example.com/r.list';
    const label = 'https://user:pass@a.test/r?token=private-value';
    reloadError = const CoreMethodException(
      code: 'not_found',
      message: 'private-message',
      details: 'private-detail',
    );
    container
      ..listen(customProxiesProvider, (_, _) {})
      ..listen(proxyGroupsProvider(profileId), (_, _) {})
      ..listen(profileRulesProvider(profileId), (_, _) {})
      ..listen(proxyDialersProvider(profileId), (_, _) {});
    await pumpEventQueue();
    final logs = <String>[];
    final previous = debugPrint;
    addTearDown(() => debugPrint = previous);
    debugPrint = (message, {wrapWidth}) => logs.add(message ?? '');
    final profiles = container.read(profilesActionProvider.notifier);
    final config = await profiles.readCustomImport(
      profileId,
      utf8.encode('''
rule-providers:
  "$label": {type: http, url: $url}
rules:
  - "RULE-SET,$label,REJECT"
'''),
    );
    await profiles.importCustomProfile(profileId, config);
    await pumpEventQueue();

    expect(inspects.single.url, url);
    expect(reloads, [label]);
    expect(setup.forced, [true]);
    expect(logs, contains('[APP] reload $label failed: $reloadError'));
  });

  test('an inline import is applied without a reload, the Core never having '
      'had the set', () async {
    container
      ..listen(customProxiesProvider, (_, _) {})
      ..listen(proxyGroupsProvider(profileId), (_, _) {})
      ..listen(profileRulesProvider(profileId), (_, _) {})
      ..listen(proxyDialersProvider(profileId), (_, _) {});
    await pumpEventQueue();
    final profiles = container.read(profilesActionProvider.notifier);
    final config = await profiles.readCustomImport(
      profileId,
      utf8.encode('''
rule-providers:
  Local: {type: inline, payload: [example.com]}
rules:
  - RULE-SET,Local,REJECT
'''),
    );
    await profiles.importCustomProfile(profileId, config);
    await pumpEventQueue();

    expect(inspects.single.url, '');
    expect(reloads, isEmpty);
    expect(setup.forced, [true]);
  });

  group('a refreshed remote set', () {
    const remote = ClashProvider(
      id: 41,
      label: 'Remote',
      url: 'https://example.com/r.list',
    );
    late ClashProvider saved;

    setUp(() async {
      await ruleSetIn(profileId, 'Remote', id: 30);
      await action().putProvider(remote);
      await pumpEventQueue();
      saved = await stored(remote.id);
      setup.forced.clear();
    });

    Future<void> refresh() async {
      await action().refreshProvider(saved);
      await pumpEventQueue();
    }

    test('is read again in place', () async {
      await refresh();

      expect(reloads, ['Remote']);
      expect(setup.applies, 0);
    });

    test('is read again in place when its type changes', () async {
      inspected = (
        behavior: RuleProviderBehavior.classical,
        format: RuleProviderFormat.text,
      );

      await refresh();

      expect(reloads, ['Remote']);
      expect(setup.applies, 0);
      expect(
        (await stored(remote.id)).behavior,
        RuleProviderBehavior.classical,
      );
    });

    test('reapplies when the Core does not run it', () async {
      reloadError = const CoreMethodException(
        code: 'not_found',
        message: 'Remote',
      );

      await refresh();

      expect(reloads, ['Remote']);
      expect(setup.forced, [true]);
    });

    test('is left alone when the current profile does not use it', () async {
      container.read(currentProfileIdProvider.notifier).value = otherCustomId;

      await refresh();

      expect(reloads, isEmpty);
      expect(setup.applies, 0);
    });
  });

  group('a set changed while it downloads', () {
    const remote = ClashProvider(
      id: 41,
      label: 'Remote',
      url: 'https://example.com/r.list',
    );
    late ClashProvider saved;
    late Future<void> updating;

    setUp(() async {
      await ruleSetIn(profileId, 'Remote', id: 30);
      await action().putProvider(remote);
      await pumpEventQueue();
      saved = await stored(remote.id);
      inspectGate = Completer();
      updating = action().refreshProvider(saved);
      await pumpEventQueue();
    });

    Future<void> download() async {
      inspectGate!.complete();
      await updating;
      await pumpEventQueue();
    }

    test('stays deleted, its cache too', () async {
      action().delProvider(saved);
      await pumpEventQueue();

      await download();

      expect(await testDatabase.clashProvidersDao.query().get(), isEmpty);
      expect(File(await saved.path).existsSync(), isFalse);
      expect(setup.forced, [true]);
    });

    test('keeps its new name', () async {
      container
          .read(clashProvidersProvider.notifier)
          .put(saved.copyWith(label: 'Renamed'));
      await pumpEventQueue();

      await download();

      expect((await stored(remote.id)).label, 'Renamed');
      expect(await ruleSetOf(profileId), 'Renamed');
    });

    test('drops the download of the url it no longer has', () async {
      final moved = saved.copyWith(url: 'https://example.com/moved.list');
      container.read(clashProvidersProvider.notifier).put(moved);
      await pumpEventQueue();

      await download();

      expect((await stored(remote.id)).url, moved.url);
      expect(File(await saved.path).existsSync(), isFalse);
    });
  });

  test('prepare keeps a source and drops the mrs beside it', () async {
    File(await rules.path)
      ..createSync(recursive: true)
      ..writeAsStringSync('example.com');
    File(await rules.legacyCompiledPath).writeAsStringSync('old mrs');

    expect(await action().prepare(rules), rules);

    expect(inspects, isEmpty);
    expect(await read(rules.path), 'example.com');
    expect(File(await rules.legacyCompiledPath).existsSync(), isFalse);
  });

  test('prepare goes on when the old mrs cannot be removed', () async {
    final named = rules.copyWith(
      label: 'https://user:pass@a.test/r?token=private-value',
    );
    File(await named.path)
      ..createSync(recursive: true)
      ..writeAsStringSync('example.com');
    File(await named.legacyCompiledPath).writeAsStringSync('old mrs');
    final cache = File(await named.path).parent.path;
    Process.runSync('chmod', ['555', cache]);
    addTearDown(() => Process.runSync('chmod', ['755', cache]));

    final logs = <String>[];
    final previous = debugPrint;
    addTearDown(() => debugPrint = previous);
    debugPrint = (message, {wrapWidth}) => logs.add(message ?? '');

    expect(await action().prepare(named), named);
    expect(File(await named.legacyCompiledPath).existsSync(), isTrue);
    expect(logs.join(), contains('drop old mrs of ${named.label}:'));
    expect(logs.join(), contains(await named.legacyCompiledPath));
  }, skip: Platform.isWindows);

  test('prepare downloads a remote set whose source is gone', () async {
    const remote = ClashProvider(
      id: 42,
      label: 'Remote',
      url: 'https://r.test',
    );
    await testDatabase.clashProvidersDao.putAll([remote.toCompanion()]);
    inspected = (
      behavior: RuleProviderBehavior.ipcidr,
      format: RuleProviderFormat.text,
    );

    final prepared = await action().prepare(remote);

    expect(inspects.single, (name: remote.fileName, url: remote.url));
    expect(prepared.behavior, RuleProviderBehavior.ipcidr);
    expect((await stored(remote.id)).behavior, RuleProviderBehavior.ipcidr);
    expect(await read(remote.path), 'downloaded');

    expect(await action().prepare(prepared), prepared);
    expect(inspects, hasLength(1));
  });

  test('prepare leaves a set the Core cannot download to the Core', () async {
    inspectError = const CoreMethodException(code: 'rejected', message: '');
    const remote = ClashProvider(
      id: 42,
      label: 'Remote',
      url: 'https://r.test',
    );

    expect(await action().prepare(remote), remote);
    expect(await action().prepare(rules), rules);
    expect(inspects.single.url, remote.url);
  });

  test('a remote sync keeps the type the Core found', () async {
    const remote = ClashProvider(
      id: 43,
      label: 'Remote',
      url: 'https://example.com/r.list',
      behavior: RuleProviderBehavior.domain,
      format: RuleProviderFormat.text,
    );
    await testDatabase.clashProvidersDao.putAll([remote.toCompanion()]);
    await ruleSetIn(profileId, 'Remote', id: 30);
    inspected = (
      behavior: RuleProviderBehavior.classical,
      format: RuleProviderFormat.text,
    );

    await action().syncRemote(remote);
    await pumpEventQueue();

    expect(setup.applies, 0);
    expect((await stored(remote.id)).behavior, RuleProviderBehavior.classical);
  });

  test('only an app-level remote set is found by the file it loads', () async {
    const remote = ClashProvider(
      id: 44,
      label: 'Remote',
      url: 'https://example.com/r.list',
      behavior: RuleProviderBehavior.domain,
      format: RuleProviderFormat.text,
    );
    await testDatabase.clashProvidersDao.putAll([
      remote.toCompanion(),
      rules.toCompanion(),
    ]);

    Future<ExternalProvider> loaded(
      Future<String> path, {
      String type = 'Rule',
      String vehicleType = 'File',
    }) async => ExternalProvider(
      name: 'Remote',
      type: type,
      path: await path,
      count: 1,
      vehicleType: vehicleType,
      updateAt: DateTime(2026),
    );

    expect(await action().remoteProviderOf(await loaded(remote.path)), remote);
    expect(
      await action().remoteProviderOf(await loaded(remote.legacyCompiledPath)),
      isNull,
    );
    expect(await action().remoteProviderOf(await loaded(rules.path)), isNull);
    expect(
      await action().remoteProviderOf(
        await loaded(remote.path, vehicleType: 'HTTP'),
      ),
      isNull,
    );
  });

  group('a profile as a provider', () {
    const home = Profile(
      id: 3,
      label: 'Home',
      autoUpdateDuration: Duration.zero,
    );

    setUp(() async {
      container.read(profilesProvider.notifier).put(home);
      await useIn(profileId, 'Home', id: 20);
      await useIn(otherCustomId, 'Home', id: 21);
    });

    ProfilesAction profiles() =>
        container.read(profilesActionProvider.notifier);

    test('is used by the custom profiles its label reaches', () async {
      expect(
        (await profiles().providerUsers(home)).map((profile) => profile.id),
        [profileId, otherCustomId],
      );
    });

    test('a custom profile is never one, even under a label in use', () async {
      final custom = container
          .read(profilesProvider)
          .singleWhere((profile) => profile.id == profileId);
      await useIn(otherCustomId, custom.realLabel, id: 22);

      expect(await profiles().providerUsers(custom), isEmpty);
    });

    test('forces a reapply of the profile whose groups use it', () async {
      await action().applyIfReferenced(ProviderKind.proxy, {
        'Home',
      }, force: true);
      await action().applyIfReferenced(ProviderKind.proxy, {
        'Elsewhere',
      }, force: true);

      expect(setup.forced, [true]);
    });

    test(
      'a group taking in every provider or proxy reapplies only on the named',
      () async {
        await testDatabase.proxyGroups.put(
          const ProxyGroup(
            id: 23,
            name: 'All',
            type: GroupType.Selector,
            includeAllProxies: true,
            includeAllProviders: true,
            order: 'b',
          ).toCompanion(profileId),
        );

        await action().applyIfReferenced(ProviderKind.proxy, {
          'Elsewhere',
        }, force: true);
        await action().applyIfProxiesNamed({'Unnamed'});
        await action().applyIfReferenced(ProviderKind.proxy, {
          'Home',
        }, force: true);

        expect(setup.forced, [true]);
      },
    );
  });
}
