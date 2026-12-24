import 'dart:io';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/release_asset.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:yaml/yaml.dart';

import '../../../tool/src/package/tsnet_pin.dart';

YamlMap _yaml(String path) =>
    loadYaml(File(path).readAsStringSync()) as YamlMap;

void main() {
  test('the app looks for the names the Helper is built with', () {
    final names = {
      for (final line in File('services/helper/names.txt').readAsLinesSync())
        line.split('=').first: line.substring(line.indexOf('=') + 1),
    };

    expect(names, {
      'HELPER_SERVICE_NAME': appHelperService,
      'HELPER_PORT_KEY': helperPortKey,
      'HELPER_PORT_VALUE': helperPortValue,
      'HELPER_UNIT_PATH': helperUnitPath,
      'HELPER_SOCKET_PATH': helperSocketPath,
    });
    expect(
      helperServiceKey,
      'SYSTEM\\CurrentControlSet\\Services\\${names['HELPER_SERVICE_NAME']}',
    );
  });

  group('every delivery step reads the names the hook publishes', () {
    final hook = {
      for (final match
          in RegExp(r"^const (\w+) = '([^']*)';$", multiLine: true).allMatches(
            File(
              'plugins/setup/setup_hooks/lib/src/artifact_set.dart',
            ).readAsStringSync(),
          ))
        match[1]!: match[2]!,
    };
    final root = hook['artifactsDir']!;
    final current = hook['currentName']!;
    final manifest = hook['manifestName']!;

    test('the hook publishes the names the app starts', () {
      expect(hook['coreName'], coreFileName);
      expect(hook['helperName'], appHelperService);
      expect(manifest, coreManifestName);
    });

    test('the CMake installs read the set the hook publishes', () {
      for (final path in ['windows/CMakeLists.txt', 'linux/CMakeLists.txt']) {
        expect(
          RegExp(
            r'^set\(CORE_ARTIFACTS_DIR "([^"]*)"\)$',
            multiLine: true,
          ).firstMatch(File(path).readAsStringSync())?[1],
          '\${CMAKE_CURRENT_SOURCE_DIR}/../$root/\${FLUTTER_TARGET_PLATFORM}',
          reason: path,
        );
      }
      const exe = '$appHelperService.exe';
      // Each fragment ends where the name does, so a longer name fails too.
      for (final MapEntry(key: path, value: fragments) in {
        'windows/CMakeLists.txt': [
          '\${CORE_ARTIFACTS_DIR}/$current\\"',
          'set(core_manifest_file \\"\\\${core_set_dir}/$manifest\\")',
        ],
        'linux/CMakeLists.txt': [
          '\${CORE_ARTIFACTS_DIR}/$current\\"',
          'set(core_manifest_file \\"\\\${core_set_dir}/$manifest\\")',
        ],
        'windows/packaging/exe/inno_setup.iss': [
          '-Name FlClash,$coreFileName,$appHelperService -ErrorAction',
          "ExpandConstant('{app}\\\\$exe')",
        ],
      }.entries) {
        final script = File(path).readAsStringSync();
        for (final fragment in fragments) {
          expect(script, contains(fragment), reason: path);
        }
      }
    });

    test('Xcode stages the set the hook publishes and copies what it '
        'staged', () {
      final project = File(
        'macos/Runner.xcodeproj/project.pbxproj',
      ).readAsStringSync();
      String phase(String name) => RegExp(
        '/\\* $name \\*/ = \\{\\n(.*?)\\n\\t\\t\\};',
        dotAll: true,
      ).firstMatch(project)![1]!;
      String field(String id, String key) => RegExp(
        '\\t$id /\\* [^*]* \\*/ = \\{[^\\n]*?$key = ([^;\\s]+)',
      ).firstMatch(project)![1]!;

      final copied = [
        for (final build in RegExp(
          r'([0-9A-F]{24}) /\*',
        ).allMatches(phase('Copy Core')))
          field(field(build[1]!, 'fileRef'), 'path'),
      ];
      final stage = phase('Stage Core');
      final outputs =
          RegExp(
            r'\boutputPaths = \((.*?)\);',
            dotAll: true,
          ).firstMatch(stage)?[1] ??
          '';
      final staged = [
        for (final output in RegExp(
          r'"\$\(BUILT_PRODUCTS_DIR\)/([^"]+)"',
        ).allMatches(outputs))
          output[1]!,
      ];

      expect(copied, [coreFileName, tsnetLibraries[ReleaseOs.macos]]);
      expect(staged, copied);
      expect(
        stage,
        allOf(
          contains(
            r'artifacts=\"$SRCROOT/../'
            '$root/macos'
            r'\"',
          ),
          contains(
            r'\"$artifacts/'
            '$current'
            r'\"',
          ),
          contains(
            r'manifest=\"$set_dir/'
            '$manifest'
            r'\"',
          ),
        ),
      );
    });
  });

  test('uninstalling a Linux package removes the unit the app installs', () {
    for (final format in ['deb', 'rpm']) {
      final scripts =
          (_yaml(
                    'linux/packaging/$format/make_config.yaml',
                  )['postuninstall_scripts']
                  as YamlList)
              .join('\n');
      expect(
        scripts,
        contains('systemctl disable --now $helperUnitName '),
        reason: format,
      );
      expect(scripts, contains('rm -f $helperUnitPath\n'), reason: format);
    }
  });
}
