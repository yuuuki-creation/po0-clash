import 'package:code_assets/code_assets.dart';
import 'package:setup_hooks/src/error.dart';
import 'package:setup_hooks/src/target.dart';
import 'package:test/test.dart';

void main() {
  const desktop = [
    Target(OS.linux, Architecture.x64),
    Target(OS.linux, Architecture.arm64),
    Target(OS.windows, Architecture.x64),
    Target(OS.windows, Architecture.arm64),
    Target(OS.macOS, Architecture.arm64),
    Target(OS.macOS, Architecture.x64),
  ];

  test('keys Linux and Windows by Flutter target platform, macOS by OS', () {
    expect(desktop.map((target) => target.key), [
      'linux-x64',
      'linux-arm64',
      'windows-x64',
      'windows-arm64',
      'macos',
      'macos',
    ]);
  });

  test('names the Rust target triple of every desktop target', () {
    expect(desktop.map((target) => target.triple), [
      'x86_64-unknown-linux-gnu',
      'aarch64-unknown-linux-gnu',
      'x86_64-pc-windows-msvc',
      'aarch64-pc-windows-msvc',
      'aarch64-apple-darwin',
      'x86_64-apple-darwin',
    ]);
  });

  test('rejects an architecture without a Core', () {
    expect(
      () => const Target(OS.linux, Architecture.arm).triple,
      throwsA(isA<BuildException>()),
    );
    expect(
      () => const Target(OS.windows, Architecture.ia32).triple,
      throwsA(isA<BuildException>()),
    );
  });

  test('only Linux and Windows ship the Helper', () {
    expect(desktop.where((target) => target.hasHelper).map((t) => t.os), [
      OS.linux,
      OS.linux,
      OS.windows,
      OS.windows,
    ]);
  });
}
