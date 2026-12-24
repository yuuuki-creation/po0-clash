import 'dart:io';

import 'package:path/path.dart' as p;
import 'package:test/test.dart';

const _lowerLayers = ['lib/common', 'lib/enum', 'lib/models'];

const _reachable = [..._lowerLayers, 'lib/ui', 'lib/l10n'];

const _barrel = 'lib/common/common.dart';

/// Imports that still point up. An entry leaves this list with its import;
/// nothing joins it.
const _remaining = {
  'lib/common/app_update.dart -> lib/plugins/app.dart',
  'lib/common/launch.dart -> lib/plugins/app.dart',
  'lib/common/mitm_trust.dart -> lib/plugins/app.dart',
  'lib/common/request.dart -> lib/plugins/app.dart',
  'lib/common/tray.dart -> lib/providers/providers.dart',
};

final _directive = RegExp(
  r'^\s*(?:import|export|part(?!\s+of\b))\s[^;]*;',
  multiLine: true,
);

final _uri = RegExp(r'''['"]([^'"]+)['"]''');

/// A file as the lists above name it, whatever separator the host uses.
String _repoPath(String path, p.Context host) =>
    p.posix.joinAll(host.split(host.relative(path)));

/// Every file of this package [source] names, a conditional import's included.
Iterable<String> _targets(String file, String source) sync* {
  for (final directive in _directive.allMatches(source)) {
    for (final match in _uri.allMatches(directive.group(0)!)) {
      final uri = match.group(1)!;
      if (uri.startsWith('package:fl_clash/')) {
        yield 'lib/${uri.substring('package:fl_clash/'.length)}';
      } else if (!uri.startsWith('dart:') && !uri.startsWith('package:')) {
        yield p.posix.normalize(p.posix.join(p.posix.dirname(file), uri));
      }
    }
  }
}

Set<String> _upwardImports(Map<String, String> sources) => {
  for (final MapEntry(key: file, value: source) in sources.entries)
    for (final target in _targets(file, source))
      if (!_reachable.any((layer) => target.startsWith('$layer/')))
        '$file -> $target',
};

List<String> _barrelImporters(Map<String, String> sources) => [
  for (final MapEntry(key: file, value: source) in sources.entries)
    if (file.startsWith('lib/common/') &&
        _targets(file, source).contains(_barrel))
      file,
]..sort();

Map<String, String> _lowerLayerSources() {
  final sources = <String, String>{};
  for (final root in _lowerLayers) {
    final directory = Directory(root);
    if (!directory.existsSync()) {
      fail('$root no longer exists; update this test.');
    }
    for (final entity in directory.listSync(recursive: true)) {
      if (entity is File && entity.path.endsWith('.dart')) {
        sources[_repoPath(entity.path, p.context)] = entity.readAsStringSync();
      }
    }
  }
  return sources;
}

void main() {
  test('common, enum and models import nothing from a layer above them', () {
    final added = _upwardImports(
      _lowerLayerSources(),
    ).difference(_remaining).toList()..sort();

    expect(
      added,
      isEmpty,
      reason:
          'A file every layer imports now imports one of them back, which '
          'puts both in one import cycle. Move the code to the layer it '
          'depends on, or have that layer bind a port in '
          '`lib/common/app_ports.dart`:\n${added.join('\n')}',
    );
  });

  test('a file in common imports the files it uses, not the barrel', () {
    final offenders = _barrelImporters(_lowerLayerSources());

    expect(offenders, isEmpty, reason: offenders.join('\n'));
  });

  test('an upward import that is gone leaves the list of those remaining', () {
    final stale =
        _remaining.difference(_upwardImports(_lowerLayerSources())).toList()
          ..sort();

    expect(stale, isEmpty, reason: stale.join('\n'));
  });

  group('the import graph reads the same on every host', () {
    final hosts = {
      'posix': (
        p.Context(style: p.Style.posix, current: '/repo'),
        '/repo/lib/common/request.dart',
      ),
      'windows': (
        p.Context(style: p.Style.windows, current: r'C:\repo'),
        r'C:\repo\lib\common\request.dart',
      ),
    };

    for (final MapEntry(key: name, value: (host, path)) in hosts.entries) {
      Map<String, String> sourcesOf(String source) => {
        _repoPath(path, host): source,
      };

      test('$name: a file is named as the list of remaining imports does', () {
        expect(_repoPath(path, host), 'lib/common/request.dart');
      });

      test('$name: an import of a layer above is found, package or '
          'relative, plain or conditional', () {
        expect(
          _upwardImports(
            sourcesOf('''
import 'package:fl_clash/plugins/app.dart';
import '../state.dart';
import 'print.dart' if (dart.library.io) '../core/core.dart';
export '../views/views.dart';
part '../providers/part.dart';
part of '../providers/state.dart';
'''),
          ),
          {
            'lib/common/request.dart -> lib/plugins/app.dart',
            'lib/common/request.dart -> lib/state.dart',
            'lib/common/request.dart -> lib/core/core.dart',
            'lib/common/request.dart -> lib/views/views.dart',
            'lib/common/request.dart -> lib/providers/part.dart',
          },
        );
      });

      test('$name: an import the layers allow is not', () {
        expect(
          _upwardImports(
            sourcesOf('''
import 'dart:io';
import 'package:path/path.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/l10n/l10n.dart';
import '../enum/enum.dart';
import '../ui/ui.dart';
import 'print.dart';
'''),
          ),
          isEmpty,
        );
      });

      test('$name: the barrel is found by either spelling', () {
        expect(_barrelImporters(sourcesOf("import 'common.dart';")), [
          'lib/common/request.dart',
        ]);
        expect(
          _barrelImporters(
            sourcesOf("import 'package:fl_clash/common/common.dart';"),
          ),
          ['lib/common/request.dart'],
        );
        expect(_barrelImporters(sourcesOf("import 'print.dart';")), isEmpty);
      });
    }
  });
}
