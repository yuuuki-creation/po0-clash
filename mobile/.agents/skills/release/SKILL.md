---
name: release
description: Use when cutting a stable or prerelease FlClash release, editing changelog.json or release notes, changing release asset names or the build matrix, backfilling file names old updaters ask for, or changing the GitHub Pages site under `site/`.
---

# Release

## Changelog

The changelog is derived from Conventional Commits by `tool/changelog.dart` and written to two committed files:
`CHANGELOG.md` for readers and `changelog.json` for the renderers. See `.agents/rules.md` for the `Changelog:` trailers
that decide the wording.

The app ships no changelog of its own. `render release` appends the released version as JSON inside an HTML comment
(`<!-- flclash:changelog:json … -->`), so the release body GitHub already returns to `checkForUpdate` carries the
notes shown in the update dialog. `parseReleaseChangelog` reads that block and falls back to the English
bullets when a release predates it.

```bash
dart run tool/changelog.dart verify                  # what CI checks
dart run tool/changelog.dart release --version X.Y.Z
dart run tool/changelog.dart build --unreleased      # changelog.json only, includes untagged work
dart run tool/changelog.dart markdown                # CHANGELOG.md from changelog.json after a hand edit
dart run tool/changelog.dart render release --out release.md
```

Releasing a stable version, in order:

```bash
tool/bump_version.sh major
dart run tool/changelog.dart release --version X.Y.Z
# edit changelog.json, then:
dart run tool/changelog.dart markdown
dart run tool/changelog.dart verify
git add CHANGELOG.md changelog.json pubspec.yaml
git commit -m "chore(release): vX.Y.Z"
git tag vX.Y.Z
git push origin main && git push origin vX.Y.Z   # the user runs this
```

An agent stops before the push and hands the push commands to the user.

The tag decides the version, not a commit. A release tag is `vX.Y.Z`, `vX.Y.Z-pre.N`, or `vX.Y.Z-pre.N+M`, where `+M`
rebuilds prerelease N after a fix; the `version` job rejects any other `v*` tag. It writes `X.Y.Z` from the tag into
`pubspec.yaml` for the build and upload jobs, with a build number of the tag run's UTC `YYYYMMDDHH`, raised above the
committed one when that is not already larger, because Android refuses an update with a lower versionCode. The app's
version name stays `X.Y.Z` for a prerelease too, so the packager hands the build its tag as `RELEASE_TAG`, and the
update check compares that tag, not the version name. The build number in
`pubspec.yaml` stays fixed; a local build that must install over a CI one passes its own
`--build-number`.

Push the tag by name. Every release tag here is lightweight, and `--follow-tags` carries annotated tags only: it skips a
lightweight one silently, so the branch lands, the tag does not, and the release workflow never fires.

`tool/release.sh` drives both paths so the ordering below cannot be got wrong by hand. It resolves the version (bumping
the patch when pubspec still names an already tagged one), prints the notes the tag would ship, and only pushes with
`--push`:

```bash
tool/release.sh pre --dry-run            # plan and notes, changes nothing
tool/release.sh pre --push               # tag vX.Y.Z-pre.N on HEAD, push; no commit
tool/release.sh pre --rebuild --push     # tag vX.Y.Z-pre.N+M on HEAD after a fix
tool/release.sh stable --push            # changelog, pause for edits, chore(release) commit, tag, push
```

`--push` goes to `origin`; `--remote NAME` pushes to another remote instead, such as the public repository in a
checkout whose `origin` is a private mirror. An agent runs `tool/release.sh` without `--push` and hands the push
commands it prints at the end to the user.

The release commit comes before the tag on purpose: the generated wording is reviewable in the diff before it ships, and
the tag is what `render release` reads. CI never writes back to the repository; it only runs `verify`.

The generated notes are a draft. `release.sh stable` stops after `release` so the new version in `changelog.json` can be
edited, then rewrites `CHANGELOG.md` with `markdown` and runs `verify` before it commits; a failed `verify` stops
again for another edit. `--yes` skips the stop and commits the generated notes. In the version being released:

- Reword an entry's `text` or `scope`, or write an entry for a commit git would not collect, such as a `refactor`
  users notice; its `id` is any commit in the range.
- `"merges": ["<id>", …]` on an entry folds those commits into it, so they need no entry of their own.
- `"omit": ["<id>", …]` on the version leaves commits out of its notes: internal fixes, or work behind a flag the
  release ships off.

`verify` holds every commit git derives to an entry in its group, a merge or an omission, and every id, merge and
omission to the version's range. It also checks the newest version before its tag exists, so the release commit is
checked before it is tagged. `release` and `build` keep every stable version `changelog.json` already records as
written and derive only the new one, so an edit outlives later releases.

Entries at or below `v0.8.96` are frozen: they predate the pipeline, live under the `<!-- changelog:frozen -->` marker
in `CHANGELOG.md`, and are never regenerated.

`verify` compares a version only when its tag is reachable from `HEAD`, because that is the same scope the builder walks
(`git tag --merged`). A branch cut before the newest release cannot derive that version at all, so `verify` names it as
skipped and moves on instead of reporting drift that does not exist.

Prerelease tags (`v0.8.96-pre.N[+M]`) skip the release commit, and CI renders their notes with `build --unreleased`.
They publish a GitHub release marked as a prerelease and never as latest, with the same files as a stable one, and the
update check offers them only on the prerelease update channel. `build --unreleased` reads the
version from `pubspec.yaml`, which the upload job has already set from the tag, and refuses to collect anything while
`v<that version>` is tagged, so a prerelease tag must name the next, untagged `X.Y.Z`. The changelog builder walks
stable tags only and ignores a `+M` tag.

Once the release is up, `tool/publish.dart` posts its title and page to the Telegram channel, then deletes superseded
prereleases of the same line: all but the newest two, and after a stable release every prerelease below it. It deletes
the releases and their files but keeps the tags, since `tool/release.sh` numbers the next prerelease from them. Both
take `--dry-run`, which prints the message or the releases it would delete:

```bash
dart tool/publish.dart --dry-run telegram v0.9.5-pre.1
gh api --paginate 'repos/concord-net/FlClash/releases?per_page=100' | jq -s add > releases.json
dart tool/publish.dart --dry-run prune v0.9.5-pre.1 --releases releases.json
```

The update channel in the general settings picks what the update check offers. Stable asks for `releases/latest`.
Prerelease reads the release list and takes the highest version among `vX.Y.Z` and `vX.Y.Z-pre.N` releases,
counting only releases whose checksum file is uploaded. Once the API's unauthenticated hourly quota is spent, it falls
back to `releases.atom`, which is not counted but carries no notes and lists bare tags too, so a tag counts there only
after a HEAD request finds its checksum file.

The `-rs.N` releases the Concord preview published stay on GitHub. Semver ranks `rs` above `pre`, so the update check,
the packager and the prerelease prune skip every prerelease that is not `pre.N` (`ReleaseVersion.isPublished`).

## Release File Names

The site, the release notes, the Homebrew cask and the in-app updater each find a release's files by name, so a change
to `releaseAssetName` or to the build matrix has to reach all of them:

- `site/assets/app.js`: the ids in `buildsFor` and the checksum link.
- `.github/release_template.md`: one link per file.
- `.github/homebrew_cask_template.rb`: the disk image url.
- `selfUpdateAssetFor` in `lib/common/release_asset.dart`: the APKs, Windows installers and macOS disk images the
  updater downloads and verifies against `FlClash-<version>-SHA256SUMS`.

`dart run tool/package.dart check dist` reads the names out of those files and fails when the merged release lacks one
or its checksum file misstates an installer; the upload job runs it before it publishes anything, and
`test/tool/release_contract_test.dart` runs it against the names the packager plans for every row of the build matrix.
Released apps keep looking up the names they shipped with. When the updater cannot find its file, it opens the release
page and says to download the update there.

### Backfilling Old Names By Hand

Optional, after a stable release, and never in CI. Updaters of 0.9.3 and 0.9.4 ask for older names; without these
copies their users see "Update failed" and download the update from the release page instead. 0.9.3 fetches
`FlClash-<v>-android-{arm64-v8a,armeabi-v7a,x86_64}.apk` and the Windows installers under their current names, all
listed in `SHA256SUMS`; 0.9.4 fetches `FlClash-dev-<v>-*` names listed in `FlClash-dev-<v>-SHA256SUMS`. Releases up to
0.9.2 only open the release page.

```bash
v=0.9.5
cd "$(mktemp -d)"
gh release download "v$v" -R concord-net/FlClash \
  -p "FlClash-$v-android-arm64.apk" -p "FlClash-$v-android-armv7.apk" -p "FlClash-$v-android-amd64.apk" \
  -p "FlClash-$v-windows-amd64-setup.exe" -p "FlClash-$v-windows-arm64-setup.exe"
cp "FlClash-$v-android-arm64.apk" "FlClash-$v-android-arm64-v8a.apk"
cp "FlClash-$v-android-armv7.apk" "FlClash-$v-android-armeabi-v7a.apk"
cp "FlClash-$v-android-amd64.apk" "FlClash-$v-android-x86_64.apk"
shasum -a 256 "FlClash-$v-android-arm64-v8a.apk" "FlClash-$v-android-armeabi-v7a.apk" \
  "FlClash-$v-android-x86_64.apk" "FlClash-$v-windows-amd64-setup.exe" \
  "FlClash-$v-windows-arm64-setup.exe" > SHA256SUMS
for f in android-arm64.apk android-armv7.apk android-amd64.apk windows-amd64-setup.exe windows-arm64-setup.exe; do
  cp "FlClash-$v-$f" "FlClash-dev-$v-$f"
done
shasum -a 256 "FlClash-dev-$v-android-arm64.apk" "FlClash-dev-$v-android-armv7.apk" \
  "FlClash-dev-$v-android-amd64.apk" "FlClash-dev-$v-windows-amd64-setup.exe" \
  "FlClash-dev-$v-windows-arm64-setup.exe" > "FlClash-dev-$v-SHA256SUMS"
gh release upload "v$v" -R concord-net/FlClash \
  "FlClash-$v-android-arm64-v8a.apk" "FlClash-$v-android-armeabi-v7a.apk" "FlClash-$v-android-x86_64.apk" \
  SHA256SUMS "FlClash-dev-$v"-*
```

## Website

`site/` is the GitHub Pages site: a static page that renders `CHANGELOG.md` and the download links in the browser, and
works as is for local previews. `tool/build_site.sh [dir]` assembles it with the preview images, the favicon,
`CHANGELOG.md` read at the latest release tag, and a `release.json` of asset names, sizes and digests fetched through
`gh`. Without `gh` access the page falls back to the newest version in `CHANGELOG.md` and lists the files without sizes.
It then runs `tool/render_site.mjs` (Node), which writes the English page and a `zh/` copy for search engines: page
text, the first changelog releases, canonical and `hreflang` links, JSON-LD and `sitemap.xml`, all from the strings,
changelog parser and release markup in `site/assets/shared.js`, plus the GitHub star count from `release.json` so the
bar does not grow when the page loads. `SITE_URL` overrides the published URL these point at.
On the built site each URL keeps its language: the bar shows both languages, the current one selected, and the other
links to its page carrying the section in view, the chosen platform and the changelog search. Only the English root
sends readers who chose or prefer Chinese on to `zh/`, unless its URL carries `?lang=en`: the English link on `zh/`
carries it, so getting back to English never depends on browser storage. A project site cannot serve the `robots.txt`
that would announce the sitemap, so submit `sitemap.xml` in Google Search Console and Bing Webmaster Tools once.

```bash
tool/build_site.sh && python3 -m http.server -d build/site
```

The page's look is deliberate: flat colour, no glow, glass or soft shadow, and the app icon only in the nav and the
favicon, both drawn from the bare logo glyph (`glyph.svg`) without the app icon's plate; only the apple-touch icon
keeps the plate. The one blur is the floating bar's backdrop; the bar hides as the page scrolls down and comes back on
the way up. Controls take Material 3 Expressive shapes: pill buttons whose corners tighten on press, connected button groups
for the platform, the architecture, the bar's links and languages and the footer's links, the downloads and install
tips as segmented lists. Archivo, Instrument Sans and Martian Mono are
self-hosted in `site/assets/fonts/` under the OFL. There is no colour picker: the page steps through the app's theme
colours (`defaultPrimaryColors` without graphite) as it scrolls, one per emblem shape, by setting `data-accent` on the
root, and the palette tokens are registered `@property` colours so the change eases. Dark mode follows the system only.

Colours are the app's, not tuned for the page: every token is a role of the vivid `seededColorScheme` of a
`defaultPrimaryColors` seed, used as `.agents/surfaces.md` uses it: page, card and block levels instead of borders, the
floating level for the bar and the next level up for the boxes in it, `primary` for the chosen tab, the main download
and the emblem, `success`, `warning` and `error` for the changelog's kinds, and dividers in `onSurface` at 14%.
`test/tool/site_palette_test.dart` fails when the palette in `site/assets/style.css` drifts from the app, and
`flutter test --update-goldens test/tool/site_palette_test.dart` rewrites it.

The hero's emblem is the dashboard's start button: a circle with play that morphs into the nine-sided cookie with pause,
on the curves `OutboundStartToggle` uses, and a click toggles it. Past the hero, every half screen of scroll morphs it one step
further through a cycle of Compose's `MaterialShapes` (sunny, clover, burst, flower and the rest), springing past each
shape on `easeOutBack` and turning a ninth of a turn per step. `site/assets/shapes.js` holds those morphs as cubic
pairs; `test/tool/site_shapes_test.dart` builds them, with Compose's values for the shapes prism_ui lacks, fails when
the file drifts, and `--update-goldens` rewrites it. On a wide screen the emblem grows on scroll, crosses to a sticky
left column, and the downloads, hidden until then, blur in at the line the docked column starts on. The column shows the
section's number in the emblem and its name and summary underneath, swapping with a fade-through as the changelog
arrives; the right column's own section heads stay only for screen readers. Below 960 px the emblem stays in the hero,
under the copy, and the heads show as usual. `site/assets/scene.js` drives all of it from script, as CSS scroll
timelines stuttered in Android WebView; the emblem starts on `#spot` in the hero and docks where its CSS box is, and
`data-part` on the root tells the stylesheet which section the column names.

`.github/workflows/pages.yaml` deploys it after every successful stable tag build and on pushes to `main` that touch the
site, in the public repository only; its Pages source has to be set to GitHub Actions once. The file names come from the
release matrix in `build.yaml`, so a renamed artifact needs the same change in `buildsFor` in `site/assets/app.js`.
