import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/features/features.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/prism_ui.dart';

import '../helpers/glyph_finders.dart';
import '../helpers/module_reads.dart';
import '../helpers/test_app.dart';
import '../plugins/code_forge/support.dart' show initEditorNative;

class _SavingModule extends MitmModulesAction {
  _SavingModule({this.gate});

  final Completer<void>? gate;
  final created = <String>[];

  @override
  Future<MitmModule> create(String text) async {
    if (gate != null) {
      await gate!.future;
    }
    created.add(text);
    return MitmModule(
      id: 21,
      name: 'Edited',
      enabled: false,
      accepted: null,
      scripts: 1,
      lastUpdateTime: DateTime(2026),
    );
  }
}

class _EditorLauncher extends ConsumerWidget {
  const _EditorLauncher();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    return TextButton(
      onPressed: () =>
          openMitmModuleEditor(context, ref, edit: (text) => '$text\n# edited'),
      child: const Text('open'),
    );
  }
}

void main() {
  setUpAll(initEditorNative);

  Future<void> pumpUntilSaveEnabled(WidgetTester tester) async {
    final saveButton = find.widgetWithGlyph(IconButton, AppGlyphs.check);
    for (var i = 0; i < 60; i++) {
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 20)),
      );
      await tester.pump(const Duration(milliseconds: 50));
      if (saveButton.evaluate().isNotEmpty &&
          tester.widget<IconButton>(saveButton).onPressed != null) {
        return;
      }
    }
    fail('timed out waiting for enabled save button');
  }

  testWidgets(
    'saving a module asks for consent when the saved module awaits it',
    (tester) async {
      const size = Size(1200, 1000);
      tester.view.physicalSize = size;
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final action = _SavingModule();
      late ModalRoute<dynamic> route;
      bool? activeAtConsent;
      final container = ProviderContainer(
        overrides: [
          mitmModulesActionProvider.overrideWith(() => action),
          mitmModuleContentProvider(21).overrideWithBuild((_, _) async {
            activeAtConsent = route.isActive;
            return moduleDetails(
              '',
              moduleRead(asksConsent: true, declaredScripts: const [1]),
            );
          }),
        ],
      );
      addTearDown(container.dispose);
      globalState.container = container;
      container.read(viewSizeProvider.notifier).update((_) => size);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const TestApp(child: _EditorLauncher()),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.text('open'));
      await pumpUntilSaveEnabled(tester);

      final save = find.widgetWithGlyph(IconButton, AppGlyphs.check);
      route = ModalRoute.of(tester.element(save))!;
      await tester.tap(save);
      await tester.pumpAndSettle();

      expect(action.created, hasLength(1));
      expect(activeAtConsent, isFalse);
      expect(
        find.text(currentAppLocalizations.mitmModuleRiskTitle),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);

      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets('skips consent without throwing if opener unmounts before save', (
    tester,
  ) async {
    const size = Size(1200, 1000);
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final gate = Completer<void>();
    final visible = ValueNotifier(true);
    addTearDown(visible.dispose);
    final action = _SavingModule(gate: gate);
    final container = ProviderContainer(
      overrides: [
        mitmModulesActionProvider.overrideWith(() => action),
        mitmModuleContentProvider(21).overrideWithBuild(
          (_, _) async => moduleDetails(
            '',
            moduleRead(asksConsent: true, declaredScripts: const [1]),
          ),
        ),
      ],
    );
    addTearDown(container.dispose);
    globalState.container = container;
    container.read(viewSizeProvider.notifier).update((_) => size);

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: TestApp(
          child: ValueListenableBuilder<bool>(
            valueListenable: visible,
            builder: (_, shown, _) =>
                shown ? const _EditorLauncher() : const SizedBox.shrink(),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('open'));
    await pumpUntilSaveEnabled(tester);

    await tester.tap(find.widgetWithGlyph(IconButton, AppGlyphs.check));
    await tester.pump();
    visible.value = false;
    await tester.pump();

    gate.complete();
    await tester.pumpAndSettle();

    expect(action.created, hasLength(1));
    expect(tester.takeException(), isNull);
    expect(find.byType(AlertDialog), findsNothing);
    expect(
      find.text(currentAppLocalizations.mitmModuleRiskTitle),
      findsNothing,
    );

    await tester.pumpWidget(const SizedBox.shrink());
  });
}
