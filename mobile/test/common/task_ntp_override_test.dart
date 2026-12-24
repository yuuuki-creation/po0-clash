import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_compose.dart';

const _profileNtp = <String, dynamic>{
  'enable': true,
  'server': 'ntp.aliyun.com',
  'port': 123,
  'write-to-system': true,
};

const _overrides = ProfileOverrides(
  ntp: Ntp(server: 'time.cloudflare.com', interval: 60),
  ntpOverrideKeys: {NtpOverrideKey.server, NtpOverrideKey.interval},
);

Future<Map<String, Object?>?> _ntpOf({
  required Map<String, dynamic> rawConfig,
  ProfileOverrides overrides = _overrides,
}) async {
  final result = await composedByCore(
    rawConfig,
    recipePatchOf(
      PatchInputs(
        patchConfig: const PatchClashConfig(),
        overrides: overrides,
        appendSystemDns: false,
        addedRules: const [],
        defaultUA: 'FlClash-Test',
      ),
    ),
  );
  final config = result;
  return config['ntp'] as Map<String, Object?>?;
}

void main() {
  composedTest('overrides only the selected NTP keys of a profile', () async {
    final ntp = await _ntpOf(rawConfig: {'ntp': _profileNtp});

    expect(ntp!['server'], 'time.cloudflare.com');
    expect(ntp['interval'], 60);
    expect(ntp['enable'], true);
    expect(ntp['port'], 123);
    expect(ntp['write-to-system'], true);
  });

  composedTest('leaves the profile alone without picked keys', () async {
    final ntp = await _ntpOf(
      rawConfig: {'ntp': _profileNtp},
      overrides: const ProfileOverrides(),
    );

    expect(ntp!['server'], 'ntp.aliyun.com');
    expect(ntp, (await unpatchedByCore({'ntp': _profileNtp}))['ntp']);
  });

  composedTest('leaves the default NTP to a profile without one', () async {
    expect(
      await _ntpOf(rawConfig: {}, overrides: const ProfileOverrides()),
      (await unpatchedByCore({}))['ntp'],
    );
  });

  composedTest('a profile without NTP gets only the selected keys', () async {
    final ntp = await _ntpOf(rawConfig: {});

    expect(ntp, {
      ...(await unpatchedByCore({}))['ntp'] as Map,
      'server': 'time.cloudflare.com',
      'interval': 60,
    });
  });
}
