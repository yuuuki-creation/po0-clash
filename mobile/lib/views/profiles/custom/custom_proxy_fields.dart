import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';

/// Names a protocol gives its own settings, the same in every language.
const _protocolTerms = {
  ProxyField.uuid: 'UUID',
  ProxyField.alterId: 'Alter ID',
  ProxyField.flow: 'Flow',
  ProxyField.wsPath: 'WebSocket Path',
  ProxyField.wsHost: 'WebSocket Host',
  ProxyField.wsMaxEarlyData: 'Max Early Data',
  ProxyField.wsEarlyDataHeaderName: 'Early Data Header',
  ProxyField.wsHttpUpgrade: 'HTTPUpgrade',
  ProxyField.wsHttpUpgradeFastOpen: 'HTTPUpgrade Fast Open',
  ProxyField.httpMethod: 'HTTP Method',
  ProxyField.httpPath: 'HTTP Path',
  ProxyField.httpHost: 'HTTP Host',
  ProxyField.h2Host: 'HTTP/2 Host',
  ProxyField.h2Path: 'HTTP/2 Path',
  ProxyField.grpcServiceName: 'gRPC Service Name',
  ProxyField.xhttpPath: 'XHTTP Path',
  ProxyField.xhttpHost: 'XHTTP Host',
  ProxyField.mkcpSeed: 'mKCP Seed',
  ProxyField.mkcpHeader: 'mKCP Header',
  ProxyField.mekyaUrl: 'Mekya URL',
  ProxyField.tls: 'TLS',
  ProxyField.sni: 'SNI',
  ProxyField.servername: 'SNI',
  ProxyField.alpn: 'ALPN',
  ProxyField.realityPublicKey: 'Reality Public Key',
  ProxyField.realityShortId: 'Reality Short ID',
  ProxyField.pluginVersionHint: 'TLS Version',
  ProxyField.pluginRestlsScript: 'Restls Script',
  ProxyField.pluginTls: 'TLS',
  ProxyField.pluginMux: 'Mux',
  ProxyField.udpOverTcp: 'UDP over TCP',
  ProxyField.ip: 'IPv4',
  ProxyField.ipv6: 'IPv6',
  ProxyField.dns: 'DNS',
  ProxyField.mtu: 'MTU',
  ProxyField.tfo: 'TCP Fast Open',
  ProxyField.mptcp: 'MPTCP',
  ProxyField.hysteriaAuth: 'Auth (Base64)',
  ProxyField.openVpnAuth: 'HMAC Auth',
  ProxyField.xudp: 'XUDP',
  ProxyField.packetAddr: 'PacketAddr',
  ProxyField.globalPadding: 'Global Padding',
  ProxyField.authenticatedLength: 'Authenticated Length',
  ProxyField.xhttpMode: 'XHTTP Mode',
  ProxyField.xhttpNoGrpcHeader: 'XHTTP No gRPC Header',
  ProxyField.xhttpPaddingBytes: 'X-Padding Bytes',
  ProxyField.xhttpPaddingObfsMode: 'X-Padding Obfs Mode',
  ProxyField.xhttpPaddingKey: 'X-Padding Key',
  ProxyField.xhttpPaddingHeader: 'X-Padding Header',
  ProxyField.xhttpPaddingPlacement: 'X-Padding Placement',
  ProxyField.xhttpPaddingMethod: 'X-Padding Method',
  ProxyField.xhttpUplinkMethod: 'Uplink HTTP Method',
  ProxyField.xhttpSessionPlacement: 'Session Placement',
  ProxyField.xhttpSessionKey: 'Session Key',
  ProxyField.xhttpSessionTable: 'Session Table',
  ProxyField.xhttpSessionLength: 'Session Length',
  ProxyField.xhttpSeqPlacement: 'Seq Placement',
  ProxyField.xhttpSeqKey: 'Seq Key',
  ProxyField.xhttpUplinkDataPlacement: 'Uplink Data Placement',
  ProxyField.xhttpUplinkDataKey: 'Uplink Data Key',
  ProxyField.xhttpUplinkChunkSize: 'Uplink Chunk Size',
  ProxyField.xhttpReuse: 'XHTTP Reuse Settings',
  ProxyField.masqueUri: 'URI',
  ProxyField.realityMlkem: 'Reality X25519MLKEM768',
  ProxyField.ech: 'ECH',
  ProxyField.pluginEch: 'ECH',
  ProxyField.echConfig: 'ECH Config',
  ProxyField.pluginEchConfig: 'ECH Config',
  ProxyField.echQueryServerName: 'ECH Query Server Name',
  ProxyField.pluginEchQueryServerName: 'ECH Query Server Name',
  ProxyField.pluginAlpn: 'ALPN',
  ProxyField.obfsOptsAlpn: 'ALPN',
  ProxyField.pluginHttpUpgrade: 'HTTPUpgrade',
  ProxyField.pluginHttpUpgradeFastOpen: 'HTTPUpgrade Fast Open',
  ProxyField.trojanSs: 'Shadowsocks AEAD',
  ProxyField.cwnd: 'CWND',
  ProxyField.bbrProfile: 'BBR Profile',
  ProxyField.udpOverStream: 'UDP over Stream',
  ProxyField.fastOpen: 'Fast Open',
  ProxyField.udpMtu: 'UDP MTU',
  ProxyField.realm: 'Realm',
  ProxyField.realmServerUrl: 'Realm Server URL',
  ProxyField.realmId: 'Realm ID',
  ProxyField.realmStunServers: 'Realm STUN Servers',
  ProxyField.realmSni: 'Realm SNI',
  ProxyField.realmAlpn: 'Realm ALPN',
  ProxyField.gostMux: 'Mux',
  ProxyField.amneziaWg: 'AmneziaWG',
  ProxyField.compLzo: 'Comp-LZO',
  ProxyField.smux: 'smux',
  ProxyField.smuxBrutal: 'Brutal',
  ProxyField.quic: 'QUIC',
  ProxyField.tlsAuth: 'TLS Auth',
  ProxyField.tlsCrypt: 'TLS Crypt',
  ProxyField.tlsCryptV2: 'TLS Crypt v2',
};

extension CustomProxyFieldPresentation on ProxyField {
  String label(AppLocalizations l) =>
      _protocolTerms[this] ?? _connectionLabel(l) ?? _translatedLabel(l);

  String? _connectionLabel(AppLocalizations l) => switch (this) {
    ProxyField.xhttpMaxPostBytes => l.maxBytesPerPost,
    ProxyField.xhttpMinPostsInterval => l.minPostInterval,
    ProxyField.upSpeed => '${l.uploadBandwidth} (Mbps)',
    ProxyField.downSpeed => '${l.downloadBandwidth} (Mbps)',
    ProxyField.grpcUserAgent => 'gRPC: ${l.userAgent}',
    ProxyField.grpcPingInterval => 'gRPC: ${l.pingInterval}',
    ProxyField.grpcMaxConnections => 'gRPC: ${l.maxConnections}',
    ProxyField.grpcMinStreams => 'gRPC: ${l.minStreams}',
    ProxyField.grpcMaxStreams => 'gRPC: ${l.maxStreams}',
    ProxyField.smuxMaxConnections => 'smux: ${l.maxConnections}',
    ProxyField.smuxMinStreams => 'smux: ${l.minStreams}',
    ProxyField.smuxMaxStreams => 'smux: ${l.maxStreams}',
    ProxyField.obfsMinPacketSize => '${l.obfs}: ${l.minPacketSize}',
    ProxyField.obfsMaxPacketSize => '${l.obfs}: ${l.maxPacketSize}',
    ProxyField.quicVersions => l.quicVersions,
    ProxyField.maxOpenStreams => l.maxOpenStreams,
    ProxyField.maxDatagramFrameSize => l.maxDatagramFrameSize,
    ProxyField.recvWindowConn ||
    ProxyField.streamReceiveWindow => l.streamReceiveWindow,
    ProxyField.quicSessionReceiveWindow => 'QUIC: ${l.connectionReceiveWindow}',
    ProxyField.insecureConcurrency => l.insecureConcurrency,
    ProxyField.recvWindow => l.connectionReceiveWindow,
    ProxyField.initialStreamWindow => l.initialStreamReceiveWindow,
    ProxyField.maxStreamWindow => l.maxStreamReceiveWindow,
    ProxyField.initialConnectionWindow => l.initialConnectionReceiveWindow,
    ProxyField.maxConnectionWindow => l.maxConnectionReceiveWindow,
    ProxyField.disableMtuDiscovery => l.disableMtuDiscovery,
    ProxyField.idleSessionCheckInterval => l.idleSessionCheckInterval,
    ProxyField.idleSessionTimeout => l.idleSessionTimeout,
    ProxyField.minIdleSession => l.minIdleSessions,
    ProxyField.ping => l.pingInterval,
    ProxyField.pingRestart => l.pingRestartTimeout,
    ProxyField.tranWindow => l.transitionWindow,
    ProxyField.heartbeatInterval => l.heartbeatInterval,
    ProxyField.requestTimeout => l.requestTimeout,
    ProxyField.handshakeTimeout => l.handshakeTimeout,
    ProxyField.keepAliveInterval => l.keepAliveInterval,
    ProxyField.maxUdpRelayPacketSize => l.maxUdpPacketSize,
    ProxyField.persistentKeepalive => l.persistentKeepalive,
    ProxyField.refreshServerIpInterval => l.serverIpRefreshInterval,
    _ => null,
  };

  String _translatedLabel(AppLocalizations l) => switch (this) {
    ProxyField.username => l.username,
    ProxyField.password => l.password,
    ProxyField.psk || ProxyField.preSharedKey => l.preSharedKey,
    ProxyField.authStr => l.password,
    ProxyField.key => l.secretKey,
    ProxyField.privateKey || ProxyField.sshPrivateKey => l.privateKey,
    ProxyField.ca => l.caCertificate,
    ProxyField.publicKey => l.publicKey,
    ProxyField.privateKeyPassphrase => l.privateKeyPassphrase,
    ProxyField.cipher => l.cipher,
    ProxyField.protocol => l.protocol,
    ProxyField.obfs => l.obfs,
    ProxyField.transport => l.transport,
    ProxyField.network => l.network,
    ProxyField.up => l.uploadBandwidth,
    ProxyField.down => l.downloadBandwidth,
    ProxyField.wsHeaders => l.transportHeaders('WebSocket'),
    ProxyField.httpHeaders => l.transportHeaders('HTTP'),
    ProxyField.headers => l.requestHeaders,
    ProxyField.skipCertVerify => l.skipCertVerify,
    ProxyField.clientFingerprint => l.clientFingerprint,
    ProxyField.plugin => l.plugin,
    ProxyField.pluginMode => l.pluginMode,
    ProxyField.pluginHost => l.pluginHost,
    ProxyField.pluginPath => l.pluginPath,
    ProxyField.pluginUsername => l.pluginUsername,
    ProxyField.pluginPassword => l.pluginPassword,
    ProxyField.pluginVersion => l.protocolVersion,
    ProxyField.pluginKey => l.secretKey,
    ProxyField.pluginCrypt => l.pluginCipher,
    ProxyField.pluginSkipCertVerify => l.skipCertVerify,
    ProxyField.protocolParam => l.protocolParam,
    ProxyField.obfsParam => l.obfsParam,
    ProxyField.obfsPassword || ProxyField.obfsSecret => l.obfsPassword,
    ProxyField.obfsMode => l.obfsMode,
    ProxyField.obfsHost => l.obfsHost,
    ProxyField.version => l.protocolVersion,
    ProxyField.ports => l.portHopping,
    ProxyField.hopInterval => l.hopInterval,
    ProxyField.congestionController => l.congestionControl,
    ProxyField.quicCongestionControl => 'QUIC: ${l.congestionControl}',
    ProxyField.udpRelayMode => l.udpRelayMode,
    ProxyField.remoteDnsResolve => l.remoteDnsResolve,
    ProxyField.interfaceName => l.interfaceName,
    ProxyField.routingMark => l.routingMark,
    ProxyField.ipVersion => l.ipVersion,
    ProxyField.token => l.token,
    ProxyField.openVpnProto => l.protocol,
    ProxyField.encryption => l.encryption,
    ProxyField.packetEncoding => l.packetEncoding,
    ProxyField.xhttpHeaders => l.transportHeaders('XHTTP'),
    ProxyField.masqueNetwork => l.network,
    ProxyField.disableSni => l.disableSni,
    ProxyField.fingerprint ||
    ProxyField.pluginFingerprint ||
    ProxyField.obfsOptsFingerprint => l.certFingerprint,
    ProxyField.nameCertVerify ||
    ProxyField.pluginNameCertVerify ||
    ProxyField.obfsOptsNameCertVerify => l.certVerifyName,
    ProxyField.shadowTlsPassword => 'ShadowTLS: ${l.password}',
    ProxyField.shadowTlsVersion => 'ShadowTLS: ${l.protocolVersion}',
    ProxyField.jlsUsername => 'JLS: ${l.username}',
    ProxyField.jlsPassword => 'JLS: ${l.password}',
    ProxyField.pluginHeaders => l.requestHeaders,
    ProxyField.udpOverTcpVersion => 'UDP over TCP: ${l.protocolVersion}',
    ProxyField.trojanSsMethod => 'Shadowsocks: ${l.cipher}',
    ProxyField.trojanSsPassword => 'Shadowsocks: ${l.password}',
    ProxyField.obfsOptsUsername => '${l.obfs}: ${l.username}',
    ProxyField.obfsOptsPassword => l.obfsPassword,
    ProxyField.obfsOptsVersion => '${l.obfs}: ${l.protocolVersion}',
    ProxyField.obfsOptsSkipCertVerify => l.skipCertVerify,
    ProxyField.snellMode => l.mode,
    ProxyField.udpOverStreamVersion => 'UDP over Stream: ${l.protocolVersion}',
    ProxyField.serverIp => l.serverIp,
    ProxyField.realmToken => 'Realm: ${l.token}',
    ProxyField.realmSkipCertVerify => 'Realm: ${l.skipCertVerify}',
    ProxyField.realmFingerprint => 'Realm: ${l.certFingerprint}',
    ProxyField.openVpnCert ||
    ProxyField.certificate ||
    ProxyField.pluginCertificate ||
    ProxyField.obfsOptsCertificate => l.clientCertificate,
    ProxyField.openVpnKey ||
    ProxyField.clientPrivateKey ||
    ProxyField.pluginPrivateKey ||
    ProxyField.obfsOptsPrivateKey => l.clientPrivateKey,
    ProxyField.realmCertificate => 'Realm: ${l.clientCertificate}',
    ProxyField.realmPrivateKey => 'Realm: ${l.clientPrivateKey}',
    ProxyField.realmNameCertVerify => 'Realm: ${l.certVerifyName}',
    ProxyField.portRange => l.portRange,
    ProxyField.multiplexing => l.multiplexing,
    ProxyField.hostKey => l.hostKey,
    ProxyField.hostKeyAlgorithms => l.hostKeyAlgorithms,
    ProxyField.ipStackCongestion => 'IP Stack: ${l.congestionControl}',
    ProxyField.smuxProtocol => 'smux: ${l.protocol}',
    ProxyField.smuxBrutalUp => 'Brutal: ${l.uploadBandwidth}',
    ProxyField.smuxBrutalDown => 'Brutal: ${l.downloadBandwidth}',
    ProxyField.userkey => l.userKey,
    ProxyField.reuse => l.connectionReuse,
    ProxyField.disableReuse => l.disableReuse,
    ProxyField.clientMetadata => l.clientMetadata,
    ProxyField.handshakeMode => l.handshakeMode,
    ProxyField.trafficPattern => l.trafficPattern,
    ProxyField.gostForward => l.forwarding,
    ProxyField.targetRematchName => l.rematchName,
    ProxyField.targetSubRule => l.subRule,
    ProxyField.keyDirection => l.keyDirection,
    ProxyField.dataCiphers => l.dataCiphers,
    ProxyField.dataCiphersFallback => l.fallbackDataCipher,
    ProxyField.peerInfo => l.peerInfo,
    ProxyField.obfsProtocol => '${l.obfs}: ${l.protocol}',
    ProxyField.smuxPadding => 'smux: ${l.padding}',
    ProxyField.smuxOnlyTcp => 'smux: ${l.tcpOnly}',
    ProxyField.smuxStatistic => 'smux: ${l.statistics}',
    _ => throw StateError('$name has no label'),
  };

  bool get isCredential => switch (this) {
    ProxyField.username ||
    ProxyField.password ||
    ProxyField.uuid ||
    ProxyField.psk ||
    ProxyField.key ||
    ProxyField.privateKey ||
    ProxyField.sshPrivateKey ||
    ProxyField.publicKey ||
    ProxyField.privateKeyPassphrase ||
    ProxyField.preSharedKey ||
    ProxyField.authStr ||
    ProxyField.token ||
    ProxyField.hysteriaAuth ||
    ProxyField.userkey ||
    ProxyField.openVpnCert ||
    ProxyField.openVpnKey ||
    ProxyField.tlsAuth ||
    ProxyField.tlsCrypt ||
    ProxyField.tlsCryptV2 => true,
    _ => false,
  };

  ProxyOptionSection get section => switch (this) {
    _ when isCredential => ProxyOptionSection.authentication,
    _ when const {'grpc-opts', 'xhttp-opts'}.contains(path.first) =>
      ProxyOptionSection.transport,
    _
        when const {
          'ech-opts',
          'shadow-tls-opts',
          'jls-opts',
        }.contains(path.first) =>
      ProxyOptionSection.tls,
    _ when path.first == 'smux' => ProxyOptionSection.connection,
    ProxyField.network ||
    ProxyField.flow ||
    ProxyField.wsPath ||
    ProxyField.wsHost ||
    ProxyField.wsHeaders ||
    ProxyField.wsMaxEarlyData ||
    ProxyField.wsEarlyDataHeaderName ||
    ProxyField.wsHttpUpgrade ||
    ProxyField.wsHttpUpgradeFastOpen ||
    ProxyField.httpMethod ||
    ProxyField.httpPath ||
    ProxyField.httpHost ||
    ProxyField.httpHeaders ||
    ProxyField.h2Host ||
    ProxyField.h2Path ||
    ProxyField.masqueNetwork ||
    ProxyField.masqueUri ||
    ProxyField.mkcpSeed ||
    ProxyField.mkcpHeader ||
    ProxyField.mekyaUrl => ProxyOptionSection.transport,
    ProxyField.tls ||
    ProxyField.sni ||
    ProxyField.servername ||
    ProxyField.alpn ||
    ProxyField.skipCertVerify ||
    ProxyField.disableSni ||
    ProxyField.fingerprint ||
    ProxyField.certificate ||
    ProxyField.clientPrivateKey ||
    ProxyField.nameCertVerify ||
    ProxyField.clientFingerprint ||
    ProxyField.realityPublicKey ||
    ProxyField.realityShortId ||
    ProxyField.realityMlkem => ProxyOptionSection.tls,
    ProxyField.tfo ||
    ProxyField.mptcp ||
    ProxyField.interfaceName ||
    ProxyField.routingMark ||
    ProxyField.ipVersion => ProxyOptionSection.connection,
    _ => ProxyOptionSection.other,
  };

  int get maxLength => switch (this) {
    ProxyField.username => TextInputLimits.userName,
    ProxyField.interfaceName || ProxyField.alpn => TextInputLimits.name,
    ProxyField.encryption ||
    ProxyField.echConfig ||
    ProxyField.pluginEchConfig ||
    ProxyField.trafficPattern ||
    ProxyField.hostKey ||
    ProxyField.amneziaWg ||
    ProxyField.masqueUri ||
    ProxyField.realmServerUrl => TextInputLimits.url,
    ProxyField.ip || ProxyField.ipv6 => TextInputLimits.cidr,
    ProxyField.dns => TextInputLimits.dnsServer,
    ProxyField.wsPath ||
    ProxyField.httpPath ||
    ProxyField.h2Path ||
    ProxyField.xhttpPath ||
    ProxyField.mekyaUrl ||
    ProxyField.pluginPath => TextInputLimits.url,
    _ => switch (kind) {
      ProxyFieldKind.number => TextInputLimits.number,
      ProxyFieldKind.certificate ||
      ProxyFieldKind.privateKey => TextInputLimits.pem,
      _ => TextInputLimits.domain,
    },
  };

  String? get hintText => switch (this) {
    ProxyField.up || ProxyField.down => '100 Mbps',
    ProxyField.ports => '443,8000-9000',
    ProxyField.httpMethod => 'GET',
    _ => null,
  };
}

enum ProxyOptionSection {
  authentication,
  transport,
  tls,
  other,
  connection;

  String label(AppLocalizations l) => switch (this) {
    authentication => l.authentication,
    transport => l.transport,
    tls => 'TLS',
    other => l.other,
    connection => l.connection,
  };
}

class ProxyTextFieldRow extends StatelessWidget {
  final String title;
  final String fieldKey;
  final int revision;
  final String? value;
  final int maxLength;
  final String? hintText;
  final bool digitsOnly;
  final bool policyName;
  final bool invalid;
  final Widget? leading;
  final ValueChanged<Object?> onChanged;

  const ProxyTextFieldRow({
    super.key,
    required this.title,
    required this.fieldKey,
    required this.revision,
    required this.value,
    required this.maxLength,
    required this.onChanged,
    this.hintText,
    this.digitsOnly = false,
    this.policyName = false,
    this.invalid = false,
    this.leading,
  });

  @override
  Widget build(BuildContext context) {
    return FormRow(
      title: title,
      invalid: invalid,
      leading: leading,
      trailing: FormRowTextField(
        key: ValueKey('$fieldKey-$revision'),
        initialValue: value,
        autocorrect: policyName,
        enableIMEPersonalizedLearning: policyName,
        keyboardType: digitsOnly ? TextInputType.number : TextInputType.text,
        inputFormatters: digitsOnly
            ? TextInputLimits.digitsOnly(maxLength)
            : policyName
            ? TextInputLimits.policyName(maxLength)
            : TextInputLimits.limit(maxLength),
        onChanged: (value) {
          onChanged(digitsOnly ? int.tryParse(value) : value);
        },
        hintText: hintText ?? context.appLocalizations.optional,
      ),
    );
  }
}

class ProxySwitchFieldRow extends StatelessWidget {
  final String title;
  final bool value;
  final ValueChanged<bool> onChanged;
  final Widget? leading;

  const ProxySwitchFieldRow({
    super.key,
    required this.title,
    required this.value,
    required this.onChanged,
    this.leading,
  });

  @override
  Widget build(BuildContext context) {
    return FormRow(
      title: title,
      leading: leading,
      onPressed: () => onChanged(!value),
      trailing: Switch(value: value, onChanged: onChanged),
    );
  }
}

class ProxyPickerFieldRow extends StatelessWidget {
  final String title;
  final String value;
  final VoidCallback onPressed;
  final Widget? leading;

  const ProxyPickerFieldRow({
    super.key,
    required this.title,
    required this.value,
    required this.onPressed,
    this.leading,
  });

  @override
  Widget build(BuildContext context) {
    return FormRow(
      title: title,
      leading: leading,
      onPressed: onPressed,
      trailing: Row(
        spacing: 4,
        mainAxisSize: MainAxisSize.min,
        children: [
          Flexible(
            child: Text(
              value,
              style: context.listTitleStyle.copyWith(
                color: context.colorScheme.onSurfaceVariant,
              ),
            ),
          ),
          const GlyphIcon(AppGlyphs.chevronForward),
        ],
      ),
    );
  }
}
