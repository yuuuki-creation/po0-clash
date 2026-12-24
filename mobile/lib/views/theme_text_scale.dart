import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'theme_color.dart';

class ThemeTextScaleItem extends ConsumerStatefulWidget {
  const ThemeTextScaleItem({super.key});

  static const _step = 0.05;

  @override
  ConsumerState<ThemeTextScaleItem> createState() => _ThemeTextScaleItemState();
}

class _ThemeTextScaleItemState extends ConsumerState<ThemeTextScaleItem> {
  double? _draft;

  void _update(TextScale Function(TextScale textScale) update) {
    setState(() => _draft = null);
    ref
        .read(themeSettingProvider.notifier)
        .update((state) => state.copyWith(textScale: update(state.textScale)));
  }

  Widget _buildPreviewRow(
    BuildContext context, {
    required double scale,
    required String percent,
    required SurfaceLevel level,
  }) {
    final appLocalizations = context.appLocalizations;
    final colorScheme = context.colorScheme;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 12,
      children: [
        Expanded(
          child: AnimatedSize(
            duration: const Duration(milliseconds: 200),
            curve: Curves.easeOutCubic,
            alignment: Alignment.topLeft,
            child: MediaQuery(
              data: MediaQuery.of(
                context,
              ).copyWith(textScaler: TextScaler.linear(scale)),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text('Aa', style: AppTextStyle.title3.of(context)),
                  Text(
                    appLocalizations.textScalePreview,
                    style: AppTextStyle.subheadline
                        .of(context)
                        .copyWith(color: colorScheme.onSurfaceVariant),
                  ),
                ],
              ),
            ),
          ),
        ),
        Container(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
          decoration: ShapeDecoration(
            color: level.next.colorOf(colorScheme),
            shape: AppShape.full,
          ),
          child: Text(
            percent,
            style: AppTextStyle.subheadline
                .of(context, emphasized: true)
                .copyWith(
                  color: colorScheme.onSurfaceVariant,
                  fontFeatures: const [FontFeature.tabularFigures()],
                ),
          ),
        ),
      ],
    );
  }

  Widget _buildSliderRow(
    BuildContext context, {
    required TextScale textScale,
    required double scale,
    required String percent,
    required int divisions,
  }) {
    final colorScheme = context.colorScheme;
    return MediaQuery.withNoTextScaling(
      child: Row(
        spacing: 12,
        children: [
          ExcludeSemantics(
            child: Text(
              'A',
              style: AppTextStyle.footnote
                  .of(context)
                  .copyWith(color: colorScheme.onSurfaceVariant),
            ),
          ),
          Expanded(
            child: Slider(
              min: minTextScale,
              max: maxTextScale,
              divisions: divisions,
              value: scale,
              label: percent,
              onChanged: textScale.enable
                  ? (value) => setState(() => _draft = value)
                  : null,
              onChangeEnd: (value) =>
                  _update((state) => state.copyWith(scale: value)),
            ),
          ),
          ExcludeSemantics(
            child: Text(
              'A',
              style: AppTextStyle.title2
                  .of(context)
                  .copyWith(color: colorScheme.onSurfaceVariant),
            ),
          ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final colorScheme = context.colorScheme;
    final textScale = ref.watch(
      themeSettingProvider.select((state) => state.textScale),
    );
    final systemScale = systemTextScaleOf(
      context,
    ).clamp(minTextScale, maxTextScale).toDouble();
    final scale = _draft ?? (textScale.enable ? textScale.scale : systemScale);
    final percent = scale.percentText;
    final level = context.raisedSurfaceLevel;
    final divisions = ((maxTextScale - minTextScale) / ThemeTextScaleItem._step)
        .round();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        InfoHeader(
          info: Info(
            label: appLocalizations.textScale,
            glyph: AppGlyphs.textSize,
          ),
          actions: [
            if (textScale.enable && textScale.scale != 1)
              themeResetAction(
                context,
                onPressed: () => _update((state) => state.copyWith(scale: 1)),
              ),
          ],
        ),
        Padding(
          padding: context.listInsets.page(top: infoSectionContentGap),
          // Bottom up, so the control paints over the card and its lens's
          // shadow falls on it.
          child: Column(
            verticalDirection: VerticalDirection.up,
            spacing: segmentedControlOverhangY,
            children: [
              Container(
                padding: EdgeInsets.all(
                  context.listInsets.leading,
                ).copyWith(bottom: infoSectionContentGap),
                decoration: ShapeDecoration(
                  color: level.colorOf(colorScheme),
                  shape: AppShape.lg,
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    _buildPreviewRow(
                      context,
                      scale: scale,
                      percent: percent,
                      level: level,
                    ),
                    const SizedBox(height: 8),
                    _buildSliderRow(
                      context,
                      textScale: textScale,
                      scale: scale,
                      percent: percent,
                      divisions: divisions,
                    ),
                  ],
                ),
              ),
              SegmentedControl<bool>(
                segments: [
                  (false, appLocalizations.followSystem),
                  (true, appLocalizations.custom),
                ],
                value: textScale.enable,
                onChanged: (value) =>
                    _update((state) => state.copyWith(enable: value)),
              ),
            ],
          ),
        ),
      ],
    );
  }
}
