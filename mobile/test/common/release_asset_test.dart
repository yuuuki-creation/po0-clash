import 'package:fl_clash/common/release_asset.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('releaseAssetName', () {
    String name(
      ReleaseOs os,
      ReleaseArch arch,
      String extension, {
      ReleaseForm? form,
      String version = '0.9.4',
    }) {
      return releaseAssetName(
        version: version,
        os: os,
        arch: arch,
        form: form,
        extension: extension,
      );
    }

    test('names every Windows file by arch and form', () {
      for (final arch in [ReleaseArch.amd64, ReleaseArch.arm64]) {
        expect(
          name(ReleaseOs.windows, arch, 'exe', form: ReleaseForm.setup),
          'po0-clash-0.9.4-windows-${arch.name}-setup.exe',
        );
        expect(
          name(ReleaseOs.windows, arch, 'zip', form: ReleaseForm.portable),
          'po0-clash-0.9.4-windows-${arch.name}-portable.zip',
        );
      }
    });

    test('gives macOS and Linux packages no form', () {
      for (final arch in [ReleaseArch.amd64, ReleaseArch.arm64]) {
        expect(
          name(ReleaseOs.macos, arch, 'dmg'),
          'po0-clash-0.9.4-macos-${arch.name}.dmg',
        );
        for (final extension in ['deb', 'rpm', 'AppImage']) {
          expect(
            name(ReleaseOs.linux, arch, extension),
            'po0-clash-0.9.4-linux-${arch.name}.$extension',
          );
        }
      }
    });

    test('names an APK by its ABI, or universal', () {
      expect(
        [
          for (final arch in ReleaseArch.values)
            name(ReleaseOs.android, arch, 'apk'),
        ],
        [
          'po0-clash-0.9.4-android-amd64.apk',
          'po0-clash-0.9.4-android-arm64.apk',
          'po0-clash-0.9.4-android-armv7.apk',
          'po0-clash-0.9.4-android-universal.apk',
        ],
      );
    });

    test('tells the channels apart by version alone', () {
      String setup(String tag) => name(
        ReleaseOs.windows,
        ReleaseArch.amd64,
        'exe',
        form: ReleaseForm.setup,
        version: releaseVersionOfTag(tag),
      );

      expect(setup('v0.9.5'), 'po0-clash-0.9.5-windows-amd64-setup.exe');
      expect(
        setup('v0.9.5-pre.1'),
        'po0-clash-0.9.5-pre.1-windows-amd64-setup.exe',
      );
    });

    test('names a nightly by commit date and short hash', () {
      final date = DateTime.utc(2026, 11, 6, 23, 59);
      const commit = '394f5bb82a524db3838aa441a8a348d038666ad7';
      final nightly = nightlyReleaseVersion('0.9.4', date, commit);

      expect(nightly, '0.9.4-nightly.20261106.394f5bb');
      expect(
        name(ReleaseOs.linux, ReleaseArch.amd64, 'AppImage', version: nightly),
        'po0-clash-0.9.4-nightly.20261106.394f5bb-linux-amd64.AppImage',
      );
    });

    test('refuses a version GitHub would rewrite', () {
      expect(
        () => name(ReleaseOs.macos, ReleaseArch.arm64, 'dmg', version: '1+2'),
        throwsArgumentError,
      );
      expect(
        () =>
            name(ReleaseOs.macos, ReleaseArch.arm64, 'dmg', version: '0.9.4+2'),
        throwsArgumentError,
      );
    });
  });

  test('a tag carrying a path names no release file', () {
    const asset = (
      os: ReleaseOs.macos,
      arch: ReleaseArch.arm64,
      form: null,
      extension: 'dmg',
    );
    for (final tag in ['v1.0.0-a/../../b', 'v1.0.0/..', '../v1.0.0']) {
      expect(namesReleaseFiles(tag), isFalse, reason: tag);
      expect(() => updateAssetName(tag, asset), throwsArgumentError);
    }
  });

  test('a rebuild tag keeps its number without a plus', () {
    expect(releaseVersionOfTag('v0.9.4'), '0.9.4');
    expect(releaseVersionOfTag('v0.9.4-pre.1+2'), '0.9.4-pre.1.2');
  });

  test('the checksum file is named by version', () {
    expect(
      releaseChecksumsName('0.9.4-pre.2'),
      'po0-clash-0.9.4-pre.2-SHA256SUMS',
    );
  });
}
