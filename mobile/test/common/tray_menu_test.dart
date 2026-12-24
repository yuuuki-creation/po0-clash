import 'dart:io';

import 'package:fl_clash/common/app_localizations.dart';
import 'package:fl_clash/common/app_ports.dart';
import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/common/l10n_labels.dart';
import 'package:fl_clash/common/tray.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/providers/app.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/providers/database.dart';
import 'package:fl_clash/providers/state.dart';
import 'package:fl_clash/state.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:riverpod/riverpod.dart';
import 'package:native/tray.dart';

import '../helpers/app_paths.dart';
import '../helpers/fake_tray_host.dart';
import '../helpers/test_profiles.dart';

const _proxyGroup = Group(
  name: 'Proxy',
  type: GroupType.Selector,
  all: [
    Proxy(name: 'A', type: 'Direct'),
    Proxy(name: 'B', type: 'Direct'),
    Proxy(name: 'C', type: 'Direct'),
  ],
);

HotKeyAction _bind(HotAction action, PhysicalKeyboardKey key) {
  return HotKeyAction(
    action: action,
    key: key.usbHidUsage,
    modifiers: const {KeyboardModifier.control, KeyboardModifier.shift},
  );
}

TrayState _trayState({
  bool isStart = false,
  bool tunEnable = false,
  bool systemProxy = false,
  bool autoLaunch = false,
  bool showTrayTitle = false,
  bool monochromeTrayIcon = true,
  bool developerBuild = false,
  Mode mode = Mode.rule,
  List<Group> groups = const [],
  Map<String, String> selectedNames = const {},
  Map<HotAction, HotKeyAction> hotKeys = const {},
}) {
  return TrayState(
    mode: mode,
    port: 7890,
    autoLaunch: autoLaunch,
    systemProxy: systemProxy,
    tunEnable: tunEnable,
    tunActive: tunEnable,
    isStart: isStart,
    groups: groups,
    selectedNames: selectedNames,
    showTrayTitle: showTrayTitle,
    monochromeTrayIcon: monochromeTrayIcon,
    developerBuild: developerBuild,
    hotKeys: hotKeys,
  );
}

Map<String, Object?> _describe(TrayItem item) {
  return {
    'id': item.id,
    'type': item.kind.name,
    'label': item.label,
    if (item.detail != null) 'detail': item.detail,
    'enabled': item.enabled,
    'checked': item.checked,
    'items': item.items.map(_describe).toList(),
  };
}

List<Map<String, Object?>> _items(TrayContent? content) {
  return content?.menu.map(_describe).toList() ?? const [];
}

Map<String, Object?> _item(TrayContent? content, String label) {
  return _items(content).firstWhere((item) => item['label'] == label);
}

List<String> _labels(TrayContent? content) {
  return _items(
    content,
  ).map((item) => item['label']).whereType<String>().toList();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late FakeTrayHost host;
  late ProviderContainer container;
  late AppTray tray;

  late Directory root;

  setUpAll(() async {
    root = Directory.systemTemp.createTempSync('tray_menu_test');
    await useAppPaths(root);
    loadAppLocalizations(const Locale('en'));
  });

  tearDownAll(() {
    // The shared system temp dir is not exclusively ours; another suite running
    // alongside this one can take the tree out from under the teardown, either
    // before the check or between the check and the delete.
    try {
      if (root.existsSync()) {
        root.deleteSync(recursive: true);
      }
    } on FileSystemException {
      return;
    }
  });

  setUp(() {
    debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
    host = FakeTrayHost();
    tray = AppTray.forPlatform(isMacOS: true, isWindows: false);
    container = ProviderContainer();
    Tray.instance.resetForTesting(host);
  });

  tearDown(() {
    container.dispose();
    debugDefaultTargetPlatformOverride = null;
  });

  TrayContent? showCall() => host.lastShown;

  Future<void> update(TrayState trayState, {AppTray? on}) {
    return (on ?? tray).update(
      trayState: trayState,
      traffic: const Traffic(),
      read: container.read,
    );
  }

  test(
    'SystemAction.updateTray builds the menu without reading itself',
    () async {
      globalState.container = container;
      trayPort = tray;
      addTearDown(() => trayPort = null);

      await container.read(systemActionProvider.notifier).updateTray();

      expect(showCall(), isNotNull);
      expect(_labels(showCall()), contains(currentAppLocalizations.exit));
    },
  );

  test('SystemAction.updateTray logs a tray the platform refuses, with its '
      'reason, rather than throwing', () async {
    globalState.container = container;
    trayPort = tray;
    addTearDown(() => trayPort = null);
    final wasAttached = globalState.isAttach;
    globalState.isAttach = true;
    addTearDown(() => globalState.isAttach = wasAttached);
    logPort = globalState.addLog;
    addTearDown(() => logPort = null);
    host.showFailure = 'no status notifier watcher';

    await container.read(systemActionProvider.notifier).updateTray();

    expect(
      container.read(logsProvider).list.map((log) => log.payload),
      contains(contains('no status notifier watcher')),
    );
  });

  test('SystemAction.updateTray logs a tray shown without its icon image, '
      'with the reason', () async {
    globalState.container = container;
    trayPort = tray;
    addTearDown(() => trayPort = null);
    final wasAttached = globalState.isAttach;
    globalState.isAttach = true;
    addTearDown(() => globalState.isAttach = wasAttached);
    logPort = globalState.addLog;
    addTearDown(() => logPort = null);
    host.imageMissing = 'status_2.png could not be loaded';

    await container.read(systemActionProvider.notifier).updateTray();

    expect(showCall(), isNotNull);
    expect(
      container
          .read(logsProvider)
          .list
          .where((log) => log.logLevel == LogLevel.error)
          .map((log) => log.payload),
      contains(contains('status_2.png could not be loaded')),
    );
  });

  test('builds the stopped menu without the running-only toggles', () async {
    await update(_trayState());

    final labels = _labels(showCall());
    final l10n = currentAppLocalizations;
    expect(labels, contains(l10n.show));
    expect(labels, contains(l10n.start));
    expect(labels, contains(l10n.autoLaunch));
    expect(labels, contains(l10n.copyEnvVar));
    expect(labels, contains(l10n.exit));
    expect(labels, isNot(contains(l10n.tun)));
    expect(labels, isNot(contains(l10n.systemProxy)));
  });

  test('adds TUN and system proxy toggles once the core is running', () async {
    await update(_trayState(isStart: true));

    final labels = _labels(showCall());
    final l10n = currentAppLocalizations;
    expect(labels, contains(l10n.stop), reason: 'start flips to stop');
    expect(labels, contains(l10n.tun));
    expect(labels, contains(l10n.systemProxy));
  });

  group('Developer build', () {
    test('keeps the full menu', () async {
      await update(_trayState(isStart: true, developerBuild: true));

      final labels = _labels(showCall());
      final l10n = currentAppLocalizations;
      expect(labels, contains(l10n.stop));
      expect(labels, contains(l10n.tun));
      expect(labels, contains(l10n.systemProxy));
      expect(labels, contains(l10n.copyEnvVar));
    });

    test('names the build in the tooltip and ships the bug icon', () async {
      await update(_trayState(isStart: true, developerBuild: true));

      final content = showCall()!;
      final l10n = currentAppLocalizations;
      expect(
        content.toolTip,
        '${l10n.developerAppTitle(appName)}\n${l10n.developerNoSystemChanges}',
      );
      expect(
        content.image.pngs.first,
        File('assets/images/tray/macos/status_4.png').readAsBytesSync(),
      );
    });
  });

  test('offers every outbound mode as a menu entry', () async {
    await update(_trayState(mode: Mode.global));

    final checkedModes = _items(showCall())
        .where((item) => item['checked'] == true)
        .map((item) => item['label'])
        .toList();
    expect(checkedModes, contains(currentAppLocalizations.global));
  });

  test('sends icon, tooltip and menu in a single show call', () async {
    await update(_trayState(isStart: true, tunEnable: true));

    expect(host.shown, hasLength(1));

    final content = host.shown.single;
    expect(content.toolTip, appName);
    expect(content.menu, isNotEmpty);
    expect(content.image.pngs, hasLength(Tray.variantScales.length));
    expect(content.image.pngs, everyElement(isNotEmpty));
    expect(content.image.template, isTrue);
  });

  test('ships the color status icon once monochrome is off', () async {
    await update(
      _trayState(isStart: true, tunEnable: true, monochromeTrayIcon: false),
    );

    final content = showCall()!;
    expect(content.image.template, isFalse);
    expect(
      content.image.pngs.first,
      File('assets/images/tray/unix/status_3.png').readAsBytesSync(),
    );
    expect(
      _item(showCall(), currentAppLocalizations.monochromeIcon)['checked'],
      isFalse,
    );
  });

  test('skips the platform call when the tray state is unchanged', () async {
    await update(_trayState(isStart: true));
    await update(_trayState(isStart: true));

    expect(host.shown, hasLength(1));
  });

  test('menu item ids are stable across identical rebuilds', () async {
    await update(_trayState());
    final first = _items(showCall()).map((item) => item['id']).toList();

    host = FakeTrayHost();
    Tray.instance.resetForTesting(host);

    await update(_trayState());
    final second = _items(showCall()).map((item) => item['id']).toList();

    expect(second, first);
    expect(first.first, 1024);
  });

  test('group submenus carry their proxies as nested items', () async {
    await update(
      _trayState(
        groups: [
          const Group(
            name: 'Proxy',
            type: GroupType.Selector,
            all: [Proxy(name: 'A', type: 'Direct')],
          ),
        ],
      ),
    );

    final submenu = _items(
      showCall(),
    ).firstWhere((item) => item['type'] == 'submenu');
    expect(submenu['label'], 'Proxy');
    final children = (submenu['items'] as List).cast<Map<String, Object?>>();
    expect(children.map((item) => item['label']), contains('A'));
  });

  group('a group larger than the submenu limit', () {
    Group groupOf(int count) => Group(
      name: 'Big',
      type: GroupType.Selector,
      all: [for (var i = 0; i < count; i++) Proxy(name: 'p$i', type: 'Direct')],
    );

    List<Map<String, Object?>> children(TrayContent? content) =>
        (_item(content, 'Big')['items'] as List).cast<Map<String, Object?>>();

    test('is listed whole up to the limit', () async {
      await update(
        _trayState(
          groups: [groupOf(trayGroupItemLimit)],
          selectedNames: {'Big': 'p0'},
        ),
      );

      final items = children(showCall());
      expect(items.map((item) => item['label']), [
        for (var i = 0; i < trayGroupItemLimit; i++) 'p$i',
      ]);
    });

    test(
      'lists the first proxies and a view-all entry past the limit',
      () async {
        await update(
          _trayState(groups: [groupOf(250)], selectedNames: {'Big': 'p3'}),
        );

        final items = children(showCall());
        expect(items, hasLength(trayGroupItemLimit + 2));
        expect(items.take(trayGroupItemLimit).map((item) => item['label']), [
          for (var i = 0; i < trayGroupItemLimit; i++) 'p$i',
        ]);
        expect(items[3]['checked'], isTrue);
        expect(items[trayGroupItemLimit]['type'], 'separator');
        expect(items.last['label'], currentAppLocalizations.viewAllInApp(250));
      },
    );

    test(
      'puts a selection beyond the limit first and keeps it checked',
      () async {
        await update(
          _trayState(groups: [groupOf(250)], selectedNames: {'Big': 'p200'}),
        );

        final items = children(showCall());
        expect(items.first['label'], 'p200');
        expect(items.first['checked'], isTrue);
        expect(items[1]['label'], 'p0');
        expect(items.where((item) => item['checked'] == true), hasLength(1));
        expect(items, hasLength(trayGroupItemLimit + 3));
      },
    );

    test('does not pin a selection the group no longer holds', () async {
      await update(
        _trayState(groups: [groupOf(250)], selectedNames: {'Big': 'gone'}),
      );

      expect(children(showCall()).first['label'], 'p0');
    });

    test('sends no row past the limit to the platform', () async {
      await update(_trayState(groups: [groupOf(200000)]));

      final labels = children(showCall()).map((item) => item['label']);
      expect(labels, isNot(contains('p100')));
      expect(labels, isNot(contains('p199999')));
    });

    test('skips the platform call while nothing changed', () async {
      await update(
        _trayState(groups: [groupOf(250)], selectedNames: {'Big': 'p200'}),
      );
      await update(
        _trayState(groups: [groupOf(250)], selectedNames: {'Big': 'p200'}),
      );

      expect(host.shown, hasLength(1));
    });

    test(
      'the view-all entry opens the proxies page and nothing more',
      () async {
        final profile = Profile.normal(
          label: 'p',
        ).copyWith(currentGroupName: 'Other', unfoldSet: {'Other'});
        container.dispose();
        container = ProviderContainer(
          overrides: [
            profilesProvider.overrideWith(() => TestProfiles([profile])),
            currentProfileIdProvider.overrideWithBuild((_, _) => profile.id),
          ],
        );
        await update(_trayState(groups: [groupOf(250)]));
        final viewAll = children(showCall()).last;

        host.emit(TraySignalKind.itemSelected, viewAll['id']! as int);
        await Future<void>.delayed(Duration.zero);

        expect(container.read(currentPageLabelProvider), PageLabel.proxies);
        final stored = container.read(profilesProvider).single;
        expect(stored.currentGroupName, 'Other');
        expect(stored.unfoldSet, {'Other'});
      },
    );
  });

  test('shows each bound hotkey dimmed beside its entry', () async {
    await update(
      _trayState(
        isStart: true,
        hotKeys: {
          HotAction.view: _bind(HotAction.view, PhysicalKeyboardKey.keyV),
          HotAction.globalMode: _bind(
            HotAction.globalMode,
            PhysicalKeyboardKey.keyG,
          ),
          HotAction.tun: _bind(HotAction.tun, PhysicalKeyboardKey.keyT),
        },
      ),
    );

    final l10n = currentAppLocalizations;
    final call = showCall();
    expect(_item(call, l10n.show)['detail'], '⌃⇧V');
    expect(_item(call, Mode.global.label)['detail'], '⌃⇧G');
    expect(_item(call, l10n.tun)['detail'], '⌃⇧T');
    expect(_item(call, l10n.exit), isNot(contains('detail')));
    expect(_item(call, Mode.rule.label), isNot(contains('detail')));
  });

  test(
    'group submenus show the delay of the selection and of each proxy',
    () async {
      container.dispose();
      container = ProviderContainer(
        overrides: [
          trayDelaysProvider.overrideWithValue(
            const TrayDelays(
              urlOf: {'Proxy': 'https://probe.test'},
              byUrl: {
                'https://probe.test': {'A': 120, 'B': -1, 'C': -2},
              },
            ),
          ),
        ],
      );
      const group = Group(
        name: 'Proxy',
        type: GroupType.Selector,
        all: [
          Proxy(name: 'A', type: 'Direct'),
          Proxy(name: 'B', type: 'Direct'),
          Proxy(name: 'C', type: 'Direct'),
          Proxy(name: 'D', type: 'Direct'),
        ],
      );
      await update(_trayState(groups: [group], selectedNames: {'Proxy': 'A'}));

      final submenu = _item(showCall(), 'Proxy');
      expect(submenu['detail'], '120');
      final children = (submenu['items'] as List).cast<Map<String, Object?>>();
      expect(children.map((item) => item['detail']), [
        '120',
        currentAppLocalizations.timeout,
        currentAppLocalizations.delayFailed,
        null,
      ]);
    },
  );

  test('a delay test entry follows the groups', () async {
    await update(
      _trayState(
        groups: [_proxyGroup],
        hotKeys: {
          HotAction.delayTest: _bind(
            HotAction.delayTest,
            PhysicalKeyboardKey.keyD,
          ),
        },
      ),
    );

    final items = _items(showCall());
    final index = items.indexWhere((item) => item['type'] == 'submenu');
    expect(items[index + 1]['label'], HotAction.delayTest.label);
    expect(items[index + 1]['detail'], '⌃⇧D');
  });

  group('a platform that is not macOS', () {
    late AppTray windows;

    setUp(() {
      windows = AppTray.forPlatform(isMacOS: false, isWindows: true);
    });

    test('gets a plain icon, no group submenus and no speed toggle', () async {
      await update(
        _trayState(
          isStart: true,
          groups: [
            const Group(
              name: 'Proxy',
              type: GroupType.Selector,
              all: [Proxy(name: 'A', type: 'Direct')],
            ),
          ],
        ),
        on: windows,
      );

      expect(showCall()!.image.template, isFalse);
      expect(
        _items(showCall()).where((item) => item['type'] == 'submenu'),
        isEmpty,
      );
      expect(
        _labels(showCall()),
        isNot(contains(currentAppLocalizations.speedStatistics)),
      );
      expect(
        _labels(showCall()),
        isNot(contains(currentAppLocalizations.monochromeIcon)),
      );
      expect(_labels(showCall()), isNot(contains(HotAction.delayTest.label)));
    });

    test('joins modifiers with + in the hotkey hints', () async {
      await update(
        _trayState(
          hotKeys: {
            HotAction.view: _bind(HotAction.view, PhysicalKeyboardKey.keyV),
          },
        ),
        on: windows,
      );

      expect(
        _item(showCall(), currentAppLocalizations.show)['detail'],
        'Ctrl+Shift+V',
      );
    });

    test('never pushes a tray title', () async {
      await windows.updateTitle(showTrayTitle: true, traffic: const Traffic());

      expect(host.titles, isEmpty);
    });
  });
}
