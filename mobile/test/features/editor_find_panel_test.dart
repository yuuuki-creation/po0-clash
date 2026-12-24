import 'package:code_forge/code_forge.dart';
import 'package:fl_clash/pages/editor_find_panel.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/host_scaffold.dart';
import '../helpers/test_app.dart';
import '../plugins/code_forge/support.dart';

void main() {
  setUpAll(initEditorNative);

  testWidgets('the keyboard helps with a search but not with a replacement', (
    tester,
  ) async {
    final finder = FindController(CodeForgeController());
    addTearDown(finder.dispose);
    finder.toggleReplaceMode();

    await tester.pumpWidget(
      TestApp(
        child: HostScaffold(
          body: FindPanel(controller: finder, readOnly: false),
        ),
      ),
    );

    for (final (input, helped) in [
      (finder.findInputController, true),
      (finder.replaceInputController, false),
    ]) {
      final field = tester
          .widgetList<EditableText>(find.byType(EditableText))
          .singleWhere((field) => field.controller == input);
      expect(field.autocorrect, helped);
      expect(field.enableIMEPersonalizedLearning, helped);
    }
  });
}
