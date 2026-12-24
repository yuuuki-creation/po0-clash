import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/custom_proxy_names.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'group_options.dart';
import 'icon.dart';

Future<void> showGroupTypeOptions(BuildContext context, WidgetRef ref) async {
  final value = await Navigator.of(context).push(
    PagedSheetRoute(
      builder: (context) => SelectionSheet<GroupType>(
        title: context.appLocalizations.proxyType,
        sections: [SelectionSection(items: GroupType.selectableValues)],
        labelBuilder: (item) => item.name,
        selectedOf: (ref) =>
            ref.watch(proxyGroupProvider.select((state) => state.type)),
        onSelected: (item) => Navigator.of(context).pop(item),
      ),
    ),
  );
  if (value == null) {
    return;
  }
  ref
      .read(proxyGroupProvider.notifier)
      .update((state) => state.copyWith(type: value));
}

Future<void> showGroupStrategyOptions(
  BuildContext context,
  WidgetRef ref,
) async {
  final value = await Navigator.of(context).push(
    PagedSheetRoute(
      builder: (context) => SelectionSheet<LoadBalanceStrategy>(
        title: context.appLocalizations.strategy,
        sections: const [SelectionSection(items: LoadBalanceStrategy.values)],
        labelBuilder: (item) => item.value,
        selectedOf: (ref) => ref.watch(
          proxyGroupProvider.select(
            (state) => state.strategy ?? LoadBalanceStrategy.consistentHashing,
          ),
        ),
        onSelected: (item) => Navigator.of(context).pop(item),
      ),
    ),
  );
  if (value == null) {
    return;
  }
  ref
      .read(proxyGroupProvider.notifier)
      .update((state) => state.copyWith(strategy: value));
}

Future<void> showGroupEmptyFallbackOptions(
  BuildContext context,
  WidgetRef ref,
) async {
  final profileId = ProfileIdProvider.of(context)!.profileId;
  final res = await Navigator.of(context).push(
    PagedSheetRoute(
      builder: (context) => Consumer(
        builder: (_, ref, _) {
          final proxies = ref.watch(
            customProfileDataProvider(
              profileId,
            ).select((data) => data?.namedProxies ?? const <String>{}),
          );
          return SelectionSheet<String>(
            title: context.appLocalizations.emptyFallback,
            sections: [
              SelectionSection(
                label: context.appLocalizations.basicStrategy,
                items: reservedProxyNames.toList(),
              ),
              SelectionSection(
                label: context.appLocalizations.proxies,
                items: proxies.toList(),
              ),
            ],
            labelBuilder: (item) => item,
            selectedOf: (ref) =>
                ref.watch(proxyGroupProvider.select(emptyFallbackOf)),
            onSelected: (item) => Navigator.of(context).pop(item),
          );
        },
      ),
    ),
  );
  if (res == null) {
    return;
  }
  ref
      .read(proxyGroupProvider.notifier)
      .update((state) => state.copyWith(emptyFallback: res));
}

Future<void> showGroupDefaultSelectedOptions(
  BuildContext context,
  WidgetRef ref,
) async {
  final res = await Navigator.of(context).push(
    PagedSheetRoute(
      builder: (context) => Consumer(
        builder: (_, ref, _) {
          final appLocalizations = context.appLocalizations;
          final proxies = ref.watch(
            proxyGroupProvider.select((state) => state.proxies),
          );
          return SelectionSheet<String>(
            title: appLocalizations.defaultSelected,
            sections: [
              const SelectionSection(items: ['']),
              SelectionSection(
                label: appLocalizations.proxies,
                items: proxies ?? const [],
              ),
            ],
            labelBuilder: (item) =>
                item.isEmpty ? appLocalizations.defaultText : item,
            selectedOf: (ref) => ref.watch(
              proxyGroupProvider.select((state) => state.defaultSelected ?? ''),
            ),
            onSelected: (item) => Navigator.of(context).pop(item),
          );
        },
      ),
    ),
  );
  if (res == null) {
    return;
  }
  ref
      .read(proxyGroupProvider.notifier)
      .update((state) => state.copyWith(defaultSelected: res));
}

Future<void> showGroupIconPicker(
  BuildContext context,
  WidgetRef ref,
  String? icon,
) async {
  final groupName = ref.read(proxyGroupProvider).name;
  final value = await Navigator.of(context).push<String>(
    PagedSheetRoute(
      builder: (context) => IconPickerView(value: icon, groupName: groupName),
    ),
  );
  if (value == null) {
    return;
  }
  ref
      .read(proxyGroupProvider.notifier)
      .update((state) => state.copyWith(icon: value.value));
}

class GroupNumberFieldRow extends ConsumerWidget {
  final String title;
  final int? value;
  final ProxyGroup Function(ProxyGroup state, int? value) apply;
  final Widget leading;
  final String? suffix;

  const GroupNumberFieldRow({
    super.key,
    required this.title,
    required this.value,
    required this.apply,
    required this.leading,
    this.suffix,
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final field = FormRowTextField(
      keyboardType: TextInputType.number,
      inputFormatters: TextInputLimits.digitsOnly(TextInputLimits.number),
      initialValue: value?.toString(),
      onChanged: (value) {
        ref
            .read(proxyGroupProvider.notifier)
            .update((state) => apply(state, int.tryParse(value)));
      },
      hintText: appLocalizations.optional,
    );
    final suffix = this.suffix;
    return FormRow(
      title: title,
      leading: leading,
      trailing: suffix == null
          ? field
          : Row(
              mainAxisSize: MainAxisSize.min,
              spacing: 4,
              children: [
                Flexible(child: field),
                Text(suffix, style: AppTextStyle.subheadline.of(context)),
              ],
            ),
    );
  }
}

class GroupUrlFieldRow extends ConsumerWidget {
  final String? url;
  final Widget leading;

  const GroupUrlFieldRow({super.key, required this.url, required this.leading});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    return FormRow(
      title: appLocalizations.testUrl,
      leading: leading,
      trailing: FormRowTextField(
        keyboardType: TextInputType.url,
        autocorrect: false,
        enableIMEPersonalizedLearning: false,
        inputFormatters: TextInputLimits.limit(TextInputLimits.url),
        initialValue: url,
        onChanged: (value) {
          ref
              .read(proxyGroupProvider.notifier)
              .update(
                (state) => state.copyWith(url: value.isEmpty ? null : value),
              );
        },
        hintText: appLocalizations.optional,
      ),
    );
  }
}

class GroupPickerFieldRow extends StatelessWidget {
  final String title;
  final String value;
  final VoidCallback onPressed;
  final Widget leading;
  final List<CustomIssue> issues;

  const GroupPickerFieldRow({
    super.key,
    required this.title,
    required this.value,
    required this.onPressed,
    required this.leading,
    this.issues = const [],
  });

  @override
  Widget build(BuildContext context) {
    final invalid = issues.isNotEmpty;
    return FormRow(
      invalid: invalid,
      leading: leading,
      title: title,
      onPressed: onPressed,
      trailing: Row(
        spacing: 2,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (invalid) CustomIssueButton(issues: issues),
          Flexible(
            child: Text(value, maxLines: 1, overflow: TextOverflow.ellipsis),
          ),
          const GlyphIcon(AppGlyphs.chevronForward),
        ],
      ),
    );
  }
}

class GroupSwitchFieldRow extends StatelessWidget {
  final String title;
  final bool value;
  final Widget leading;
  final VoidCallback onToggle;

  const GroupSwitchFieldRow({
    super.key,
    required this.title,
    required this.value,
    required this.leading,
    required this.onToggle,
  });

  @override
  Widget build(BuildContext context) {
    return FormRow(
      title: title,
      leading: leading,
      onPressed: onToggle,
      trailing: Switch(value: value, onChanged: (_) => onToggle()),
    );
  }
}

class GroupExpectedStatusFieldRow extends ConsumerWidget {
  final String? expectedStatus;
  final Widget leading;

  const GroupExpectedStatusFieldRow({
    super.key,
    required this.expectedStatus,
    required this.leading,
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    return FormRow(
      title: appLocalizations.expectedStatus,
      leading: leading,
      trailing: FormRowTextField(
        initialValue: expectedStatus,
        autocorrect: false,
        enableIMEPersonalizedLearning: false,
        inputFormatters: TextInputLimits.limit(TextInputLimits.status),
        onChanged: (value) {
          ref
              .read(proxyGroupProvider.notifier)
              .update(
                (state) => state.copyWith(
                  expectedStatus: value.isEmpty ? null : value,
                ),
              );
        },
        hintText: appLocalizations.optional,
      ),
    );
  }
}

class GroupTypeFieldRow extends StatelessWidget {
  final GroupType type;
  final VoidCallback onPressed;

  const GroupTypeFieldRow({
    super.key,
    required this.type,
    required this.onPressed,
  });

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    return FormRow(
      title: appLocalizations.proxyType,
      onPressed: onPressed,
      trailing: Row(
        spacing: 2,
        mainAxisSize: MainAxisSize.min,
        children: [
          Flexible(
            child: Text(
              type.name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
          ),
          const GlyphIcon(AppGlyphs.chevronForward),
        ],
      ),
    );
  }
}

class GroupIconFieldRow extends StatelessWidget {
  final String? icon;
  final VoidCallback onPressed;

  const GroupIconFieldRow({
    super.key,
    required this.icon,
    required this.onPressed,
  });

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final src = icon?.value;
    return FormRow(
      title: appLocalizations.icon,
      onPressed: onPressed,
      trailing: Row(
        spacing: 2,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (src != null)
            SizedBox.square(
              dimension: 28,
              child: IconTheme.merge(
                data: const IconThemeData(size: 28),
                child: CommonTargetIcon(src: src),
              ),
            )
          else
            Text(
              appLocalizations.optional,
              style: context.listTitleStyle.copyWith(
                color: context.colorScheme.onSurfaceVariant,
              ),
            ),
          const GlyphIcon(AppGlyphs.chevronForward),
        ],
      ),
    );
  }
}

class GroupNameFieldRow extends ConsumerWidget {
  final String name;
  final bool invalid;
  final VoidCallback onSubmitted;

  const GroupNameFieldRow({
    super.key,
    required this.name,
    required this.onSubmitted,
    this.invalid = false,
  });

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    return FormRow(
      invalid: invalid,
      title: appLocalizations.name,
      trailing: FormRowTextField(
        initialValue: name,
        keyboardType: TextInputType.name,
        inputFormatters: TextInputLimits.policyName(TextInputLimits.groupName),
        onChanged: (value) {
          ref
              .read(proxyGroupProvider.notifier)
              .update((state) => state.copyWith(name: value));
        },
        onFieldSubmitted: (_) => onSubmitted(),
        hintText: appLocalizations.inputProxyGroupName,
      ),
    );
  }
}
