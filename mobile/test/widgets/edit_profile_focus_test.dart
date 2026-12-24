import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:code_forge/code_forge.dart' show CodeForgeControllerEditing;
import 'package:file_picker/file_picker.dart';
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/core/api/dto.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/form/form.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/pages/editor.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/views/profiles/edit.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mocktail/mocktail.dart' show when;
import 'package:package_info_plus/package_info_plus.dart';
import 'package:path/path.dart' show join;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../helpers/app_paths.dart';
import '../helpers/context_menu.dart';
import '../helpers/core_mocks.dart';
import '../plugins/code_forge/support.dart' show initEditorNative;
import '../helpers/test_app.dart';
import '../helpers/test_profiles.dart';
import '../helpers/host_scaffold.dart';

final class _Upload extends PlatformFile {
  @override
  Future<Uint8List> readAsBytes() async => utf8.encode('mixed-port: 9000');

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _Picker extends FilePickerPlatform {
  @override
  Future<PlatformFile?> pickFile({
    String? dialogTitle,
    String? initialDirectory,
    FileType type = FileType.any,
    List<String>? allowedExtensions,
    Function(FilePickerStatus)? onFileLoading,
    int compressionQuality = 0,
    AndroidOptions androidOptions = const AndroidOptions(),
    DarwinOptions darwinOptions = const DarwinOptions(),
    WindowsOptions windowsOptions = const WindowsOptions(),
    LinuxOptions linuxOptions = const LinuxOptions(),
    WebOptions webOptions = const WebOptions(),
  }) async => _Upload();
}

/// The edit page disposes the profile by scheduling an auto-apply; keep that a
/// no-op so the setup machinery never runs in a widget test.
class _NoopSetupAction extends SetupAction {
  @override
  void autoApplyProfile() {}
}

Profile _urlProfile() =>
    Profile.normal(label: 'test', url: 'https://example.com/sub');

/// Pumps [EditProfileView] inside a page route (as `showExtend` does), with an
/// outside focus node so escape behavior can be asserted.
Future<FocusNode> pumpEditProfile(
  WidgetTester tester, {
  Profile? profile,
  List<Override> overrides = const [],
  Future<FileInfo?> Function(Profile profile)? fileInfoReader,
  bool readsDisk = false,
}) async {
  tester.view.physicalSize = const Size(900, 800);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);

  final container = ProviderContainer(
    overrides: [
      setupActionProvider.overrideWith(() => _NoopSetupAction()),
      ...overrides,
    ],
  );
  addTearDown(container.dispose);
  // Unmount the widget tree before the container is disposed so State.dispose
  // (which reads a provider) runs against a live container. Teardowns run LIFO,
  // so this must be registered after `container.dispose`.
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox());
  });
  globalState.container = container;
  container.read(viewSizeProvider.notifier).value = const Size(900, 800);

  final outsideFocus = FocusNode();
  addTearDown(outsideFocus.dispose);

  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: HostApp(
        navigatorKey: globalState.navigatorKey,
        builder: (context, child) {
          return wrapAppScopes(context, child!);
        },
        home: HostScaffold(
          body: Column(
            children: [
              Focus(focusNode: outsideFocus, child: const SizedBox()),
              Expanded(
                child: Navigator(
                  pages: [
                    const RootPage(child: SizedBox.shrink()),
                    RootPage(
                      child: Builder(
                        builder: (context) => HostScaffold(
                          body: EditProfileView(
                            profile: profile ?? _urlProfile(),
                            fileInfoReader: readsDisk
                                ? null
                                : fileInfoReader ??
                                      (_) async => FileInfo(
                                        size: 0,
                                        lastModified: DateTime.utc(
                                          2026,
                                          11,
                                          21,
                                          8,
                                        ),
                                      ),
                          ),
                        ),
                      ),
                    ),
                  ],
                  onDidRemovePage: (_) {},
                ),
              ),
            ],
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump();

  outsideFocus.requestFocus();
  await tester.pump();
  return outsideFocus;
}

bool _isInAppBar() {
  final context = FocusManager.instance.primaryFocus?.context;
  return context?.findAncestorWidgetOfExactType<AppBar>() != null;
}

bool _isTextFieldFocused() {
  final context = FocusManager.instance.primaryFocus?.context;
  return context?.findAncestorWidgetOfExactType<EditableText>() != null;
}

void main() {
  group('profile draft', () {
    const profile = Profile(
      id: 7,
      label: 'Local',
      autoUpdateDuration: Duration.zero,
    );
    late File file;

    setUp(() async {
      final home = Directory.systemTemp.createTempSync('profile-draft-');
      addTearDown(() => home.deleteSync(recursive: true));
      await useAppPaths(home);
      await initEditorNative();
      file = await profile.file;
      file
        ..createSync(recursive: true)
        ..writeAsStringSync('mixed-port: 7890');
      final picker = FilePickerPlatform.instance;
      addTearDown(() => FilePickerPlatform.instance = picker);
      FilePickerPlatform.instance = _Picker();
    });

    testWidgets('edits the upload and saves it over the disk copy', (
      tester,
    ) async {
      final mocks = coreMocks();
      when(
        () => mocks.api.checkFile(),
      ).thenAnswer((_) async => const ProfilePreview());
      await pumpEditProfile(
        tester,
        profile: profile,
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          coreHandlerProvider.overrideWithValue(mocks.controller),
        ],
      );
      await tester.pumpAndSettle();
      final row = find.text(currentAppLocalizations.profile);
      await rightClick(tester, row);
      await tester.pumpAndSettle();
      await tester.tap(find.text(currentAppLocalizations.upload));
      await tester.pumpAndSettle();
      await tester.tap(row);

      Future<void> pumpUntil(bool Function() ready) async {
        for (var i = 0; i < 100 && !ready(); i++) {
          await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 10)),
          );
          await tester.pump(const Duration(milliseconds: 100));
        }
        expect(ready(), isTrue);
      }

      final view = find.byType(EditorView);
      String? loaded() => view.evaluate().isEmpty
          ? null
          : tester.state<EditorViewState>(view).controller?.text;
      await pumpUntil(() => loaded() != null);
      expect(loaded(), 'mixed-port: 9000');
      final page = find.byType(EditorPage);
      final edited = '${loaded()}\nmode: rule';
      tester.state<EditorViewState>(view).controller!.replaceText(edited);
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: page,
          matching: find.byTooltip(currentAppLocalizations.save),
        ),
      );
      await pumpUntil(() => page.evaluate().isEmpty);
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip(currentAppLocalizations.save));
      await pumpUntil(
        () =>
            globalState.container
                .read(profilesProvider)
                .single
                .lastUpdateDate !=
            null,
      );
      expect(file.readAsStringSync(), edited);
    });
  });

  group('a subscription', () {
    late Directory home;
    // Asking the profile for its file would wait on the disk mid-test.
    File configOf(Profile profile) =>
        File(join(home.path, profilesDirectoryName, '${profile.id}.yaml'));

    setUp(() async {
      home = Directory.systemTemp.createTempSync('profile-remote-');
      addTearDown(() => home.deleteSync(recursive: true));
      await useAppPaths(home);
      globalState.packageInfo = PackageInfo(
        appName: 'FlClash',
        packageName: 'com.follow.clash',
        version: '1.0.0',
        buildNumber: '1',
      );
    });

    testWidgets('F2209 without a config gets none from being looked at', (
      tester,
    ) async {
      final profile = _urlProfile();
      await pumpEditProfile(tester, profile: profile, readsDisk: true);
      for (var i = 0; i < 5; i++) {
        await tester.runAsync(
          () => Future<void>.delayed(const Duration(milliseconds: 10)),
        );
        await tester.pump(const Duration(milliseconds: 100));
      }
      expect(configOf(profile).existsSync(), isFalse);
      expect(find.text(currentAppLocalizations.profile), findsOneWidget);
    });

    testWidgets('F2207 keeps an upload saved while it was downloading', (
      tester,
    ) async {
      final overrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = overrides);
      final picker = FilePickerPlatform.instance;
      addTearDown(() => FilePickerPlatform.instance = picker);
      FilePickerPlatform.instance = _Picker();
      final mocks = coreMocks();
      when(
        () => mocks.api.checkFile(),
      ).thenAnswer((_) async => const ProfilePreview());
      // Made where the real clock runs, or completing them waits on a pump.
      late final Completer<void> arrived;
      late final Completer<void> release;
      final server = (await tester.runAsync(() async {
        arrived = Completer<void>();
        release = Completer<void>();
        final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
        server.listen((request) async {
          arrived.complete();
          await release.future;
          request.response.write('mixed-port: 1');
          await request.response.close();
        });
        return server;
      }))!;
      addTearDown(() => server.close(force: true));
      final profile = Profile(
        id: 8,
        label: 'Remote',
        url: 'http://127.0.0.1:${server.port}/u',
        type: ProfileType.url,
        autoUpdate: false,
        autoUpdateDuration: Duration.zero,
      );
      final file = configOf(profile)
        ..createSync(recursive: true)
        ..writeAsStringSync('mixed-port: 7890');
      await pumpEditProfile(
        tester,
        profile: profile,
        overrides: [
          profilesProvider.overrideWith(() => TestProfiles([profile])),
          coreHandlerProvider.overrideWithValue(mocks.controller),
          currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
        ],
      );
      final container = globalState.container;
      // The download keeps its spinner turning, so nothing ever settles.
      Future<void> settle() async {
        for (var i = 0; i < 4; i++) {
          await tester.pump(const Duration(milliseconds: 300));
        }
      }

      late Future<void> downloading;
      await tester.runAsync(() async {
        downloading = container
            .read(profilesActionProvider.notifier)
            .updateProfile(profile);
        await arrived.future;
      });
      await settle();
      await rightClick(tester, find.text(currentAppLocalizations.profile));
      await settle();
      await tester.tap(find.text(currentAppLocalizations.upload));
      await settle();
      await tester.tap(find.byTooltip(currentAppLocalizations.save));
      for (
        var i = 0;
        i < 100 && container.read(profilesProvider).single == profile;
        i++
      ) {
        await tester.runAsync(
          () => Future<void>.delayed(const Duration(milliseconds: 10)),
        );
        await tester.pump(const Duration(milliseconds: 100));
      }
      expect(file.readAsStringSync(), 'mixed-port: 9000');
      await tester.runAsync(() async {
        release.complete();
        await downloading;
      });
      await tester.pump(const Duration(seconds: 1));

      expect(file.readAsStringSync(), 'mixed-port: 9000');
    });
  });

  testWidgets('tabbing into the edit page reaches the form past its bar', (
    tester,
  ) async {
    final outsideFocus = await pumpEditProfile(tester);
    expect(FocusManager.instance.primaryFocus, outsideFocus);

    for (var i = 0; i < 4 && !_isTextFieldFocused(); i++) {
      if (i > 0) {
        expect(_isInAppBar(), isTrue);
      }
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
    }
    expect(_isTextFieldFocused(), isTrue);
    expect(find.byTooltip('Save'), findsOneWidget);
  });

  testWidgets(
    'the profile file row shows its size and update time without chips',
    (tester) async {
      await pumpEditProfile(tester);
      await tester.pump(commonDuration);
      final row = find.widgetWithText(
        DecorationListItem,
        currentAppLocalizations.profile,
      );
      expect(row, findsOneWidget);
      expect(
        find.descendant(of: row, matching: find.byType(LastUpdateTimeText)),
        findsOneWidget,
      );
      expect(
        find.descendant(of: row, matching: find.text(0.traffic.show)),
        findsOneWidget,
      );
    },
  );

  testWidgets('the keyboard neither corrects nor learns the subscription url', (
    tester,
  ) async {
    await pumpEditProfile(tester);

    final url = tester.widget<EditableText>(
      find.descendant(
        of: find.widgetWithText(FormRow, currentAppLocalizations.url),
        matching: find.byType(EditableText),
      ),
    );
    expect(url.autocorrect, isFalse);
    expect(url.enableIMEPersonalizedLearning, isFalse);
  });

  testWidgets('saving with auto update off ignores an emptied interval', (
    tester,
  ) async {
    final profile = _urlProfile();
    await pumpEditProfile(
      tester,
      profile: profile,
      overrides: [
        profilesProvider.overrideWith(() => TestProfiles([profile])),
      ],
    );
    final interval = find.byWidgetPredicate(
      (widget) =>
          widget is TextField &&
          widget.controller?.text == '${profile.autoUpdateDuration.inMinutes}',
    );

    await tester.enterText(interval, '');
    await tester.tap(
      find.descendant(
        of: find.widgetWithText(FormRow, 'Auto update'),
        matching: find.byType(Switch),
      ),
    );
    await tester.pump();
    await tester.tap(find.byTooltip('Save'));
    await tester.pump();

    expect(tester.takeException(), isNull);
    final saved = globalState.container.read(profilesProvider).single;
    expect(saved.autoUpdate, isFalse);
    expect(saved.autoUpdateDuration, profile.autoUpdateDuration);
  });
}
