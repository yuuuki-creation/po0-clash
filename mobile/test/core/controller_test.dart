import 'dart:async';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/api/core_api.dart';
import 'package:fl_clash/core/api/dto.dart';
import 'package:fl_clash/core/api/errors.dart';
import 'package:fl_clash/core/api/mapping.dart';
import 'package:fl_clash/core/api/model_api.dart';
import 'package:fl_clash/core/controller.dart';
import 'package:fl_clash/core/desktop/model.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter/foundation.dart' show debugPrint;
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:path/path.dart' show isWithin;

import '../helpers/app_paths.dart';
import '../helpers/core_mocks.dart';

const _options = CoreOptions(testUrl: 'http://x.com');
const _host = HostSettings(
  externalController: '',
  secret: '',
  externalControllerCors: ControllerCorsArg(
    allowOrigins: [],
    allowPrivateNetwork: false,
  ),
  hostCredential: '',
);

const _applied = CoreLifecycleResult(
  revision: 1,
  outcome: CoreLifecycleOutcome.applied,
);

const _shareLinks = 'vmess://abc';
const _unreadable = 'cannot unmarshal a non-mapping node into config.RawConfig';
const _missingGroup = 'proxies: []\nrules:\n  - MATCH,Proxies\n';

/// Answers the check of a file as the Core does, refusing only
/// text that is no config. Returns what each call saw.
List<({String path, String text})> _stubConfigChecks(MockCoreApi api) {
  final checked = <({String path, String text})>[];
  String read(Invocation call) {
    final path = (call.positionalArguments.single as Recipe).source;
    final text = File(path).readAsStringSync();
    checked.add((path: path, text: text));
    return text;
  }

  when(() => api.checkFile()).thenAnswer((call) async {
    if (read(call) == _shareLinks) {
      throw const CoreMethodException(code: 'rejected', message: _unreadable);
    }
    return const ProfilePreview();
  });
  return checked;
}

const _profile = ComposeProfile(Recipe(source: '/p.yaml'));

void main() {
  late CoreMocks mocks;
  late CoreController controller;
  late MockCoreApi api;

  setUpAll(() {
    registerFallbackValue(const ConfigPatch());
    registerFallbackValue(const ComposeProfile(Recipe(source: '/')));
    registerFallbackValue(const Recipe(source: '/'));
    registerFallbackValue(const CoreOptionsArg(testUrl: ''));
    registerFallbackValue(<JsonMap>[]);
    registerFallbackValue(_host);
  });

  setUp(() {
    mocks = coreMocks();
    controller = mocks.controller;
    api = mocks.api;
  });

  group('lifecycle methods', () {
    test('start, restart, and close delegate to the backend', () async {
      final backend = mocks.backend;
      when(backend.start).thenAnswer((_) async => _applied);
      when(backend.restart).thenAnswer((_) async => _applied);
      when(backend.close).thenAnswer((_) async => _applied);

      expect(await controller.start(), same(_applied));
      expect(await controller.restart(), same(_applied));
      expect(await controller.close(), same(_applied));

      verify(backend.start).called(1);
      verify(backend.restart).called(1);
      verify(backend.close).called(1);
    });

    test('crashes come from the backend', () {
      final crashes = StreamController<String>.broadcast();
      addTearDown(crashes.close);
      when(() => mocks.backend.crashes).thenAnswer((_) => crashes.stream);

      expectLater(controller.crashes, emits('core done'));
      crashes.add('core done');
    });
  });

  group('init', () {
    late Directory home;

    setUp(() async {
      home = Directory.systemTemp.createTempSync('controller_init_test');
      await useAppPaths(home);
      for (final name in [MMDB, GEOSITE]) {
        File('${home.path}/$name').writeAsStringSync('geo');
      }
    });

    tearDown(() => home.deleteSync(recursive: true));

    test('hands the home directory and SDK level to the Core', () async {
      when(
        () => api.init(
          home: any(named: 'home'),
          sdkInt: any(named: 'sdkInt'),
        ),
      ).thenAnswer((_) async {});

      await controller.init(34);

      verify(() => api.init(home: home.path, sdkInt: 34)).called(1);
    });

    test('surfaces what the Core refuses', () async {
      when(
        () => api.init(
          home: any(named: 'home'),
          sdkInt: any(named: 'sdkInt'),
        ),
      ).thenThrow(const CoreMethodException(code: 'busy', message: 'busy'));

      await expectLater(
        controller.init(34),
        throwsA(isA<CoreMethodException>()),
      );
    });
  });

  group('config methods', () {
    late Directory dir;
    late List<({String path, String text})> checked;

    setUp(() {
      dir = Directory.systemTemp.createTempSync('validate_config_test');
      checked = _stubConfigChecks(api);
    });

    tearDown(() => dir.deleteSync(recursive: true));

    String written(String text) {
      final path = '${dir.path}/profile.yaml';
      File(path).writeAsStringSync(text);
      return path;
    }

    test('validateConfig reports what the Core cannot read', () async {
      final path = written(_shareLinks);

      expect(await controller.validateConfig(path), _unreadable);
    });

    test('validateConfig is null for a config the Core reads', () async {
      final path = written('proxies: []');

      expect(await controller.validateConfig(path), isNull);
    });

    test('validateConfig leaves whether the config applies to the apply, '
        'which runs after the scripts and overrides', () async {
      final path = written(_missingGroup);

      expect(await controller.validateConfig(path), isNull);
    });

    test('validateConfig passes on the error of a Core that cannot answer', () {
      const unavailable = CoreMethodException(
        code: 'core_unavailable',
        message: 'Core is not connected',
      );
      when(() => api.checkFile()).thenThrow(unavailable);

      return expectLater(
        controller.validateConfig(written('proxies: []')),
        throwsA(same(unavailable)),
      );
    });

    group('validateProfile', () {
      late String path;

      setUp(() => path = '${dir.path}/profile.yaml');

      test('decrypts an age-encrypted config in place', () async {
        File(
          path,
        ).writeAsStringSync('-----BEGIN AGE ENCRYPTED FILE-----\nYWdl\n');
        when(
          () => api.decryptConfig(path, 'AGE-SECRET-KEY-1A'),
        ).thenAnswer((_) async => const TextOutput(text: 'proxies: []'));

        expect(
          await controller.validateProfile(path, 'AGE-SECRET-KEY-1A'),
          isNull,
        );
        expect(File(path).readAsStringSync(), 'proxies: []');
      });

      test('asks for a key an encrypted config lacks', () async {
        File(
          path,
        ).writeAsStringSync('-----BEGIN AGE ENCRYPTED FILE-----\nYWdl\n');

        await expectLater(
          controller.validateProfile(path),
          throwsA(isA<AgeSecretKeyRequiredException>()),
        );
        verifyNever(() => api.decryptConfig(any(), any()));
      });

      test('leaves a plain config as it is', () async {
        File(path).writeAsStringSync('proxies: []');

        expect(
          await controller.validateProfile(path, 'AGE-SECRET-KEY-1A'),
          isNull,
        );
        verifyNever(() => api.decryptConfig(any(), any()));
        verifyNever(() => api.convertSubscription(any()));
        expect(File(path).readAsStringSync(), 'proxies: []');
      });

      test('takes a subscription whose rules name a group only its script '
          'adds', () async {
        File(path).writeAsStringSync(_missingGroup);
        when(
          () => api.convertSubscription(path),
        ).thenAnswer((_) async => const []);

        expect(await controller.validateProfile(path), isNull);
        expect(File(path).readAsStringSync(), _missingGroup);
      });

      group('a config the Core cannot read', () {
        setUp(() {
          File(path).writeAsStringSync(_shareLinks);
          when(() => api.convertSubscription(path)).thenAnswer(
            (_) async => [
              {'name': 'a', 'type': 'ss'},
            ],
          );
        });

        test('is rewritten from the share links it holds, and the rewrite is '
            'what is checked again', () async {
          expect(await controller.validateProfile(path), isNull);

          final text = File(path).readAsStringSync();
          expect(text, contains('proxies'));
          expect(text, contains('name: "a"'));
          expect(checked.map((check) => check.text), [_shareLinks, text]);
        });

        test('keeps its first issue when it holds no proxies', () async {
          when(
            () => api.convertSubscription(path),
          ).thenAnswer((_) async => const []);

          expect(await controller.validateProfile(path), _unreadable);
          expect(File(path).readAsStringSync(), _shareLinks);
        });

        test('keeps its first issue when conversion fails', () async {
          when(() => api.convertSubscription(path)).thenThrow(
            const CoreMethodException(code: 'rejected', message: 'no'),
          );

          expect(await controller.validateProfile(path), _unreadable);
          expect(File(path).readAsStringSync(), _shareLinks);
        });
      });
    });

    test('validateConfigWithData validates a temporary copy', () async {
      final home = Directory.systemTemp.createTempSync('validate_data_test');
      addTearDown(() => home.deleteSync(recursive: true));
      await useAppPaths(home);

      expect(
        await controller.validateConfigWithData(_shareLinks.codeUnits),
        _unreadable,
      );
      expect(checked.single.text, _shareLinks);
      expect(File(checked.single.path).existsSync(), isFalse);
    });

    test('validateConfigWithData keeps its copy inside the home directory, '
        'which is all an elevated Core may read', () async {
      final home = Directory.systemTemp.createTempSync('validate_home_test');
      final system = Directory.systemTemp.createTempSync('validate_temp_test');
      addTearDown(() {
        home.deleteSync(recursive: true);
        system.deleteSync(recursive: true);
      });
      await useAppPaths(home, temp: system);

      await controller.validateConfigWithData('a: 1'.codeUnits);

      expect(isWithin(home.path, checked.single.path), isTrue);
    });

    test('updateConfig hands the patch to the Core', () async {
      const patch = ConfigPatch(mixedPort: 7890, allowLan: true);
      when(() => api.patchConfig(any())).thenAnswer((_) async => 1);

      await controller.updateConfig(patch);

      verify(() => api.patchConfig(patch)).called(1);
    });

    group('setupConfig', () {
      void stubApply() {
        when(
          () => api.applyConfig(
            profile: any(named: 'profile'),
            selection: any(named: 'selection'),
            options: any(named: 'options'),
            host: any(named: 'host'),
            tailscaleInbound: any(named: 'tailscaleInbound'),
          ),
        ).thenAnswer((_) async => const ConfigApplyResult());
      }

      test('applies the recipe with the selection', () async {
        stubApply();
        const recipe = Recipe(
          source: '/p.yaml',
          patch: [
            PatchEntry.replace(['mode'], 'global'),
          ],
        );
        await controller.setupConfig(
          profile: const ComposeProfile(recipe),
          selection: const {'G': 'P'},
          options: _options,
          host: _host,
          tailscaleInbound: const TailscaleInbound(tcp: [22], udp: [53]),
        );

        verify(
          () => api.applyConfig(
            profile: any(
              named: 'profile',
              that: isA<ComposeProfile>().having(
                (profile) => profile.recipe,
                'recipe',
                recipe,
              ),
            ),
            selection: {'G': 'P'},
            host: _host,
            tailscaleInbound: {
              'tcp': [22],
              'udp': [53],
            },
            options: any(
              named: 'options',
              that: isA<CoreOptionsArg>().having(
                (options) => options.testUrl,
                'testUrl',
                'http://x.com',
              ),
            ),
          ),
        ).called(1);
      });

      test('hands the host settings on with the apply', () async {
        stubApply();
        const host = HostSettings(
          externalController: '127.0.0.1:9090',
          secret: 's',
          externalControllerCors: ControllerCorsArg(
            allowOrigins: [],
            allowPrivateNetwork: false,
          ),
          hostCredential: 'h:s',
        );

        await controller.setupConfig(
          profile: _profile,
          selection: const {},
          options: _options,
          host: host,
          tailscaleInbound: const TailscaleInbound(),
        );

        verify(
          () => api.applyConfig(
            profile: _profile,
            selection: const {},
            options: any(named: 'options'),
            host: host,
            tailscaleInbound: any(named: 'tailscaleInbound'),
          ),
        ).called(1);
      });

      test(
        'hands a profile the app could not build on as the fallback',
        () async {
          stubApply();

          await controller.setupConfig(
            profile: const FallbackProfile('the script failed'),
            selection: const {},
            options: _options,
            host: _host,
            tailscaleInbound: const TailscaleInbound(),
          );

          verify(
            () => api.applyConfig(
              profile: any(
                named: 'profile',
                that: isA<FallbackProfile>().having(
                  (profile) => profile.reason,
                  'reason',
                  'the script failed',
                ),
              ),
              selection: const {},
              options: any(named: 'options'),
              host: any(named: 'host'),
              tailscaleInbound: any(named: 'tailscaleInbound'),
            ),
          ).called(1);
        },
      );

      test('waits for asynchronous preload', () async {
        final preloadCompleter = Completer<void>();
        final events = <String>[];
        when(
          () => api.applyConfig(
            profile: any(named: 'profile'),
            selection: any(named: 'selection'),
            options: any(named: 'options'),
            host: any(named: 'host'),
            tailscaleInbound: any(named: 'tailscaleInbound'),
          ),
        ).thenAnswer((_) {
          events.add('setup');
          return Future.value(const ConfigApplyResult());
        });
        final setupFuture = controller.setupConfig(
          profile: _profile,
          selection: const {},
          options: _options,
          host: _host,
          tailscaleInbound: const TailscaleInbound(),
          preloadInvoke: () async {
            events.add('preload');
            await preloadCompleter.future;
          },
        );
        var completed = false;
        unawaited(setupFuture.then((_) => completed = true));
        await Future<void>.delayed(Duration.zero);

        expect(events, ['setup', 'preload']);
        expect(completed, isFalse);

        preloadCompleter.complete();
        await setupFuture;
        expect(completed, isTrue);
      });

      test('surfaces what the Core refuses', () async {
        when(
          () => api.applyConfig(
            profile: any(named: 'profile'),
            selection: any(named: 'selection'),
            options: any(named: 'options'),
            host: any(named: 'host'),
            tailscaleInbound: any(named: 'tailscaleInbound'),
          ),
        ).thenThrow(const CoreMethodException(code: 'rejected', message: 'x'));

        await expectLater(
          controller.setupConfig(
            profile: _profile,
            selection: const {},
            options: _options,
            host: _host,
            tailscaleInbound: const TailscaleInbound(),
          ),
          throwsA(isA<CoreMethodException>()),
        );
      });

      test(
        'surfaces the apply error directly when preload is present',
        () async {
          when(
            () => api.applyConfig(
              profile: any(named: 'profile'),
              selection: any(named: 'selection'),
              options: any(named: 'options'),
              host: any(named: 'host'),
              tailscaleInbound: any(named: 'tailscaleInbound'),
            ),
          ).thenAnswer(
            (_) async => throw const CoreMethodException(
              code: 'rejected',
              message: 'bad',
            ),
          );
          await expectLater(
            controller.setupConfig(
              profile: _profile,
              selection: const {},
              options: _options,
              host: _host,
              tailscaleInbound: const TailscaleInbound(),
              preloadInvoke: () async {},
            ),
            throwsA(
              isA<CoreMethodException>().having(
                (e) => e.message,
                'message',
                'bad',
              ),
            ),
          );
        },
      );

      test(
        'prefers the apply error when both apply and preload fail and logs the preload failure',
        () async {
          final logs = <String>[];
          final print = debugPrint;
          debugPrint = (message, {wrapWidth}) => logs.add(message ?? '');
          addTearDown(() => debugPrint = print);
          when(
            () => api.applyConfig(
              profile: any(named: 'profile'),
              selection: any(named: 'selection'),
              options: any(named: 'options'),
              host: any(named: 'host'),
              tailscaleInbound: any(named: 'tailscaleInbound'),
            ),
          ).thenAnswer(
            (_) async => throw const CoreMethodException(
              code: 'rejected',
              message: 'apply failed',
            ),
          );
          await expectLater(
            controller.setupConfig(
              profile: _profile,
              selection: const {},
              options: _options,
              host: _host,
              tailscaleInbound: const TailscaleInbound(),
              preloadInvoke: () async => throw StateError('preload failed'),
            ),
            throwsA(
              isA<CoreMethodException>().having(
                (e) => e.message,
                'message',
                'apply failed',
              ),
            ),
          );
          expect(
            logs,
            contains(
              '[APP] preload failed alongside config apply: Bad state: preload failed',
            ),
          );
        },
      );

      test('answers the preload error when the apply succeeds', () async {
        stubApply();
        final applied = await controller.setupConfig(
          profile: _profile,
          selection: const {},
          options: _options,
          host: _host,
          tailscaleInbound: const TailscaleInbound(),
          preloadInvoke: () async => throw StateError('preload failed'),
        );

        expect(
          applied.preloadFailure?.$1,
          isA<StateError>().having(
            (e) => e.message,
            'message',
            'preload failed',
          ),
        );
      });
    });
  });

  group('lists the Core is not asked for when empty', () {
    test('validateProxies', () async {
      expect(await controller.validateProxies(const []), isEmpty);
      verifyNever(() => api.validateProxies(any()));
    });

    test('validateFilters', () async {
      expect(await controller.validateFilters(const []), isEmpty);
      verifyNever(() => api.validateFilters(any()));
    });

    test('encodeShareLinks', () async {
      expect(await controller.encodeShareLinks(const []), isEmpty);
      verifyNever(() => api.encodeLinks(any()));
    });

    test('decodeShareLinks', () async {
      expect(await controller.decodeShareLinks(const []), isEmpty);
      verifyNever(() => api.decodeLinks(any()));
    });
  });

  group('lists the Core is asked for', () {
    test('validateProxies returns the issues by index', () async {
      final proxies = [
        {'name': 'a'},
      ];
      when(
        () => api.validateProxies(proxies),
      ).thenAnswer((_) async => {0: 'missing type'});

      expect(await controller.validateProxies(proxies), {0: 'missing type'});
    });

    test('validateFilters returns the issues by index', () async {
      when(
        () => api.validateFilters(['(']),
      ).thenAnswer((_) async => {0: 'bad regex'});

      expect(await controller.validateFilters(['(']), {0: 'bad regex'});
    });

    test('encodeShareLinks returns the links', () async {
      final proxies = [
        {'name': 'a'},
      ];
      when(() => api.encodeLinks(proxies)).thenAnswer((_) async => ['ss://a']);

      expect(await controller.encodeShareLinks(proxies), ['ss://a']);
    });

    test('decodeShareLinks returns the proxies of each line', () async {
      when(() => api.decodeLinks(['ss://a'])).thenAnswer(
        (_) async => [
          [
            {'name': 'a'},
          ],
        ],
      );

      expect(await controller.decodeShareLinks(['ss://a']), [
        [
          {'name': 'a'},
        ],
      ]);
    });
  });

  group('profile queries', () {
    late Directory home;

    setUp(() async {
      home = Directory.systemTemp.createTempSync('controller_profile_test');
      await useAppPaths(home);
    });

    tearDown(() => home.deleteSync(recursive: true));

    Future<String> profilePath(int id) => appPath.getProfilePath('$id');

    test('previewProfile asks the Core what a recipe makes', () async {
      final recipe = Recipe(source: await profilePath(7));
      when(
        () => api.previewProfile(recipe, document: true),
      ).thenAnswer((_) async => const ProfilePreview(document: 'mode: rule'));

      final preview = await controller.previewProfile(recipe, document: true);

      expect(preview.document, 'mode: rule');
    });
  });

  group('model views of the API', () {
    test('getExternalProviders maps the providers', () async {
      when(() => api.providers()).thenAnswer(
        (_) async => const [
          ProviderInfo(
            name: 'provider1',
            type: ProviderKindDto.proxy,
            vehicleType: 'HTTP',
            count: 5,
            path: 'p.yaml',
          ),
        ],
      );

      final result = await api.getExternalProviders();

      expect(result.length, 1);
      expect(result.first.name, 'provider1');
      expect(result.first.type, 'Proxy');
      expect(result.first.count, 5);
    });

    test('getExternalProviders handles an empty list', () async {
      when(() => api.providers()).thenAnswer((_) async => const []);

      expect(await api.getExternalProviders(), isEmpty);
    });

    test('getExternalProvider returns null when missing', () async {
      when(() => api.provider(any())).thenAnswer((_) async => null);

      expect(await api.getExternalProvider('test'), isNull);
    });

    test('getMemoryStats reads the resident size', () async {
      when(
        () => api.stats(),
      ).thenAnswer((_) async => const CoreStats(rss: 2048));

      expect((await api.getMemoryStats()).rss, 2048);
    });

    test('a delay result is read as a delay', () {
      final delay = delayOf(
        const DelayResult(name: 'P1', url: 'test.com', value: 100),
      );

      expect(delay.name, 'P1');
      expect(delay.value, 100);
    });
  });
}
