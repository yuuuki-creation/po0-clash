import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/ip_quality.dart';
import 'package:fl_clash/core/service_probe.dart'
    show directOutbound, routedOutbound;
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/features/ip_quality/labels.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/ip_quality.dart';
import 'package:fl_clash/providers/outbound_ip.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/providers/routed_probe.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/dashboard/layout.dart';
import 'package:fl_clash/views/dashboard/widgets/card.dart';
import 'package:fl_clash/views/dashboard/widgets/exit_flag_globe.dart';
import 'package:fl_clash/views/dashboard/widgets/status_card.dart';
import 'package:fl_clash/views/dashboard/widgets/su_access_glow.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'dart:async';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_svg/flutter_svg.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart';
import 'package:vector_graphics/vector_graphics_compat.dart'
    show RenderingStrategy;

import '../../helpers/core_mocks.dart';
import '../../helpers/glyph_finders.dart';
import '../../helpers/test_app.dart';
import 'package:prism_ui/prism_ui.dart';
import '../../helpers/host_scaffold.dart';

const _ip = '203.0.113.9';

const _profile = Profile(id: 1, autoUpdateDuration: Duration.zero);

const _clean = IpSourceReport(
  source: IpQualitySource.ipLocate,
  vpn: false,
  proxy: false,
  tor: false,
  abuser: false,
);

const _residential = IpQuality(
  ip: _ip,
  type: IpType.residential,
  reports: [_clean],
  organization: 'Example Broadband',
  asn: 64500,
);

class _RecordingSetupAction extends SetupAction {
  final requests = <bool>[];

  @override
  Future<bool> setRunning(bool running, {bool initialize = false}) {
    requests.add(running);
    ref.read(runTimeProvider.notifier).value = running ? 1 : null;
    return Future.value(true);
  }
}

class _HeldFlags extends CachingAssetBundle {
  var release = Completer<void>();

  @override
  Future<ByteData> load(String key) async {
    if (key.startsWith('packages/circle_flags/')) await release.future;
    return rootBundle.load(key);
  }
}

class _SphereFlags extends CachingAssetBundle {
  var release = Completer<void>()..complete();
  String? missing;
  var loads = 0;

  @override
  Future<ByteData> load(String key) => rootBundle.load(key);

  @override
  Future<String> loadString(String key, {bool cache = true}) async {
    loads++;
    await release.future;
    if (key.endsWith('/$missing.svg')) throw FlutterError('no asset $key');
    return rootBundle.loadString(key, cache: false);
  }
}

class _Ips extends OutboundIpProbe {
  _Ips([
    this._entry = const ProbeEntry(
      phase: ProbePhase.fresh,
      value: IpInfo(ip: _ip, countryCode: 'GB'),
    ),
  ]);

  final ProbeEntry<IpInfo> _entry;

  @override
  RoutedProbeState<String, IpInfo> build() =>
      RoutedProbeState({routedOutbound: _entry});

  @override
  void watch(String target) {}

  @override
  void unwatch(String target) {}

  void search() => state = const RoutedProbeState({
    routedOutbound: ProbeEntry(phase: ProbePhase.probing),
  });

  void recheck() => state = const RoutedProbeState({
    routedOutbound: ProbeEntry(
      phase: ProbePhase.probing,
      value: IpInfo(ip: _ip, countryCode: 'GB'),
    ),
  });

  void moveTo(String countryCode) => state = RoutedProbeState({
    routedOutbound: ProbeEntry(
      phase: ProbePhase.fresh,
      value: IpInfo(ip: _ip, countryCode: countryCode),
    ),
  });
}

OutboundIp _address({int coreEpoch = 1}) => OutboundIp(
  url: 'https://www.cloudflare.com/cdn-cgi/trace',
  body: 'ip=$_ip\nloc=GB\n',
  delay: 0,
  chains: const [],
  stamp: RouteStampDto(epoch: coreEpoch, version: 1),
);

const _timedOut = OutboundIp(
  url: '',
  body: '',
  delay: 0,
  chains: [],
  error: 'timeout',
  stamp: RouteStampDto(epoch: 1, version: 1),
);

When<Future<OutboundIp>> _whenProbed(MockCoreApi api) => when(
  () => api.outboundIp(
    any(),
    any(),
    timeout: any(named: 'timeout'),
    guard: any(named: 'guard'),
  ),
);

void _verifyProbed(MockCoreApi api, {required int times}) => verify(
  () => api.outboundIp(
    any(),
    any(),
    timeout: any(named: 'timeout'),
    guard: any(named: 'guard'),
  ),
).called(times);

Widget _card({
  DashboardDensity density = DashboardDensity.standard,
  double? width,
}) => HostScaffold(
  body: Align(
    alignment: Alignment.topLeft,
    child: SizedBox(
      width: width ?? (density.isDesktop ? 600 : 380),
      height: density.isDesktop ? 208 : null,
      child: DashboardDensityScope(
        density: density,
        scale: 1,
        child: const StatusCard(),
      ),
    ),
  ),
);

Widget _app(
  Future<IpQuality> Function(Ref ref, String ip) quality, {
  DashboardDensity density = DashboardDensity.standard,
  bool root = false,
  String countryCode = 'GB',
  double? width,
  Locale locale = const Locale('en'),
}) {
  return TestApp(
    locale: locale,
    overrides: [
      profilesProvider.overrideWithValue(const [_profile]),
      suspendProvider.overrideWithValue(false),
      rootAccessProvider.overrideWith((_) async => root),
      outboundIpProbeProvider.overrideWithBuild(
        (_, _) => RoutedProbeState({
          routedOutbound: ProbeEntry(
            phase: ProbePhase.fresh,
            value: IpInfo(ip: _ip, countryCode: countryCode),
          ),
        }),
      ),
      ipQualityProvider.overrideWith(quality),
    ],
    child: _card(density: density, width: width),
  );
}

Widget _probingApp(
  CoreController core, {
  Future<IpQuality> Function(Ref ref, String ip)? quality,
}) {
  return TestApp(
    locale: const Locale('en'),
    overrides: [
      profilesProvider.overrideWithValue(const [_profile]),
      routeTrackerProvider.overrideWithBuild(
        (ref, _) => RouteState(
          coreEpoch: 1,
          routeVersion: 1,
          hostEpoch: 1,
          proxied: ref.watch(isStartProvider),
          synced: true,
          live: true,
        ),
      ),
      coreHandlerProvider.overrideWithValue(core),
      ipQualityProvider.overrideWith(quality ?? (_, _) async => _residential),
    ],
    child: _card(),
  );
}

void _useTallView(WidgetTester tester) {
  tester.view.physicalSize = const Size(1000, 1600);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

Finder _badge() => find.descendant(
  of: find.byTooltip('Retry'),
  matching: find.byWidgetPredicate((widget) => widget is PressRegion),
);

Finder _flag(String code) => find.byWidgetPredicate(
  (widget) => widget is SvgPicture && widget.semanticsLabel == code,
);

Finder _flags() =>
    find.descendant(of: _badge(), matching: find.byType(SvgPicture));

double _flagOpacity(WidgetTester tester, String code) => tester
    .widget<FadeTransition>(
      find
          .ancestor(of: _flag(code), matching: find.byType(FadeTransition))
          .first,
    )
    .opacity
    .value;

Finder _globe() => find.byWidgetPredicate(
  (widget) => widget is CustomPaint && widget.painter is FlagGlobePainter,
);

double _turned(WidgetTester tester) =>
    (tester.widget<CustomPaint>(_globe()).painter! as FlagGlobePainter)
        .progress
        .value;

Finder _checkingRing() =>
    find.descendant(of: _badge(), matching: find.byType(ActivityIndicator));

Finder _badgeSkeleton() =>
    find.descendant(of: _badge(), matching: find.byType(SkeletonPill));

Finder _markShadow() => find.descendant(
  of: _badge(),
  matching: find.byWidgetPredicate(
    (widget) => switch (widget) {
      DecoratedBox(decoration: ShapeDecoration(shadows: _?)) => true,
      _ => false,
    },
  ),
);

double _rootGlow(WidgetTester tester) {
  final paint = tester.widget<CustomPaint>(
    find
        .ancestor(
          of: find.byType(DashboardCard),
          matching: find.byType(CustomPaint),
        )
        .first,
  );
  return (paint.painter! as dynamic).opacity as double;
}

double _ringOpacity(WidgetTester tester) => tester
    .widget<FadeTransition>(
      find
          .ancestor(of: _checkingRing(), matching: find.byType(FadeTransition))
          .first,
    )
    .opacity
    .value;

DashboardChip _chip(WidgetTester tester, String label) =>
    tester.widget<DashboardChip>(
      find.ancestor(of: find.text(label), matching: find.byType(DashboardChip)),
    );

void main() {
  setUpAll(() => registerFallbackValue(const OutboundIpParams(timeout: 0)));

  group('su access glow', () {
    Widget glow({required bool granted}) => TestApp(
      locale: const Locale('en'),
      child: Center(
        child: SizedBox(
          width: 320,
          height: 120,
          child: SuAccessGlow(
            granted: granted,
            shape: AppShape.all(AppCorner.lg),
            child: const SizedBox.expand(),
          ),
        ),
      ),
    );

    testWidgets('fades in and names it only to a screen reader', (
      tester,
    ) async {
      final semantics = tester.ensureSemantics();
      await tester.pumpWidget(glow(granted: false));
      await tester.pumpWidget(glow(granted: true));
      await tester.pump(const Duration(milliseconds: 150));

      expect(_rootGlow(tester), inExclusiveRange(0, 1));

      await tester.pump(commonDuration);

      expect(_rootGlow(tester), 1);
      expect(find.text('Root'), findsNothing);
      expect(find.bySemanticsLabel(RegExp('Status Root')), findsOneWidget);
      semantics.dispose();
    });

    testWidgets('stays plain without su', (tester) async {
      await tester.pumpWidget(glow(granted: false));
      await tester.pump(commonDuration);

      expect(_rootGlow(tester), 0);
    });

    testWidgets('is off on the status card even with su granted', (
      tester,
    ) async {
      final semantics = tester.ensureSemantics();
      await tester.pumpWidget(_app((_, _) async => _residential, root: true));
      await tester.pump(commonDuration);

      expect(suAccessGlowShown, isFalse);
      expect(find.byType(SuAccessGlow), findsNothing);
      expect(find.bySemanticsLabel(RegExp('Status Root')), findsNothing);
      semantics.dispose();
    });
  });

  group('the exit address', () {
    testWidgets('shows with its country, type, quality and organization', (
      tester,
    ) async {
      await tester.pumpWidget(_app((_, _) async => _residential));
      await tester.pump();

      expect(find.text(_ip), findsOneWidget);
      expect(
        tester.widget<SvgPicture>(_flag('GB')).renderingStrategy,
        RenderingStrategy.raster,
      );
      expect(_chip(tester, 'Home').tone, DashboardChipTone.idle);
      expect(find.bySemanticsLabel(RegExp('Residential')), findsOneWidget);
      expect(_chip(tester, 'Good').tone, DashboardChipTone.ok);
      expect(find.bySemanticsLabel(RegExp('Quality Good')), findsOneWidget);
      expect(find.textContaining('Quality'), findsNothing);
      expect(find.text('Organization'), findsOneWidget);
      expect(find.text('Example Broadband'), findsOneWidget);
      expect(find.text('Purity'), findsNothing);
      expect(find.text('100'), findsNothing);
      expect(find.text('Status'), findsOneWidget);
      expect(find.byGlyph(AppGlyphs.refresh), findsNothing);
    });

    testWidgets('a little wider than its card shrinks to fit', (tester) async {
      await tester.pumpWidget(_app((_, _) async => _residential));
      await tester.pump();

      expect(tester.widget<Text>(find.text(_ip)).overflow, isNull);
      expect(
        find.ancestor(of: find.text(_ip), matching: find.byType(FittedBox)),
        findsOneWidget,
      );
    });

    for (final (quality, label, tone) in [
      (_residential, 'Good', DashboardChipTone.ok),
      (
        _residential.copyWith(
          type: IpType.hosting,
          reports: [_clean.copyWith(proxy: true)],
        ),
        'Normal',
        DashboardChipTone.warn,
      ),
      (
        _residential.copyWith(reports: [_clean.copyWith(tor: true)]),
        'Risky',
        DashboardChipTone.error,
      ),
    ]) {
      testWidgets('fills its chip for $label as the details do', (
        tester,
      ) async {
        await tester.pumpWidget(_app((_, _) async => quality));
        await tester.pump();

        expect(_chip(tester, label).tone, tone);
        expect(find.bySemanticsLabel(RegExp('Quality $label')), findsOneWidget);
        final context = tester.element(find.text(label));
        final pill = tester.widget<Container>(
          find
              .ancestor(of: find.text(label), matching: find.byType(Container))
              .first,
        );
        expect(
          (pill.decoration! as ShapeDecoration).color,
          quality.level!.fill(context),
        );
      });
    }

    testWidgets('shows no quality for an address no source checked', (
      tester,
    ) async {
      await tester.pumpWidget(
        _app(
          (_, _) async => _residential.copyWith(
            reports: const [IpSourceReport(source: IpQualitySource.ipLocate)],
          ),
        ),
      );
      await tester.pump();

      expect(_chip(tester, 'Home').tone, DashboardChipTone.idle);
      expect(find.bySemanticsLabel(RegExp('Quality')), findsNothing);
      expect(find.byType(DashboardChip), findsNWidgets(2));
      expect(find.text('Example Broadband'), findsOneWidget);
    });

    for (final organization in [null, '']) {
      testWidgets('names its network by ASN for organization "$organization"', (
        tester,
      ) async {
        await tester.pumpWidget(
          _app(
            (_, _) async => _residential.copyWith(organization: organization),
          ),
        );
        await tester.pump();

        expect(find.text('AS64500'), findsOneWidget);
      });
    }

    for (final (width, shrinks) in [(600.0, false), (320.0, true)]) {
      testWidgets('keeps both chips on one line in a $width dp card', (
        tester,
      ) async {
        await tester.pumpWidget(
          _app((_, _) async => _residential, width: width),
        );
        await tester.pump();

        Finder chip(String label) => find.ancestor(
          of: find.text(label),
          matching: find.byType(DashboardChip),
        );
        final row = tester.getRect(
          find
              .ancestor(of: chip('Home'), matching: find.byType(FittedBox))
              .first,
        );
        final type = tester.getRect(chip('Home'));
        final quality = tester.getRect(chip('Good'));
        expect(quality.top, moreOrLessEquals(type.top));
        expect(quality.left, greaterThan(type.right));
        expect(quality.right, lessThanOrEqualTo(row.right + 0.01));
        expect(type.height, shrinks ? lessThan(23) : moreOrLessEquals(24));
        expect(tester.takeException(), isNull);
      });
    }

    testWidgets('abbreviates its chips, not its details or their reading', (
      tester,
    ) async {
      _useTallView(tester);
      await tester.pumpWidget(
        _app(
          (_, _) async => _residential.copyWith(
            type: IpType.mobile,
            reports: [_clean.copyWith(tor: true)],
          ),
          locale: const Locale('ru'),
        ),
      );
      await tester.pump();

      expect(_chip(tester, 'Моб.').tone, DashboardChipTone.idle);
      expect(_chip(tester, 'Риск').tone, DashboardChipTone.error);
      expect(find.bySemanticsLabel(RegExp('Мобильная сеть')), findsOneWidget);
      expect(
        find.bySemanticsLabel(RegExp('Качество Рискованный')),
        findsOneWidget,
      );

      await tester.tap(find.text(_ip));
      await tester.pumpAndSettle();

      expect(find.text('Мобильная сеть'), findsOneWidget);
      expect(find.textContaining('Рискованный'), findsOneWidget);
    });

    testWidgets('calls a French data center a server on its chip', (
      tester,
    ) async {
      await tester.pumpWidget(
        _app(
          (_, _) async => _residential.copyWith(type: IpType.hosting),
          locale: const Locale('fr'),
        ),
      );
      await tester.pump();

      expect(find.text('Serveur'), findsOneWidget);
      expect(
        find.bySemanticsLabel(RegExp('Centre de données')),
        findsOneWidget,
      );
      expect(find.bySemanticsLabel(RegExp('Qualité Normale')), findsOneWidget);
    });

    testWidgets('says its type is unknown when no type was found', (
      tester,
    ) async {
      await tester.pumpWidget(
        _app((_, _) async => throw const IpQualityLookupException([])),
      );
      await tester.pump();

      expect(_flag('GB'), findsOneWidget);
      expect(find.text('Not running'), findsOneWidget);
      expect(_chip(tester, 'Unknown type').tone, DashboardChipTone.idle);
      expect(find.byType(DashboardChip), findsNWidgets(2));
      expect(find.text('Organization'), findsOneWidget);
      expect(find.text('—'), findsNWidgets(2));
    });

    testWidgets('holds the place of its quality while it loads', (
      tester,
    ) async {
      final quality = Completer<IpQuality>();
      await tester.pumpWidget(
        TestApp(
          locale: const Locale('en'),
          overrides: [
            profilesProvider.overrideWithValue(const [_profile]),
            suspendProvider.overrideWithValue(false),
            outboundIpProbeProvider.overrideWith(_Ips.new),
            ipQualityProvider.overrideWith((_, _) => quality.future),
          ],
          child: _card(),
        ),
      );
      await tester.pump();

      expect(find.byType(SkeletonPill), findsNWidgets(3));
      expect(
        find.descendant(of: _badge(), matching: find.byType(SkeletonPill)),
        findsNothing,
      );
      expect(find.text('Organization'), findsOneWidget);
      expect(find.byType(SkeletonText), findsOneWidget);
      expect(tester.widget<PressRegion>(_badge()).onTap, isNull);
      expect(_checkingRing(), findsOneWidget);
      final flagSize = tester.getSize(_flag('GB'));
      expect(
        tester.getSize(_checkingRing()).width,
        greaterThan(flagSize.width),
      );

      quality.complete(_residential);
      await tester.pumpAndSettle();

      expect(find.byType(SkeletonPill), findsNothing);
      expect(find.byType(SkeletonText), findsNothing);
      expect(find.text('Home'), findsOneWidget);
      expect(find.text('Good'), findsOneWidget);
      expect(find.text('Example Broadband'), findsOneWidget);
      expect(_checkingRing(), findsNothing);
      expect(tester.getSize(_flag('GB')), flagSize);
      expect(tester.widget<PressRegion>(_badge()).onTap, isNotNull);
    });

    testWidgets('checks a failed quality again from its flag', (tester) async {
      final mocks = coreMocks();
      _whenProbed(mocks.api).thenAnswer((_) async => _address());
      var calls = 0;
      await tester.pumpWidget(
        _probingApp(
          mocks.controller,
          quality: (_, _) async {
            calls++;
            throw const IpQualityLookupException([]);
          },
        ),
      );
      await tester.pump();
      await tester.pump(commonDuration);
      expect(find.text('Unknown type'), findsOneWidget);

      await tester.tap(find.byTooltip('Retry'));
      await tester.pumpAndSettle();

      expect(calls, 2);
      _verifyProbed(mocks.api, times: 2);
    });

    testWidgets('keeps the skeleton until its flag is drawn', (tester) async {
      final flags = _HeldFlags();
      await tester.pumpWidget(
        DefaultAssetBundle(
          bundle: flags,
          child: _app((_, _) async => _residential),
        ),
      );
      await tester.pump();

      expect(_badgeSkeleton(), findsOneWidget);
      final held = tester.getSize(_badgeSkeleton());
      expect(_markShadow(), findsNothing);

      flags.release.complete();
      await tester.runAsync(() => Future<void>.delayed(commonDuration));
      await tester.pump();

      expect(_badgeSkeleton(), findsNothing);
      expect(tester.getSize(_markShadow()), held);
    });

    testWidgets('has a flag asset for the country, or a globe', (tester) async {
      Future<ByteData> flag(String code) =>
          rootBundle.load('packages/circle_flags/assets/svg/$code.svg');
      await tester.runAsync(() async {
        for (final code in ['cn', 'gb', 'hk', 'jp', 'sg', 'tw', 'us']) {
          expect((await flag(code)).lengthInBytes, isPositive);
        }
      });

      await tester.pumpWidget(
        _app((_, _) async => _residential, countryCode: 'T1'),
      );
      await tester.runAsync(() => Future<void>.delayed(commonDuration));
      await tester.pump();

      expect(find.byGlyph(AppGlyphs.proxies), findsOneWidget);
      expect(tester.takeException(), isNull);
    });

    Widget movableApp([_Ips Function() ips = _Ips.new]) => TestApp(
      locale: const Locale('en'),
      overrides: [
        profilesProvider.overrideWithValue(const [_profile]),
        suspendProvider.overrideWithValue(false),
        outboundIpProbeProvider.overrideWith(ips),
        ipQualityProvider.overrideWith((_, _) async => _residential),
      ],
      child: _card(),
    );

    _Ips ipsOf(WidgetTester tester) =>
        ProviderScope.containerOf(
              tester.element(find.byType(StatusCard)),
            ).read(outboundIpProbeProvider.notifier)
            as _Ips;

    Future<void> load(WidgetTester tester) async {
      await tester.pump();
      await tester.runAsync(() => Future<void>.delayed(commonDuration));
      await tester.pump();
    }

    testWidgets('fades the ring of a check in and out around a still flag', (
      tester,
    ) async {
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();
      expect(_checkingRing(), findsNothing);

      var flagPaints = 0;
      debugProfilePaintsEnabled = true;
      debugOnProfilePaint = (object) {
        if ('${object.runtimeType}' == 'RenderVectorGraphic') {
          flagPaints++;
        }
      };
      try {
        ipsOf(tester).recheck();
        await tester.pump();
        expect(flagPaints, isPositive);
        await tester.pump(const Duration(milliseconds: 50));
        flagPaints = 0;
        await tester.pump(const Duration(milliseconds: 100));
        expect(_ringOpacity(tester), inExclusiveRange(0, 1));
        expect(flagPaints, 0);
      } finally {
        debugProfilePaintsEnabled = false;
        debugOnProfilePaint = null;
      }
      await tester.pump(commonDuration);
      expect(_ringOpacity(tester), 1);

      ipsOf(tester).moveTo('GB');
      await tester.pump();
      await tester.pump(commonDuration ~/ 2);
      expect(_ringOpacity(tester), inExclusiveRange(0, 1));

      await tester.pumpAndSettle();
      expect(_checkingRing(), findsNothing);
    });

    testWidgets('takes a ring back from where it got to', (tester) async {
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).recheck();
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 60));
      final reached = _ringOpacity(tester);
      expect(reached, inExclusiveRange(0, 0.6));

      ipsOf(tester).moveTo('GB');
      await tester.pump();
      expect(_ringOpacity(tester), closeTo(reached, 0.01));
      await tester.pump(const Duration(milliseconds: 30));
      expect(_ringOpacity(tester), lessThan(reached));

      await tester.pumpAndSettle();
      expect(_checkingRing(), findsNothing);
    });

    testWidgets('holds the place of its flag until a country is known', (
      tester,
    ) async {
      await tester.pumpWidget(
        movableApp(() => _Ips(const ProbeEntry(phase: ProbePhase.probing))),
      );
      await tester.pump();

      expect(
        find.descendant(of: _badge(), matching: find.byType(SkeletonPill)),
        findsOneWidget,
      );
      expect(
        find.descendant(of: _badge(), matching: find.byType(SvgPicture)),
        findsNothing,
      );
    });

    testWidgets('keeps its flag while the next exit is looked up', (
      tester,
    ) async {
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).search();
      await tester.pump();
      await tester.pump(commonDuration);

      expect(_flagOpacity(tester, 'GB'), 1);
      expect(_badgeSkeleton(), findsNothing);
      expect(_checkingRing(), findsOneWidget);
    });

    testWidgets('keeps its flag still for the same country', (tester) async {
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).moveTo('GB');
      await load(tester);
      await tester.pump(commonDuration ~/ 6);

      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'GB'), 1);
    });

    testWidgets('keeps its flag still for its country in another case', (
      tester,
    ) async {
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).moveTo('gb');
      await load(tester);

      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'GB'), 1);
    });

    Future<void> awaitGlobe(WidgetTester tester) async {
      for (var i = 0; i < 100 && _globe().evaluate().isEmpty; i++) {
        await tester.runAsync(
          () => Future<void>.delayed(const Duration(milliseconds: 10)),
        );
        await tester.pump();
      }
      expect(_globe(), findsOneWidget);
    }

    const midway = Duration(milliseconds: 400);

    testWidgets('turns to a drawn flag of another country on a sphere', (
      tester,
    ) async {
      final flags = _HeldFlags()..release.complete();
      await tester.pumpWidget(
        DefaultAssetBundle(bundle: flags, child: movableApp()),
      );
      await load(tester);
      await tester.pumpAndSettle();

      final next = flags.release = Completer<void>();
      ipsOf(tester).moveTo('KR');
      await load(tester);
      await tester.pump(commonDuration);
      expect(_globe(), findsNothing);
      expect(_flagOpacity(tester, 'GB'), 1);
      expect(_flagOpacity(tester, 'KR'), lessThan(0.01));

      next.complete();
      await awaitGlobe(tester);
      expect(_flagOpacity(tester, 'GB'), 0);
      expect(_flagOpacity(tester, 'KR'), 0);

      await tester.pump();
      await tester.pump(midway);
      expect(_turned(tester), inExclusiveRange(0, 1));

      await tester.pumpAndSettle();
      expect(_globe(), findsNothing);
      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'KR'), 1);
    });

    testWidgets('draws its sphere still for a frame before it turns', (
      tester,
    ) async {
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).moveTo('NL');
      await awaitGlobe(tester);
      expect(_turned(tester), 0);
      await tester.pump(midway);
      expect(_turned(tester), 0);
      await tester.pump(midway);
      expect(_turned(tester), inExclusiveRange(0, 1));
      await tester.pumpAndSettle();
    });

    testWidgets('paints nothing but its sphere while it turns', (tester) async {
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).moveTo('ES');
      await awaitGlobe(tester);
      await tester.pump();
      await tester.pump(midway);
      await tester.pump(const Duration(milliseconds: 100));

      final painted = <String>[];
      debugProfilePaintsEnabled = true;
      debugOnProfilePaint = (object) => painted.add('${object.runtimeType}');
      try {
        await tester.pump(const Duration(milliseconds: 16));
      } finally {
        debugProfilePaintsEnabled = false;
        debugOnProfilePaint = null;
      }
      expect(painted, ['RenderCustomPaint']);
      await tester.pumpAndSettle();
    });

    testWidgets('finishes a turn before it starts the next', (tester) async {
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).moveTo('DE');
      await awaitGlobe(tester);
      await tester.pump();
      await tester.pump(midway);
      final reached = _turned(tester);
      expect(reached, inExclusiveRange(0, 1));

      ipsOf(tester).moveTo('FR');
      await tester.pump();
      expect(_turned(tester), reached);
      expect(_flag('FR'), findsNothing);

      await tester.pump(GlobeMotion.duration);
      await awaitGlobe(tester);
      expect(_turned(tester), 0);
      expect(_flag('DE'), findsOneWidget);
      expect(_flag('FR'), findsOneWidget);

      await tester.pump();
      await tester.pumpAndSettle();
      expect(_globe(), findsNothing);
      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'FR'), 1);
    });

    testWidgets('lands a turn once animations are turned off', (tester) async {
      addTearDown(
        tester.platformDispatcher.clearAccessibilityFeaturesTestValue,
      );
      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).moveTo('IT');
      await awaitGlobe(tester);
      await tester.pump();
      await tester.pump(midway);

      tester.platformDispatcher.accessibilityFeaturesTestValue =
          const FakeAccessibilityFeatures(disableAnimations: true);
      await tester.pump();

      expect(_globe(), findsNothing);
      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'IT'), 1);
    });

    testWidgets('cuts to another country when its sphere cannot load', (
      tester,
    ) async {
      final flags = _SphereFlags()..missing = 'pt';
      await tester.pumpWidget(
        DefaultAssetBundle(bundle: flags, child: movableApp()),
      );
      await load(tester);
      await tester.pumpAndSettle();

      ipsOf(tester).moveTo('PT');
      for (var i = 0; i < 10 && _flag('GB').evaluate().isNotEmpty; i++) {
        await load(tester);
      }

      expect(flags.loads, 2);
      expect(_globe(), findsNothing);
      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'PT'), 1);
      expect(tester.takeException(), isNull);
    });

    testWidgets('a sphere that cannot load releases the flag it had', (
      tester,
    ) async {
      final created = <ui.Image>[];
      final onCreate = ui.Image.onCreate;
      ui.Image.onCreate = created.add;
      try {
        final globe = await tester.runAsync(
          () => FlagGlobe.load(
            bundle: _SphereFlags()..missing = 'pt',
            from: 'gb',
            to: 'pt',
            pixels: 8,
          ),
        );
        expect(globe, isNull);
      } finally {
        ui.Image.onCreate = onCreate;
      }
      expect(created, isNotEmpty);
      expect(created.where((image) => !image.debugDisposed), isEmpty);
    });

    testWidgets('a sphere holds just the two flags it uploaded', (
      tester,
    ) async {
      final created = <ui.Image>[];
      final onCreate = ui.Image.onCreate;
      ui.Image.onCreate = created.add;
      final FlagGlobe? globe;
      try {
        globe = await tester.runAsync<FlagGlobe?>(
          () => FlagGlobe.load(
            bundle: _SphereFlags(),
            from: 'gb',
            to: 'pt',
            pixels: 8,
          ),
        );
      } finally {
        ui.Image.onCreate = onCreate;
      }
      final held = created.where((image) => !image.debugDisposed).toList();
      expect(held.map((image) => (image.width, image.height)), [
        (8, 8),
        (8, 8),
      ]);
      expect(created.length, greaterThan(held.length));

      globe!.dispose();
      expect(held.where((image) => !image.debugDisposed), isEmpty);
    });

    testWidgets('uploads globe textures at twice the badge pixel size', (
      tester,
    ) async {
      tester.view.physicalSize = const Size(1600, 1200);
      tester.view.devicePixelRatio = 2;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      await tester.pumpWidget(movableApp());
      await load(tester);
      await tester.pumpAndSettle();

      final badgePx = (tester.getSize(_badge()).shortestSide * 2).ceil();
      final expectedSide = badgePx * 2;
      final created = <ui.Image>[];
      final onCreate = ui.Image.onCreate;
      ui.Image.onCreate = created.add;
      try {
        ipsOf(tester).moveTo('KR');
        await awaitGlobe(tester);
      } finally {
        ui.Image.onCreate = onCreate;
      }

      final globeTextures = created
          .where(
            (image) =>
                !image.debugDisposed &&
                (image.width != badgePx || image.height != badgePx),
          )
          .toList();
      expect(globeTextures.map((image) => (image.width, image.height)), [
        (expectedSide, expectedSide),
        (expectedSide, expectedSide),
      ]);
      await tester.pumpAndSettle();
    });

    testWidgets('turns to a country an abandoned turn was loading', (
      tester,
    ) async {
      final flags = _SphereFlags();
      await tester.pumpWidget(
        DefaultAssetBundle(bundle: flags, child: movableApp()),
      );
      await load(tester);
      await tester.pumpAndSettle();

      final held = flags.release = Completer<void>();
      ipsOf(tester).moveTo('KR');
      await load(tester);
      expect(flags.loads, 1);

      ipsOf(tester).moveTo('');
      await tester.pump();
      ipsOf(tester).moveTo('FR');
      await load(tester);
      await tester.pump();
      ipsOf(tester).moveTo('KR');
      await load(tester);

      held.complete();
      await awaitGlobe(tester);
      await tester.pump();
      await tester.pumpAndSettle();
      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'KR'), 1);
    });

    testWidgets('drops a turn still loading once the exit is looked up again', (
      tester,
    ) async {
      final flags = _SphereFlags();
      await tester.pumpWidget(
        DefaultAssetBundle(bundle: flags, child: movableApp()),
      );
      await load(tester);
      await tester.pumpAndSettle();

      final held = flags.release = Completer<void>();
      ipsOf(tester).moveTo('KR');
      await load(tester);
      expect(flags.loads, 1);

      ipsOf(tester).search();
      await tester.pump();
      held.complete();
      for (var i = 0; i < 5; i++) {
        await load(tester);
      }

      expect(_globe(), findsNothing);
      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'GB'), 1);
    });

    testWidgets('cuts to another country without animations', (tester) async {
      tester.platformDispatcher.accessibilityFeaturesTestValue =
          const FakeAccessibilityFeatures(disableAnimations: true);
      addTearDown(
        tester.platformDispatcher.clearAccessibilityFeaturesTestValue,
      );
      final flags = _SphereFlags();
      await tester.pumpWidget(
        DefaultAssetBundle(bundle: flags, child: movableApp()),
      );
      await load(tester);
      await tester.pump();

      ipsOf(tester).moveTo('SE');
      await load(tester);
      await tester.pump();
      await tester.pump();

      expect(flags.loads, 0);
      expect(_flags(), findsOneWidget);
      expect(_flagOpacity(tester, 'SE'), 1);
    });

    testWidgets('shows a globe without a country code', (tester) async {
      await tester.pumpWidget(movableApp());
      await tester.pump();

      ipsOf(tester).moveTo('');
      await tester.pump();

      expect(find.byGlyph(AppGlyphs.proxies), findsOneWidget);
      expect(
        find.descendant(of: _badge(), matching: find.byType(SvgPicture)),
        findsNothing,
      );
    });

    testWidgets('checks an address without a country around its globe', (
      tester,
    ) async {
      final quality = Completer<IpQuality>();
      await tester.pumpWidget(_app((_, _) => quality.future, countryCode: ''));
      await tester.pump();

      expect(_badgeSkeleton(), findsNothing);
      expect(find.byGlyph(AppGlyphs.proxies), findsOneWidget);
      expect(_checkingRing(), findsOneWidget);
    });

    testWidgets('drops its flag for a country that has none', (tester) async {
      await tester.pumpWidget(movableApp());
      // A flag no other test mounts, so none has left it loading in the cache.
      await tester.pump();
      ipsOf(tester).moveTo('JP');
      await load(tester);
      expect(
        find.descendant(of: _flag('JP'), matching: find.byType(FittedBox)),
        findsOneWidget,
      );
      await tester.pumpAndSettle();

      ipsOf(tester).moveTo('T1');
      await load(tester);

      expect(find.byGlyph(AppGlyphs.proxies), findsOneWidget);
    });

    testWidgets('fits a phone', (tester) async {
      await tester.pumpWidget(
        _app((_, _) async => _residential, density: DashboardDensity.mobile),
      );
      await tester.pump();

      expect(find.text(_ip), findsOneWidget);
      expect(find.text('Home'), findsOneWidget);
      expect(tester.takeException(), isNull);
    });

    testWidgets('opens its details from the address, not the card', (
      tester,
    ) async {
      _useTallView(tester);
      await tester.pumpWidget(_app((_, _) async => _residential));
      await tester.pump();

      await tester.tap(find.text('Example Broadband'));
      await tester.pumpAndSettle();
      expect(find.text('iplocate.io'), findsNothing);

      await tester.tap(find.text(_ip));
      await tester.pumpAndSettle();

      expect(find.text('Purity · Good'), findsOneWidget);
      expect(find.text('Nothing deducted'), findsOneWidget);
      expect(find.text('None'), findsNWidgets(4));
      expect(find.text('Home'), findsOneWidget);
      expect(find.text('Residential'), findsOneWidget);
      final organization = tester.widget<RichText>(
        find.descendant(
          of: find.text('Example Broadband').last,
          matching: find.byType(RichText),
        ),
      );
      expect(organization.textAlign, TextAlign.end);
      expect(find.text('AS64500'), findsOneWidget);
      expect(find.text('iplocate.io'), findsOneWidget);
    });

    testWidgets('lists every source when none found a type and checks again', (
      tester,
    ) async {
      _useTallView(tester);
      var calls = 0;
      await tester.pumpWidget(
        _app((_, _) async {
          calls++;
          throw const IpQualityLookupException([
            (
              source: IpQualitySource.identMe,
              status: IpQualitySourceStatus.ipMismatch,
            ),
            (
              source: IpQualitySource.ipLocate,
              status: IpQualitySourceStatus.rateLimited,
            ),
          ]);
        }),
      );
      await tester.pump();

      await tester.tap(find.byTooltip('Outbound IP details'));
      await tester.pumpAndSettle();

      expect(find.text("Couldn't determine the IP type"), findsOneWidget);
      expect(find.text('Different outbound IP'), findsOneWidget);
      expect(find.text('Rate limited'), findsOneWidget);

      await tester.tap(find.byTooltip('Check again'));
      await tester.pumpAndSettle();

      expect(calls, 2);
    });

    testWidgets('is masked everywhere once hidden', (tester) async {
      _useTallView(tester);
      await tester.pumpWidget(_app((_, _) async => _residential));
      await tester.pump();

      await tester.tap(find.byTooltip('Outbound IP details'));
      await tester.pumpAndSettle();
      await tester.scrollUntilVisible(
        find.text('Hide IP'),
        100,
        scrollable: find.byType(Scrollable).last,
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Hide IP'));
      await tester.pumpAndSettle();

      expect(find.text(_ip), findsNothing);
      expect(find.text(IpQualityText.mask), findsNWidgets(2));
      final container = ProviderScope.containerOf(
        tester.element(find.byType(StatusCard)),
      );
      expect(container.read(appSettingProvider).hideIp, isTrue);
    });

    ProviderContainer containerOf(WidgetTester tester) =>
        ProviderScope.containerOf(tester.element(find.byType(StatusCard)));

    void start(WidgetTester tester) {
      containerOf(tester).read(runTimeProvider.notifier).value = 1;
    }

    ProbePhase phaseOf(WidgetTester tester) => containerOf(
      tester,
    ).read(outboundIpProbeProvider).entryOf(routedOutbound).phase;

    Future<void> startProxy(WidgetTester tester) async {
      start(tester);
      await tester.pump();
      await tester.pump(probeMoveSettleDuration);
      await tester.pump();
    }

    testWidgets('that fails once keeps checking for a second answer', (
      tester,
    ) async {
      final mocks = coreMocks();
      var failing = true;
      _whenProbed(mocks.api).thenAnswer((invocation) async {
        final proxyName = invocation.positionalArguments.first as String;
        if (proxyName != directOutbound && failing) {
          throw TimeoutException('no answer');
        }
        return _address();
      });
      await tester.pumpWidget(_probingApp(mocks.controller));
      await tester.pump();
      await tester.pump(commonDuration);
      expect(find.text(_ip), findsOneWidget);

      await startProxy(tester);
      expect(phaseOf(tester), ProbePhase.probing);
      expect(find.text('Check failed'), findsNothing);
      expect(find.byType(SkeletonText), findsNWidgets(2));

      failing = false;
      await tester.pump(probeConfirmDelay);
      await tester.pumpAndSettle();
      await tester.pump(const Duration(milliseconds: 700));
      expect(find.text(_ip), findsOneWidget);
      expect(find.byType(SkeletonText), findsNothing);
    });

    testWidgets('that fails twice is shown, then asked again behind it', (
      tester,
    ) async {
      final mocks = coreMocks();
      final asked = <String>[];
      const failing = true;
      _whenProbed(mocks.api).thenAnswer((invocation) async {
        final proxyName = invocation.positionalArguments.first as String;
        asked.add(proxyName);
        if (proxyName != directOutbound && failing) {
          throw TimeoutException('no answer');
        }
        return _address();
      });
      await tester.pumpWidget(_probingApp(mocks.controller));
      await tester.pump();
      await tester.pump(commonDuration);

      await startProxy(tester);
      await tester.pump(probeConfirmDelay);
      await tester.pumpAndSettle();
      expect(find.text('Check failed'), findsOneWidget);
      expect(find.text('Tap the icon to retry'), findsOneWidget);
      expect(asked, [directOutbound, routedOutbound, routedOutbound]);

      await tester.tap(find.byTooltip('Retry'));
      await tester.pump();
      expect(asked, hasLength(4));
      await tester.pumpAndSettle();
      expect(find.text('Check failed'), findsOneWidget);

      await tester.pump(const Duration(minutes: 1));
      expect(asked, hasLength(4));
    });

    testWidgets('that timed out is shown without a second attempt', (
      tester,
    ) async {
      final mocks = coreMocks();
      _whenProbed(mocks.api).thenAnswer((invocation) async {
        final proxyName = invocation.positionalArguments.first as String;
        return proxyName == directOutbound ? _address() : _timedOut;
      });
      await tester.pumpWidget(_probingApp(mocks.controller));
      await tester.pump();
      await tester.pump(commonDuration);

      await startProxy(tester);
      await tester.pump(commonDuration);
      expect(find.text('Check failed'), findsOneWidget);
    });
  });

  group('the start button', () {
    late ProviderContainer container;

    ProviderContainer containerWith({
      List<Profile> profiles = const [_profile],
      bool suspended = false,
    }) => ProviderContainer(
      overrides: [
        initProvider.overrideWithBuild((_, _) => true),
        profilesProvider.overrideWithValue(profiles),
        outboundIpProbeProvider.overrideWith(_Ips.new),
        ipQualityProvider.overrideWith((_, _) async => _residential),
        setupActionProvider.overrideWith(_RecordingSetupAction.new),
        suspendProvider.overrideWithValue(suspended),
      ],
    );

    tearDown(() => container.dispose());

    Future<void> pumpCard(
      WidgetTester tester, {
      DashboardDensity density = DashboardDensity.standard,
      bool glass = false,
    }) async {
      globalState.container = container;
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: TestApp(
            child: LiquidGlassScope(
              enabled: glass,
              child: LiquidGlassHost(
                enabled: glass,
                child: _card(density: density),
              ),
            ),
          ),
        ),
      );
      await tester.pump();
    }

    Finder startButton() =>
        find.byWidgetPredicate((widget) => widget is PressRegion).last;

    testWidgets('dispatches each toggle through the shared running state', (
      tester,
    ) async {
      container = containerWith();
      container.read(runTimeProvider.notifier).value = 1;
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      await pumpCard(tester);
      final action =
          container.read(setupActionProvider.notifier) as _RecordingSetupAction;

      await tester.tap(startButton());
      expect(action.requests, [false]);
      expect(container.read(isStartProvider), isFalse);
      await tester.pumpAndSettle();
      expect(find.byTooltip('Start'), findsOneWidget);

      await tester.tap(startButton());
      expect(action.requests, [false, true]);
      expect(container.read(isStartProvider), isTrue);
      await tester.pumpAndSettle();
      expect(find.byTooltip('Stop'), findsOneWidget);
    });

    testWidgets('a suspended tunnel swaps in the Wi-Fi off glyph and says so', (
      tester,
    ) async {
      container = containerWith(suspended: true);
      container.read(runTimeProvider.notifier).value = 1;
      await pumpCard(tester);
      await tester.pumpAndSettle();

      final context = tester.element(find.byType(StatusCard));
      expect(
        find.byTooltip(context.appLocalizations.suspended),
        findsOneWidget,
      );
      expect(find.text(context.appLocalizations.suspended), findsOneWidget);
      expect(find.byGlyph(AppGlyphs.wifiOff), findsOneWidget);
    });

    testWidgets('on glass stays a solid fill that adds no pane to capture', (
      tester,
    ) async {
      container = containerWith();
      container.read(runTimeProvider.notifier).value = 1;
      container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
      await pumpCard(tester, glass: true);
      await tester.pumpAndSettle();
      expect(find.byType(LiquidGlass), findsNothing);

      var frames = 0;
      var snapshots = 0;
      var panes = 0;
      for (var i = 0; i < 2; i++) {
        await tester.tap(startButton());
        while (tester.binding.hasScheduledFrame) {
          LiquidGlassDebug.lastCapture = null;
          await tester.pump(const Duration(milliseconds: 16));
          frames++;
          final capture = LiquidGlassDebug.lastCapture;
          snapshots += capture?.snapshots ?? 0;
          panes = math.max(panes, capture?.panes.length ?? 0);
        }
      }
      expect(frames, greaterThan(20));
      expect((snapshots: snapshots, panes: panes), (snapshots: 0, panes: 0));
    });

    testWidgets('swells under a press', (tester) async {
      container = containerWith();
      container.read(runTimeProvider.notifier).value = 1;
      await pumpCard(tester);
      await tester.pumpAndSettle();

      final press = find.descendant(
        of: startButton(),
        matching: find.byType(ElasticPress),
      );
      final gesture = await tester.startGesture(
        tester.getCenter(startButton()),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 100));
      final shape = tester.renderObject<RenderBox>(
        find.descendant(of: press, matching: find.byType(CustomPaint)).first,
      );
      expect(ElasticPress.liftOf(shape), greaterThan(0.5));
      await gesture.cancel();
      await tester.pumpAndSettle();
    });

    testWidgets('starts without a profile, which runs everything direct', (
      tester,
    ) async {
      container = containerWith(profiles: const []);
      await pumpCard(tester, density: DashboardDensity.mobile);

      final toggle = tester.widget<PressRegion>(startButton());
      expect(toggle.onTap, isNotNull);
      expect(tester.takeException(), isNull);
    });
  });
}
