# Commands

`make` is the entry point on macOS and Linux: `make help` lists every target with its variables, generated from the
`##` comments in the `Makefile`, and `test/tool/makefile_test.dart` keeps the two in step. Each target only calls the
command this file documents, so the logic stays in `tool/` and `xtask`; `make doctor` names a missing toolchain,
`make check` is CI's `dart` job, `make core-gate` the Concord gate (without the `check-go`, `test-h2`, `test-vendor`,
`check-vendor-advisories`, `cargo doc` and `check-commits` steps of Concord's full gate), and `make run` starts the safe
mode build, the only kind a shared host may run.

## Building

Update submodules first. The Core is Concord in the `concord/` submodule, which needs `cargo` and
the toolchain pinned in `concord/rust-toolchain.toml`.

```bash
git submodule update --init --recursive
```

Full package build, including the Concord core, Flutter, and packaging, runs through `tool/package.dart` (`make package`,
`make package-android`, with `ARCH=`, `FORM=` and `DRY=1`). Run it with `dart`, not `dart run`, which first runs
every build hook for the host:

```bash
dart tool/package.dart                     # this host: dmg, exe + zip, or deb + AppImage + rpm
dart tool/package.dart android             # every ABI; --arch arm64 for one
dart tool/package.dart macos --arch amd64  # the Intel package, on an Apple Silicon Mac too
dart tool/package.dart linux --dry-run --arch arm64   # names and steps only, any platform
```

Artifacts land in `dist/` as `FlClash-<version>-<os>-<arch>[-<form>].<ext>`, with `manifest.json` and
`FlClash-<version>-SHA256SUMS`; see Packaging in `architecture.md`.

The desktop Concord core and the Rust helper build automatically: Flutter runs
`plugins/setup/hook/build.dart` on every `flutter build` and `flutter test`,
and the hook drives `CoreBuilder` from the `setup_hooks` package in
`plugins/setup/setup_hooks/`, which runs Concord's `cargo run -p xtask -- dist` for the Core and the Tailscale
library and `cargo build` for the Helper. Each build publishes one set of artifacts into `libclash/<target>/`: `macos`,
or Flutter's target platform such as `linux-x64` or `windows-arm64`; `libclash/<target>/current` names the set the
platform build copies. Android's Core is `libconcord.so` with the JNI glue `libcore_jni.so`,
which the `:core` Gradle module builds with its `cargoCore` task (dist per ABI, then the glue) before anything compiles
against it; that needs `cargo` and `go` on `PATH` and the NDK from AGP. Flutter reruns the hook only when a file or
directory the last dist read, the Helper, `setup_hooks` or the published set changes, and Cargo then decides what to
rebuild. A build never removes a set, so every Core you build stays under `libclash/<target>/`, 45 to 60 MB a set;
`flutter clean` leaves `libclash/` alone. Delete `libclash/<target>/` while no build runs to free the
space or to clear a set the hook reports as changed; the next build publishes again.

Flutter hides the hook's output on success, so to see why the Core was or was
not rebuilt read `.dart_tool/setup_build_cache/hook.log`; each invocation starts
with a `===` line carrying its timestamp and target.

Both Rust builds, the Helper and `native`, pass `--remap-path-prefix` so no
local path lands in a binary. With neither `RUSTFLAGS` nor
`CARGO_ENCODED_RUSTFLAGS` set, the flags go into `CARGO_TARGET_<TRIPLE>_RUSTFLAGS`,
which Cargo joins with `target.<triple>.rustflags` from a Cargo config but which
leaves `build.rustflags` unread, so put custom flags under the target table.
Either variable set, or a home, checkout, Cargo target or Cargo home path with
a space, sends
the flags through `CARGO_ENCODED_RUSTFLAGS` instead, and Cargo then reads no
rustflags from its config.

The hook runs for `flutter test` and for `dart run` of any root-package script
too, so a pure Dart test run needs `cargo` and `rustc` — the fingerprints shell out to
both even on a cache hit. The hook protocol carries no build mode and no caller, so the only
switch is the user-define in the root `pubspec.yaml`:

```yaml
hooks:
  user_defines:
    setup:
      build_assets: true   # false turns the Core and Helper hook into a no-op
    native:
      build_assets: true   # false does the same for the Rust library
```

CI flips `setup` to `false` with `yq` in its throwaway checkout before
`dart run tool/changelog.dart` and `dart run tool/test.dart`; no test loads the Core. `native`
stays on there because the editor tests in `test/plugins/code_forge/` and the socket
test in `test/core/desktop/ipc_native_test.dart` load the Rust library the hook
builds; the release-notes job, which runs no tests, flips both.
Never commit `false`: a build with it set stages whatever `libclash/` already
holds and bundles no Rust library, which is why `tool/package.dart` refuses to package
while it is set. Locally, `false` is worth setting for a Dart-only test loop,
but the hook cache keys on the user-define, so the first build afterwards runs
the hooks again. The editor and IPC socket tests still need the Rust library: keep `native`
on, or point `FRB_DART_LOAD_EXTERNAL_LIBRARY_NATIVE_LIB_DIR` at a directory that
holds a `native` library built from the same sources.

## Flutter Development

Use the default Flutter SDK directly:

```bash
flutter pub get
flutter test
```

Use `flutter test`, not `dart test`, because models pull in Flutter types.

A development build takes over the host exactly like a release: it creates the TUN device, sets the system proxy, on
macOS registers the TUN as the system resolver, registers itself as the login item, and on Windows and Linux starts its
Core through the shared privileged Helper, which stops the Core an installed FlClash is running. Only the data directory
is kept apart, and only for some builds: a macOS debug build is `com.follow.clash.debug` and an Android debug build `com.follow.clash.dev`,
while profile and release builds, and every build on Windows and Linux, share the directory and preferences of the
installed app. A Developer build keeps all of the host changes off and never opens the Core's listeners or external
controller, so it does not compete with the installed app for the mixed, DNS, RESTful API and other loopback ports:

```bash
flutter run --dart-define-from-file=env.json --dart-define=DEVELOPER=true
```

`.run/main_developer.run.xml` is the same launch for IntelliJ, and `Flutter App (Developer)` in `.zed/debug.json` (debugger) or `flutter run (Developer)` in `.zed/tasks.json`
(plain run) for Zed. The build is bannered `DEVELOPER`, the tray shows the
`status_4` bug icon with a menu of only show and exit and no traffic title, and the settings keep their values, so
nothing has to be flipped back before a normal run. See the Developer Build section of `architecture.md` for the owners that consult the flag.

On an Android emulator, name it with `-d`; without it `flutter run` may pick this computer or a connected phone.
`flutter devices` lists the emulator as `emulator-<port>`. A debug build installs as `com.follow.clash.dev`, apart from
an installed FlClash:

```bash
make run DEVICE=emulator-5554                                        # Developer build
flutter run -d emulator-5554 --dart-define-from-file=env.json        # full build, VPN included
```

## Code Generation

Run code generation after modifying models, providers, or database schema:

```bash
dart run build_runner build --delete-conflicting-outputs
dart run build_runner watch
```

Code generation covers:

- Riverpod providers through `riverpod_generator`.
- Models through `freezed` and `json_serializable`.
- Database tables through `drift_dev`.

The Dart-Rust bindings in `plugins/native` are generated by `flutter_rust_bridge_codegen` from
`plugins/native/flutter_rust_bridge.yaml`; rerun it from that directory after changing anything under
`rust/src/api/`:

```bash
cd plugins/native && flutter_rust_bridge_codegen generate
```

Generated output paths, configured in each package's `build.yaml`:

- `lib/models/generated/*.g.dart`, `*.freezed.dart`.
- `lib/providers/generated/*.g.dart`.
- `lib/database/generated/*.g.dart`.

Localizations in `lib/l10n/` come from the ARB files in `arb/` through Flutter's `gen-l10n`, configured in `l10n.yaml`.
`flutter pub get` regenerates them, since `pubspec.yaml` sets `generate: true`; after editing an ARB file alone:

```bash
flutter gen-l10n
```

App and tray icons are generated, not hand-edited. `assets_source/images/icon/*.svg` is the source of truth;
the scripts need `rsvg-convert` (librsvg) and, for the app icon, `cwebp` (webp) on `PATH`:

```bash
dart run tool/generate_app_icons.dart     # app icons, the running gradient, then every tray icon
dart run tool/generate_status_icons.dart  # tray icons only, after editing status_1, status_3 or status_4
```

`app.svg` is the app icon: `#base` is the plate, an Apple continuous-corner square whose 234 units map to the
824 px plate of the macOS template; `#plate-fill` is its color over the whole square; `#art` is the glyph with its
shadows (`#halo`, the glow and drop shadow) and inner light, scaled by the `#mask` factor so it stands 596/824 of the plate; `#body` is the glyph's own colors, `#face`
across the glyph and each shape's own light-to-dark gradient (`#relief1`–`#relief3`), the part of `#art` that needs
no plate under it. `generate_app_icons.dart` renders every app icon from those layers; it reads `app.svg` as XML and
takes every other id, color and transform from the elements those layers reference, so any equivalent rewrite of the
file gives the same outputs.

| Output | Layout |
| --- | --- |
| `assets/images/icon.png`, `assets/images/icon.ico`, `windows/runner/resources/app_icon.ico` | `#body` alone on a clear canvas, 98.2% of its height: Windows and Linux icons carry no plate |
| macOS `Runner/AppIcon.icon` | `#plate-fill` and `#art` as two full-bleed layers with glass, specular and shadow off; the dark icon style swaps the plate for `#plate-fill` with each gradient's stops recolored and dimmed by `_darkPlate` and the art for `#art` with each light, found by the filter or mask it is drawn through, set by `_darkLights` |
| `site/icon.png`, the site's apple-touch icon | the same two layers flattened at 180 px: iOS rounds the corners and fills nothing in, so the image is opaque and square |
| Android adaptive layers | `ic_launcher_plate` full bleed as a vector drawable of the `#plate-fill` gradients, `ic_launcher_art` inset to center a 45.69 dp tall glyph inside the 66 dp safe circle on a 108 dp canvas |
| Android `ic_launcher_art` | a layer list: `ic_launcher_halo`, `#halo` faded out inside the safe circle as a 160 px bitmap, under `ic_launcher_glyph`, `#body` as a vector drawable with the inner light drawn as a clipped stroke |
| Android splash icon `ic_splash` | `ic_splash_glyph`, `ic_launcher_glyph` without the inner light or halo, inset to the same share of the 288 dp splash canvas, inside its 192 dp circle |
| Android monochrome layer | the glyph paths at the same 45.69 dp height |
| Android TV foreground and TV launcher rasters | full bleed, glyph 70.12 of 108 dp |
| Play Store image | full bleed, glyph 336 of 512 px |
| Pre-O `ic_launcher` and `ic_launcher_round` | Android Studio's legacy frames: square 152 of 192 px, round 176, both with a 2 px shadow, showing the adaptive icon's visible 72 dp |
| TV `ic_banner` | glyph 96 px tall at (73.5, 89.5); the wordmark right of x = 140 is kept from the committed file |

macOS shapes, lights and shadows the plate itself, differently on each release, so `AppIcon.icon` carries no frame
either; `actool` renders the bitmaps for systems before macOS 26 from the same layers, which needs Xcode 26 or later.
Launchers on Android 8 and later shape and shadow the adaptive layers themselves, so the layers carry no frame.
The splash screen draws `ic_splash` on `ic_launcher_background`, the middle stop of `#basecolor`, which
the script writes to `values/ic_launcher_background.xml`.

The running state uses the app icon's colors: the script copies the gradient `#body` fills the glyph with (`#face`) from `app.svg` as `fill`, with its geometry
mapped from the scaled glyph back to the lattice, into `status_2.svg` and `glyph.svg`, so the running tray icon
matches the Windows and Linux app icon beside it; the Android `ic_service.xml` takes that gradient too. The script rewrites these three files through `package:xml`, so
they keep the library's layout: comments and other nodes stay, but a tag's attributes come out on one line. Edit the running
gradient in `app.svg` only. Every tray icon carries the same two hand-set lights, `#sheen` and `#pearl`, tinted to its
hue; `status_1` (stopped) and `status_3` (TUN) keep their own hand-set fills, and TUN is violet so it never reads as
the running coral.

`generate_status_icons.dart` writes the tray PNGs with Flutter `2.0x/`–`4.0x/` resolution variants to
`assets/images/tray/unix/` and multi-size tray `.ico` files to `assets/images/tray/windows/`. `status_1`–`status_3` are the logo glyph alone and tell stopped, running and TUN
apart only by color, so they carry no rings or shadow. macOS draws its menu bar icon as a template by default,
where color is lost: `status_1` renders the bare logo from `assets_source/images/icon/glyph.svg` and `status_4`
reuses `status_4.svg`, both recolored to black into `assets/images/tray/macos/`, without the `lights` group, whose
layers would thicken a black edge; the sources keep their colors.
With the tray menu's monochrome icon turned off, macOS loads the color PNGs from `assets/images/tray/unix/`.
`glyph.svg` is also the geometry of the Android notification drawables
`android/service/src/main/res/drawable/ic.xml` and `ic_service.xml`; change them together. `pubspec.yaml` declares the three tray directories with `platforms:` so each
build only bundles the formats its tray loads; a new status icon needs a source SVG and an entry in the
script's `statusIconNames`, nothing in `pubspec.yaml`.

## Testing

Tests use `package:test/test.dart` for pure Dart logic and `flutter_test` for provider and widget tests. `mocktail` is the mocking framework.

```bash
flutter test test/models/
flutter test test/core/
flutter test test/core/desktop/
flutter test test/providers/
flutter test test/common/
flutter test test/database/
flutter test test/widgets/
```

For the whole suite, or a directory of more than a few files, use `tool/test.dart`, which is also what CI runs:

```bash
dart run tool/test.dart                                  # all of test/
dart run tool/test.dart test/widgets test/views          # some paths
dart run tool/test.dart -- --reporter expanded --coverage
```

Plain `flutter test` compiles each file into its own program and starts an engine for it, one file after another, and
that dominates a full run. `tool/test.dart` imports the files into 32 generated entrypoints under
`.dart_tool/test_bundles/` and runs those with one worker per core, about half the time of a plain run, and less than
a third with `--coverage`. Files in one entrypoint share an
isolate, so a test can see state a file before it left behind; the script runs every file that failed there again on
its own, lets that run decide, and names the files that only failed together. See the Shared Test Isolate section of
`rules.md` before fixing one.

Tests tagged `slow` in `dart_test.yaml` are skipped by every run above: the usage chart's dense switch sweeps, about
five minutes. A change under `lib/views/usage/` goes to review once it builds and its quick tests pass; run these
alongside and add the result to the review entry:

```bash
flutter test --run-skipped --tags slow test/views/usage_bars_test.dart
```

A test of what a recipe makes reads the profile from the Core's own `concord -t --document` and is skipped unless
`CONCORD_BIN` names a built `concord`. CI does not set it yet, so run those after changing a recipe or its patch:

```bash
(cd concord && cargo build -p concord-desktop)
CONCORD_BIN=concord/target/debug/concord flutter test test/common test/providers/setup_action_test.dart
```

`plugins/setup/setup_hooks/` is a pure Dart package, checked with `dart analyze` and `dart test` from its own
directory, which is also what CI runs; `tool/check_plugins.sh` does not descend into it. It must stay out of
`flutter test`, because a test run of `plugins/setup` would execute the build hook itself.

`.github/scripts/issue-gate.js` is tested with `node --test .github/scripts/`, against the forms in
`.github/ISSUE_TEMPLATE/`; no workflow runs it, so run it after changing the script or a form.

Native plugin code under `plugins/*/{linux,macos,windows}` is compiled by the CI `desktop` job, which runs
`flutter build <platform> --debug` on every branch push to the public repository, and by the release matrix on a tag;
`tool/check_plugins.sh` only analyzes and tests the Dart side.

Root `flutter test` only discovers the root package's `test/` directory by default. Include bundled plugin Dart tests by passing paths explicitly, or run `flutter test` from that plugin package directory, or run `bash tool/check_plugins.sh` to analyze and test every plugin package the way CI does. Native plugin tests under platform folders are not run by `flutter test`.

## Native Component Verification

`plugins/native/rust` is checked the same way as the Helper below; `make rust-check` runs the format checks and
tests of both and of the Android JNI glue in `android/core/jni`, as CI does. Tests under `cfg(target_os = "linux")`
compile and run only on Linux:

```bash
cargo fmt --manifest-path plugins/native/rust/Cargo.toml -- --check
cargo test --manifest-path plugins/native/rust/Cargo.toml
```

The Windows Helper's loopback/session protocol tests are host-independent by default. Windows CI additionally enables its
service implementation:

```bash
cargo fmt --manifest-path services/helper/Cargo.toml -- --check
cargo test --manifest-path services/helper/Cargo.toml
cargo test --manifest-path services/helper/Cargo.toml --features windows-service
```

The last command requires Windows for meaningful service coverage. CI adds `-- --include-ignored` for the test that
publishes the Helper's port under `HKLM`; run that only elevated and where no installed Helper matters. Native Android lifecycle edits should at minimum
compile the modules they touch, with the JDK 17 that CI installs. On macOS the Homebrew `openjdk@17` keg is not
registered with `java_home`, so export it by prefix:

```bash
cd android
export JAVA_HOME="$(brew --prefix openjdk@17)/libexec/openjdk.jdk/Contents/Home"   # elsewhere: any JDK 17
./gradlew :core:compileDebugKotlin -Ptarget-platform=android-arm64   # builds the Core and JNI glue for one ABI
./gradlew :service:compileDebugKotlin
./gradlew :app:compileDebugKotlin
```

Run the JVM unit tests as the CI `android` job does. The `:observer` module replays network callbacks in a separate
JVM for each Android API level it covers. No test loads the Core or the Flutter build. The `:core` module builds
the Concord library for one ABI and needs `cargo`, the pinned toolchain and the NDK. Git ignores `android/gradlew`
and `android/local.properties`. CI copies the wrapper from Flutter's cache and writes the SDK paths. A checkout
without them needs the same setup.

```bash
cd android
flutter_root="$(flutter --version --machine | jq -r .flutterRoot)"
test -f gradlew || { cp -R "$flutter_root/bin/cache/artifacts/gradle_wrapper/." . && chmod +x gradlew; }
test -f local.properties ||
  printf 'flutter.sdk=%s\nsdk.dir=%s\n' "$flutter_root" "${ANDROID_HOME:?the Android SDK}" > local.properties
./gradlew :common:testDebugUnitTest :service:testDebugUnitTest :app:testDebugUnitTest :core:testDebugUnitTest :observer:testDebugUnitTest \
  -Ptarget-platform=android-arm64 -x :app:compileFlutterBuildDebug -x :app:copyFlutterAssetsDebug
```

Always-on VPN entry, system VPN revoke, actual permission UI, and rapid device start/stop still require Android device or
emulator validation; Kotlin compilation cannot prove those system callbacks.

## Concord Core

Concord is the Rust core in `concord/` (see Concord Core in `architecture.md`). A normal `flutter test`, `flutter run` or
`tool/package.dart` build compiles it through the setup hook, and Android through the `:core` Gradle module, so `cargo` and
the toolchain pinned in `concord/rust-toolchain.toml` must be installed.

Work inside it from `concord/`:

```bash
cargo build --release -p concord-desktop          # target/release/concord
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
CONCORD_REQUIRE_APP_TREE=1 cargo test --workspace
cargo run -p xtask -- check-layers
cargo run -p xtask -- schema                      # rewrite concord/schema/, then commit it
cargo run -p xtask -- schema --check
cargo deny check
cargo run -p xtask -- check-size target/release/concord <bytes>   # CORE_MAX_BYTES in the Makefile
```

`make core-sent-config` (`dart tool/check_sent_config.dart` from the repository root, part of `make core-gate` and CI's
Core job) loads each `test/fixtures/sent_config/` golden with `concord -t`; see Config Keys Sent To The Core in the
`core-platform` skill.

`CONCORD_REQUIRE_APP_TREE=1` turns the contract tests that read `lib/` from a skip into a failure when the FlClash tree
is missing. Tests marked `#[ignore]` need an external peer; `concord/.agents/commands.md` lists the environment variables.

Disk: the workspace has one target directory, `concord/target`, and it grows past 10 GB with debug, release and the
Android and Windows targets. Never point cargo at another target directory, never keep one per crate or per agent, and
do not `cargo clean` a tree someone else is building. Release uses fat LTO, so build it only when its size or speed is
the question. Run `cargo` with `CARGO_INCREMENTAL=0` and without a stale `all_proxy`.

CI runs the `rust-core` job in `build.yaml`, and `concord/.github/workflows/ci.yaml` runs Concord's own gate inside the
Concord repository, with its own `CORE_MAX_BYTES`. The first checks the public `concord-net/concord` submodule out into
`concord/` without a token, and `upload` waits for it before publishing a release.

## Changelog And Release

Releasing, the changelog and its trailers, release file names and the website follow the `release` skill
(`.agents/skills/release/SKILL.md`).

## Verify

In a public repository every branch push runs the `dart` job; in a private copy
every check job runs only when started by hand (`workflow_dispatch`).
`make check` runs what the `dart` job runs, in its order (`dart run tool/changelog.dart verify` runs on `main` and
tags only).

`tool/hooks/` holds the scripts the git hooks run, and `tool/hooks/test.sh` runs every `*_test.sh` beside them, so a
new hook script needs only its test file next to it, not a workflow step.

Run `flutter analyze --no-fatal-infos` before committing; CI runs the same command and fails on a warning or error.

`bash tool/check_changed.sh` (`make precommit`) runs the host checks a change needs, chosen from the changed paths as
the `test-scope` skill sizes them: format, comment density, analyze, the tests of the changed files, the plugin
package, hook, changelog and `.github/scripts/` checks, and a check that no file under `lib/*/generated/` is missing
from the working tree. Without arguments it takes the staged, unstaged and untracked changes against HEAD;
`bash tool/check_changed.sh -- <path>...` takes the given paths. It exits non-zero when a check it ran fails, and lists
instead of running: `needs cargo:` for a check that compiles Rust, and `not run:` for one that needs another platform,
a device or CI, or for the tests when the tree has no Concord or `native` build for the build hooks to reuse. Run it
before committing or reporting a change done (the `verify` skill); before a review, still run the test directories
the change touches.

Release builds run only for `v*` tag pushes; pull requests trigger nothing.
Root analysis excludes `plugins/**`, and root tests do not discover nested
plugin packages, so parallel jobs validate the rest from their own package
directories: `plugins` (local Flutter packages and the setup build tool), `android` (JVM unit tests
for `:common`, `:service`, `:app` and `:core`, with the Flutter compile tasks
excluded and the Core built for one ABI), `rust` (the Helper, `native` and the
JNI glue), `rust-core` (the Concord workspace), and a
Windows runner for the helper's `windows-service` feature. On branch pushes a
`desktop` job also compiles a debug build per desktop platform; a tag skips it,
since its release matrix compiles the same native code. Release builds run only
in the public repository and start alongside the checks; `upload` publishes
only once every build and every check job passes. Both macOS packages are built
on the Apple Silicon runner, the Intel one cross-compiled, because an Intel
runner takes about four times as long.

A tag runs the checks again for a commit whose branch push already ran them, and
builds from scratch: the push makes only debug desktop bundles, while a release
package carries the tag's version, `RELEASE_TAG` and the signing keys. The
release does not wait on that other run, which would add a way to fail and would
not publish any sooner, since the checks finish before the slowest build.

`bash tool/check_plugins.sh` is that plugin gate, and CI runs the same script.
It discovers every `plugins/*/pubspec.yaml`, analyzes each package, and runs
`flutter test` wherever a `*_test.dart` sits anywhere under its `test/`. Adding a
plugin package needs no workflow edit.

### CI Caches

A run restores only cache entries saved on its own branch or tag, or on the default branch (`main`), and the
repository holds 10 GB before evicting the least recently used entries. Every release is a new tag that no later run
reads from, so `BRANCH_CACHE` turns caching off in tag runs, whose entries would evict what `main` saved. Release
builds therefore start cold; branch runs, chiefly `main`, keep the caches.

The release matrix has no `Swatinem/rust-cache` even to restore: it could only read what `main` saved, which GitHub
drops after seven days unused; no job on `main` saves a release build of most of its targets, among them all three ABIs
of the Android job, which takes longest; entries for every target would not fit beside the others in the 10 GB; and the
Core's fat LTO link runs again whatever is cached.

- `Swatinem/rust-cache` keys each entry on its `workspaces` and `key`, and the branch jobs save only when
  `BRANCH_CACHE` is on; `desktop` adds a per-platform `key` to get an entry of its own.
- setup-gradle writes only on the default branch unless told otherwise, so `android` lets `pre` write as well. Its
  entries are keyed by job, which is one more reason the release build gains nothing from caching.
- setup-go caches the Go build and module caches by default; its shared step passes `cache: BRANCH_CACHE`, so a
  release builds the Tailscale library from an empty cache.

## Worktree Tooling

```bash
bash tool/worktrees.sh list       # every worktree with owner tool and dirty/clean state
bash tool/worktrees.sh prune      # remove clean worktrees; add --force to drop dirty ones too
```
