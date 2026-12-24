import 'package:fl_clash/common/cidr.dart';
import 'package:fl_clash/common/mitm_network.dart';
import 'package:fl_clash/common/recipe.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:riverpod/riverpod.dart';

import '../helpers/module_reads.dart';

void main() {
  const overrides = ProfileOverrides(
    dns: Dns(nameserverPolicy: {'a.test': '8.8.8.8'}),
    dnsOverrideKeys: {
      DnsOverrideKey.nameserver,
      DnsOverrideKey.nameserverPolicy,
    },
  );

  bool overridesUser(MitmNetworkChange change) => mitmChangeOverridesUser(
    change,
    overrides: overrides,
    androidExclusions: null,
    hosts: const {'own.test': '127.0.0.1'},
  );

  test('Android owns its exclusions independently of desktop overrides', () {
    bool replaced(List<String>? android, {bool replace = true}) =>
        mitmChangeOverridesUser(
          MitmNetworkChange(
            MitmNetworkKey.routeExcludeAddress,
            edit: MitmListEdit(replace: replace),
          ),
          overrides: const ProfileOverrides(
            tunOverrideKeys: {TunOverrideKey.routeExcludeAddress},
          ),
          hosts: const {},
          androidExclusions: android,
        );

    expect(replaced(null), isTrue);
    expect(replaced([]), isFalse);
    expect(replaced(['192.0.2.0/24']), isTrue);
    expect(replaced(['192.0.2.0/24'], replace: false), isFalse);
  });

  const own = ['192.0.2.0/24'];
  const extra = ['203.0.113.0/24'];
  for (final (name, replace, values) in const [
    ('no module', null, <String>[]),
    ('append', false, extra),
    ('replace', true, extra),
    ('clear', true, <String>[]),
  ]) {
    final network = {
      'routeExcludeAddress': {'replace': replace, 'after': values},
    };

    test('VPN exclusions and takeover with private bypass: $name', () async {
      final container = ProviderContainer(
        overrides: [
          enabledMitmModulesProvider.overrideWith(
            (_) async => [
              if (replace != null)
                (
                  module: MitmModule(
                    id: 1,
                    name: 'One',
                    lastUpdateTime: DateTime.utc(2026),
                  ),
                  details: moduleDetails('', moduleRead(network: network)),
                ),
            ],
          ),
        ],
      );
      addTearDown(container.dispose);
      container
          .read(patchClashConfigProvider.notifier)
          .update((state) => state.copyWith.tun(routeExcludeAddress: own));
      container
          .read(networkSettingProvider.notifier)
          .update((state) => state.copyWith(bypassPrivateRoute: true));

      final excluded = replace == true
          ? values
          : [...own, ...privateRouteAddress, ...values];
      expect(
        await container.read(vpnRouteAddressProvider.future),
        subtractCidrs(const [], excluded, wholeWhenEmpty: true),
      );
      final takeover = await container.read(mitmTakeoverProvider.future);
      expect(
        takeover.keys[MitmNetworkKey.routeExcludeAddress],
        replace == true ? 'One' : null,
      );
    });

    test('desktop exclusions with private bypass: $name', () {
      final patch = recipePatchOf(
        PatchInputs(
          os: 'linux',
          patchConfig: const PatchClashConfig(mitm: Mitm(enable: true)),
          overrides: const ProfileOverrides(
            tun: ProfileTun(routeExcludeAddress: own),
            tunOverrideKeys: {TunOverrideKey.routeExcludeAddress},
          ),
          bypassPrivateRoute: true,
          appendSystemDns: false,
          defaultUA: 'FlClash-Test',
          mitmModules: [
            if (replace != null)
              MitmModuleSource(
                name: 'One',
                path: 'modules/1.sgmodule',
                text: '#!name=One',
                network: network,
              ),
          ],
        ),
      );
      expect(
        [
          for (final entry in patch)
            if (entry.path.last == 'route-exclude-address')
              [entry.op, entry.value],
        ],
        [
          [PatchOp.replace, own],
          [PatchOp.append, privateRouteAddress],
          if (replace != null)
            [replace ? PatchOp.replace : PatchOp.append, values],
        ],
      );
    });
  }

  test('a module goes over a setting the user made only in full', () {
    final changes = const MitmNetwork(
      nameserver: MitmListEdit(replace: true, before: ['9.9.9.9']),
      defaultNameserver: MitmListEdit(replace: true, before: ['1.1.1.1']),
      fakeIpFilter: MitmListEdit(after: ['*.lan']),
      nameserverPolicy: {
        'a.test': ['system://'],
        'b.test': ['system://'],
      },
      hosts: {
        'own.test': ['0.0.0.0'],
        'ad.test': ['0.0.0.0'],
      },
      routeAddress: ['10.0.0.0/8'],
      bypassDomain: MitmListEdit(after: ['captive.test']),
    ).changes;
    expect(
      {
        for (final change in changes)
          change.entry ?? change.key.path: overridesUser(change),
      },
      {
        'nameserver': true,
        'default-nameserver': false,
        'fake-ip-filter': false,
        'a.test': true,
        'b.test': false,
        'own.test': true,
        'ad.test': false,
        'route-address': false,
        'bypass-domain': false,
      },
    );
    expect(
      overridesUser(
        const MitmNetworkChange(
          MitmNetworkKey.nameserver,
          edit: MitmListEdit(after: ['9.9.9.9']),
        ),
      ),
      isFalse,
    );
  });
}
