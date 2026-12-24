import 'dart:convert';
import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/dashboard/dashboard.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../../helpers/test_app.dart';
import '../../helpers/test_profiles.dart';

const _portTaken = ServiceFault(
  service: FaultService.mixed,
  address: '127.0.0.1:7890',
  reason: FaultReason.addressInUse,
  message: 'Address already in use (os error 48)',
);

void main() {
  late ProviderContainer container;

  setUp(() {
    container = ProviderContainer(
      overrides: [
        profilesProvider.overrideWith(TestProfiles.new),
        mitmModulesToAgreeProvider.overrideWith((ref) => const []),
        separateCoreProvider.overrideWithValue(false),
      ],
    );
    globalState.container = container;
  });

  tearDown(() => container.dispose());

  Future<void> pumpDashboard(WidgetTester tester) async {
    const size = Size(412, 1400);
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    container.read(viewSizeProvider.notifier).value = size;
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const TestApp(
          locale: Locale('en'),
          child: DashboardView(platform: SupportPlatform.Android),
        ),
      ),
    );
    await tester.pump();
  }

  void report(List<ServiceFault> faults) {
    container.read(serviceFaultsProvider.notifier).value = faults;
  }

  test('names every service, with the address it failed on', () {
    loadAppLocalizations(const Locale('en'));
    String label(FaultService service, [String address = '']) => ServiceFault(
      service: service,
      address: address,
      reason: FaultReason.other,
      message: '',
    ).serviceLabel;

    expect(
      {for (final service in FaultService.values) service: label(service)},
      {
        FaultService.mixed: 'Mixed port',
        FaultService.http: 'HTTP port',
        FaultService.socks: 'SOCKS port',
        FaultService.redir: 'Redir port',
        FaultService.tproxy: 'TProxy port',
        FaultService.tun: 'TUN',
        FaultService.dns: 'DNS server',
        FaultService.mesh: 'Tailscale',
        FaultService.listener: 'Inbound',
        FaultService.unknown: 'Other',
      },
    );
    expect(label(FaultService.dns, '0.0.0.0:53'), 'DNS server 0.0.0.0:53');
    expect(label(FaultService.parse('mesh')), 'Tailscale');
  });

  test("names a profile's inbound the core could not start", () {
    loadAppLocalizations(const Locale('en'));
    String label(Map<String, Object?> wire) => ServiceFault.fromJson({
      ...wire,
      'reason': 'address_in_use',
      'message': '',
    }).serviceLabel;

    expect(
      label({
        'service': 'listener',
        'name': 'lan-socks',
        'address': '127.0.0.1:1080',
      }),
      'Inbound lan-socks 127.0.0.1:1080',
    );
    expect(
      label({'service': 'listener', 'address': '127.0.0.1:53'}),
      'Inbound 127.0.0.1:53',
    );
  });

  test('Tailscale is the one network a mesh fault can mean', () {
    final schema = json.decode(
      File('concord/schema/api.json').readAsStringSync(),
    );

    expect(
      schema[r'$defs']['MeshNetwork']['enum'],
      ['tailscale'],
      reason: 'a fault names no network, so a second one needs its name there',
    );
  });

  testWidgets('a service that did not start is worn by the one status '
      'button, which counts the config warnings too', (tester) async {
    container.read(coreStatusProvider.notifier).value = CoreStatus.connected;
    await pumpDashboard(tester);
    Finder wears(String label) => find.byWidgetPredicate(
      (widget) => widget is Semantics && widget.properties.label == label,
    );

    expect(find.byTooltip('Live status'), findsNothing);
    expect(find.byTooltip('Edit'), findsOneWidget);

    container.read(configWarningsStateProvider.notifier).value = const [
      ConfigWarning(
        level: ConfigWarningLevel.warning,
        path: 'rules[3]',
        message: 'rule 3 was dropped',
      ),
    ];
    report(const [_portTaken]);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 600));

    expect(find.byTooltip('Live status'), findsOneWidget);
    expect(find.byTooltip('Services not started'), findsNothing);
    expect(wears('Services not started, 2'), findsOneWidget);

    report(const []);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 600));

    expect(wears('Services not started, 2'), findsNothing);
    expect(wears('Config warnings, 1'), findsOneWidget);
    expect(find.byTooltip('Edit'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
  });
}
