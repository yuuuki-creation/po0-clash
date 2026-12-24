import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/core.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/views/dashboard/widgets/tailnet_hero.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'tailscale_devices.dart';

part 'tailscale_inbound.dart';
part 'tailscale_status.dart';

Future<void> _updateTailscale(
  WidgetRef ref,
  Object Function(Tailscale) select,
  Tailscale Function(Tailscale) update, {
  TailnetPick? pick,
}) {
  final context = ref.context;
  final l = context.appLocalizations;
  return ref
      .read(setupActionProvider.notifier)
      .updateTailnet(
        select,
        update,
        pick: pick,
        confirm: (state, disabling, identity) async {
          if (!context.mounted) return false;
          final joining =
              state == MeshState.needsLogin ||
              state == MeshState.needsApproval ||
              state == MeshState.starting;
          final text = disabling
              ? l.tailnetStopTip
              : [
                  if (joining)
                    l.tailnetJoinAgain
                  else if (state == MeshState.running)
                    l.tailnetReconnectTip
                  else
                    l.tailnetMayInterrupt,
                  if (identity && !joining) l.tailnetSignInAgain,
                ].join(' ');
          return await dialogs.showMessage(
                context: context,
                title: disabling ? l.tailnetTurnOff : l.tailnetChange,
                message: TextSpan(text: text),
                confirmText: disabling
                    ? l.turnOff
                    : state == MeshState.running
                    ? l.tailnetReconnect
                    : l.save,
                destructive: disabling,
              ) ==
              true;
        },
      );
}

ConfigToggleItem _tailscaleToggle({
  Widget? leading,
  required ConfigLabel title,
  required bool Function(Tailscale state) select,
  required Tailscale Function(Tailscale state, bool value) update,
}) {
  return ConfigToggleItem(
    leading: leading,
    title: title,
    selector: tailscaleSettingProvider.select(select),
    onChanged: (ref, value) =>
        _updateTailscale(ref, select, (state) => update(state, value)),
  );
}

/// The Core refuses the whole config for any other scheme.
String? validateControlUrl(String? value, AppLocalizations appLocalizations) {
  return httpUri(value ?? '') != null
      ? null
      : appLocalizations.urlTip(appLocalizations.controlServer);
}

class TailscaleEntry extends StatelessWidget {
  const TailscaleEntry({super.key});

  @override
  Widget build(BuildContext context) {
    return ListItem.open(
      title: Text(context.appLocalizations.tailscale),
      leading: const GlyphIcon(AppGlyphs.computer),
      widget: const TailscaleView(),
    );
  }
}

class TailscaleView extends StatelessWidget {
  const TailscaleView({super.key, this.isAndroid});

  final bool? isAndroid;

  @override
  Widget build(BuildContext context) {
    final l = context.appLocalizations;
    return Scaffold(
      title: l.tailnetSettings,
      body: SectionsView(
        bottom: context.listInsets.margin,
        children: [
          Consumer(
            builder: (context, ref, _) {
              final tun = (isAndroid ?? system.isAndroid)
                  ? ref.watch(vpnSettingProvider.select((s) => s.enable))
                  : ref.watch(
                      patchClashConfigProvider.select((s) => s.tun.enable),
                    );
              return generateSection(
                footer: tun ? null : l.meshTunOffNote,
                items: [
                  _tailscaleToggle(
                    leading: const GlyphIcon(AppGlyphs.computer),
                    title: (l) => l.enableTailscale,
                    select: (s) => s.enable,
                    update: (s, value) => s.copyWith(enable: value),
                  ),
                  if (ref.watch(tailnetLiveProvider)) const _StatusItem(),
                ],
              );
            },
          ),
          const _TailnetProxy(),
          generateSection(
            title: l.tailnetThisDevice,
            items: [
              const _ServerOrName(hostname: true),
              _tailscaleToggle(
                title: (l) => l.ephemeralDevice,
                select: (s) => s.ephemeral,
                update: (s, value) => s.copyWith(ephemeral: value),
              ),
            ],
          ),
          generateSection(
            title: l.tailnetRouting,
            items: [
              _tailscaleToggle(
                title: (l) => l.acceptSubnetRoutes,
                select: (s) => s.acceptRoutes,
                update: (s, value) => s.copyWith(acceptRoutes: value),
              ),
              _tailscaleToggle(
                title: (l) => l.exitNodeLanAccess,
                select: (s) => s.exitNodeAllowLanAccess,
                update: (s, value) => s.copyWith(exitNodeAllowLanAccess: value),
              ),
            ],
          ),
          const _InboundPortsSection(),
          generateSection(
            title: l.signIn,
            items: const [_ServerOrName(hostname: false), _AuthKeyItem()],
          ),
          const _SignOutSection(),
        ],
      ),
    );
  }
}

class _StatusItem extends ConsumerWidget {
  const _StatusItem();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final phase = ref.watch(tailnetPhaseProvider);
    final color = switch (phase) {
      TailnetPhase.needsLogin ||
      TailnetPhase.needsApproval => context.colorScheme.warning,
      TailnetPhase.failed => context.colorScheme.error,
      _ => null,
    };
    return ListItem.open(
      title: Text(context.appLocalizations.status),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        spacing: 4,
        children: [
          Text(
            phase.label,
            style: context.listValueStyle.copyWith(color: color),
          ),
          const GlyphIcon(AppGlyphs.chevronForward),
        ],
      ),
      widget: const TailnetView(fromSettings: true),
    );
  }
}

class _TailnetProxy extends ConsumerWidget {
  const _TailnetProxy();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.appLocalizations;
    final id = ref.watch(currentProfileIdProvider);
    final profile = id == null ? null : ref.watch(profileProvider(id));
    final name = profile?.overrides.tailscaleDialerProxy;
    final data = name == null ? null : ref.watch(tailnetTargetsProvider(id!));
    final missing = name != null && data?.value?.contains(name) == false;
    final style = context.listValueStyle.copyWith(
      color: missing ? context.colorScheme.error : null,
    );
    final label = TooltipLabel(name ?? l.direct, style: style, maxLines: 1);
    final row = ListItem(
      title: Text(l.tailnetProxy),
      onTap: profile == null ? null : () => _choose(ref, profile),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Flexible(child: label),
          const GlyphIcon(AppGlyphs.chevronForward),
        ],
      ),
    );
    return generateSection(
      footer: profile == null
          ? l.tailnetProxyNoProfile
          : l.tailnetProxyNote(profile.realLabel),
      items: [profile == null ? Opacity(opacity: 0.38, child: row) : row],
    );
  }

  Future<void> _choose(WidgetRef ref, Profile profile) async {
    final context = ref.context;
    final l = context.appLocalizations;
    final id = profile.id;
    final name = profile.overrides.tailscaleDialerProxy ?? '';
    final targets = tailnetTargetsProvider(id);
    if (ref.read(targets).hasError) ref.invalidate(targets);
    final hold = ref.listenManual(targets, (_, _) {});
    final selected = ref.listenManual(
      currentProfileIdProvider,
      (_, _) => hold.close(),
    );
    final exists = ref.listenManual(profilesProvider, (_, rows) {
      if (rows.getProfile(id) == null) hold.close();
    });
    try {
      final choice = await showNestedSheet<String>(
        context,
        builder: (context) => Consumer(
          builder: (_, ref, _) {
            final data = ref.watch(targets);
            final names = data.value;
            return SelectionSheet<String>(
              title: l.tailnetProxy,
              loadingStatus: data.isLoading
                  ? const NullStatus(
                      illustration: NullStatusIllustration.proxies,
                    )
                  : null,
              sections: [
                SelectionSection(
                  items: const [''],
                  subtitleBuilder: (_, _) => data.hasError ? l.error : null,
                ),
                if (names != null)
                  for (final (label, items) in [
                    (l.proxyGroup, names.groups),
                    (l.proxies, names.nodes),
                  ])
                    SelectionSection(
                      label: label,
                      items: items.keys.toList(),
                      subtitleBuilder: (_, key) => items[key],
                    ),
              ],
              labelBuilder: (value) => value.isEmpty ? l.direct : value,
              selectedOf: (_) => name,
              onSelected: Navigator.of(context).pop,
            );
          },
        ),
      );
      if (choice == null || choice == name || hold.closed || !context.mounted) {
        return;
      }
      await _updateTailscale(
        ref,
        (s) => s.enable,
        (s) => s,
        pick: (
          profile: profile,
          name: choice.isEmpty ? null : choice,
          valid: () => context.mounted && !hold.closed,
        ),
      );
    } finally {
      hold.close();
      selected.close();
      exists.close();
    }
  }
}

class _ServerOrName extends ConsumerWidget {
  const _ServerOrName({required this.hostname});

  final bool hostname;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.appLocalizations;
    String select(Tailscale s) => hostname ? s.hostname : s.controlUrl;
    final value = ref.watch(tailscaleSettingProvider.select(select));
    final title = hostname ? l.deviceName : l.controlServer;
    final name = hostname
        ? ref.watch(tailnetDefaultHostnameProvider).value
        : null;
    final hint = !hostname
        ? l.optionalUsesOfficialControl
        : name == null || name.isEmpty
        ? l.optional
        : l.optionalUsesNamed(name);
    final empty = hostname ? name ?? l.optional : l.tailnetOfficial;
    return ListItem.input(
      title: Text(title),
      trailing: Text(
        value.isEmpty ? empty : value,
        style: context.listValueStyle,
      ),
      dialogTitle: title,
      value: value,
      hintText: hint,
      keyboardType: hostname ? null : TextInputType.url,
      validator: (text) {
        final input = text?.trim() ?? '';
        if (input.isEmpty) return null;
        return hostname ? validateHost(input, l) : validateControlUrl(input, l);
      },
      onChanged: (input) {
        if (input == null ||
            !context.mounted ||
            select(ref.read(tailscaleSettingProvider)) != value) {
          return;
        }
        final text = input.trim();
        _updateTailscale(
          ref,
          select,
          (s) => hostname
              ? s.copyWith(hostname: text)
              : s.copyWith(controlUrl: text),
        );
      },
    );
  }
}

({Record identity, bool retiresKey, CoreApi api})? _runningNode(
  WidgetRef ref,
  MeshStatus? status,
) {
  final active = appliedTailnet;
  if (active == null ||
      !active.enable ||
      status == null ||
      status.state != MeshState.running) {
    return null;
  }
  final core = ref.read(coreHandlerProvider);
  return (
    identity: (active.registration, status.localNode, core.session),
    retiresKey: active.authKey.isNotEmpty && !active.ephemeral,
    api: core.api,
  );
}

class _SignOutSection extends ConsumerWidget {
  const _SignOutSection();

  Future<void> _signOut(BuildContext context, WidgetRef ref) async {
    final l = context.appLocalizations;
    final node = _runningNode(ref, ref.read(tailnetStatusProvider).current);
    if (node == null) return;
    late final ProviderSubscription<AsyncValue<MeshStatus?>> watch;
    watch = ref.listenManual(tailnetStatusProvider, (_, next) {
      if (_runningNode(ref, next.current) != node) watch.close();
    });
    try {
      final confirmed = await dialogs.showMessage(
        context: context,
        title: l.signOut,
        message: TextSpan(
          text: [
            l.signOutTailscaleTip,
            if (node.retiresKey) l.signOutAuthKeyTip,
          ].join('\n\n'),
        ),
        confirmText: l.signOut,
        destructive: true,
      );
      if (confirmed != true ||
          !context.mounted ||
          watch.closed ||
          _runningNode(ref, watch.read().current) != node) {
        return;
      }
    } finally {
      watch.close();
    }
    try {
      await node.api.logoutTailnet();
    } catch (error) {
      dialogs.showBanner(compactError(error), level: BannerLevel.error);
    }
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.appLocalizations;
    if (!ref.watch(tailnetEnabledProvider) ||
        ref.watch(tailnetStatusProvider.select((v) => v.current?.state)) !=
            MeshState.running) {
      return const SizedBox.shrink();
    }
    return generateSection(
      last: true,
      items: [
        ListItem(
          title: Text(
            l.signOut,
            style: TextStyle(color: context.colorScheme.error),
          ),
          onTap: () => unawaited(_signOut(context, ref)),
        ),
      ],
    );
  }
}

class _AuthKeyItem extends ConsumerWidget {
  const _AuthKeyItem();

  Future<void> _edit(BuildContext context, WidgetRef ref, String value) async {
    final result = await dialogs.showCommonDialog<String>(
      child: InputDialog(
        title: context.appLocalizations.authKey,
        value: value,
        hintText: context.appLocalizations.optional,
        obscureText: true,
      ),
    );
    if (result == null ||
        !context.mounted ||
        ref.read(tailscaleSettingProvider).authKey != value) {
      return;
    }
    await _updateTailscale(
      ref,
      (s) => s.authKey,
      (state) => state.copyWith(authKey: result.trim()),
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final authKey = ref.watch(
      tailscaleSettingProvider.select((state) => state.authKey),
    );
    return ListItem(
      title: Text(context.appLocalizations.authKey),
      trailing: Text(
        authKey.isEmpty ? context.appLocalizations.tailnetBrowser : '••••••••',
        style: context.listValueStyle,
      ),
      onTap: () => unawaited(_edit(context, ref, authKey)),
    );
  }
}
