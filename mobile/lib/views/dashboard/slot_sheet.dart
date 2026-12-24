import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'edit.dart';
import 'grid.dart';
import 'layout.dart';
import 'style.dart';
import 'widget_registry.dart';
import 'widgets/card.dart';

const _sheetInset = 16.0;
const _pairColumnMin = 240.0;

/// Offers the cards no cell of the four column grid shows, drawn as the grid
/// would draw them, to take the place of the card in [slot].
Future<void> showDashboardSlotSheet(
  BuildContext context, {
  required int slot,
}) => showDashboardEditorSheet(context, DashboardSlotSheet(slot: slot));

class DashboardSlotSheet extends ConsumerWidget {
  const DashboardSlotSheet({super.key, required this.slot});

  final int slot;

  void _replace(BuildContext context, WidgetRef ref, DashboardWidget card) {
    ref
        .read(appSettingProvider.notifier)
        .update(
          (state) => state.copyWith(
            dashboardSlots: [...state.dashboardSlots]..[slot] = card,
          ),
        );
    Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final slots = ref.watch(
      appSettingProvider.select((state) => state.dashboardSlots),
    );
    final candidates = [
      for (final card in dashboardSlotWidgets)
        if (!slots.contains(card)) card,
    ];
    final height = DashboardRowHeights.of(context).middle;
    final gap = cardSpacingOf(context, ref.watch(viewModeProvider));
    final shape = AppShape.all(
      dashboardCardRadius(DashboardDensityScope.of(context)),
    );
    return Scaffold(
      backgroundColor: DashboardColors.of(context).page,
      title: context.appLocalizations.dashboardReplaceCard(
        slots[slot].label(context),
      ),
      body: SingleChildScrollView(
        padding: EdgeInsets.fromLTRB(
          _sheetInset,
          context.contentTopPadding,
          _sheetInset,
          _sheetInset + context.bottomInset,
        ),
        child: WidthBuilder(
          builder: (context, width) {
            final columns = width >= _pairColumnMin * 2 + gap ? 2 : 1;
            final cell = (width - gap * (columns - 1)) / columns;
            return Wrap(
              spacing: gap,
              runSpacing: gap,
              children: [
                for (final card in candidates)
                  SizedBox(
                    width: cell,
                    height: height,
                    child: Stack(
                      fit: StackFit.expand,
                      children: [
                        ExcludeSemantics(
                          child: AbsorbPointer(
                            child: RepaintBoundary(
                              child: card.gridCard(gap: gap),
                            ),
                          ),
                        ),
                        PressSurface(
                          fill: Colors.transparent,
                          shape: shape,
                          onPressed: () => _replace(context, ref, card),
                          childFills: true,
                          child: Semantics(
                            label: card.label(context),
                            child: const SizedBox.expand(),
                          ),
                        ),
                      ],
                    ),
                  ),
              ],
            );
          },
        ),
      ),
    );
  }
}
