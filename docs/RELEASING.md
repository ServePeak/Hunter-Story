# Releasing

## CI autobuild (tag → Release)

Before tagging, add the new version's section to [`CHANGELOG.md`](../CHANGELOG.md) at the top — the release job extracts that section as the Release body and fails if it is missing.

Pushing a `v*` tag builds every platform on GitHub Actions and attaches
all of them to a single GitHub Release:

```bash
git tag v1.0.1 && git push origin v1.0.1
```

Every platform ships exactly one self-contained file (the asset pack is
compiled into each binary via `include_bytes!`):

| Artifact | Job | Notes |
|---|---|---|
| `HunterStory-macOS-intel.zip` / `-arm.zip` | `macos-15-intel` / `macos-latest` | ad-hoc codesigned `.app` (zip = the bundle folder) |
| `HunterStory.exe` | `windows-latest` (MSVC) | single exe, no assets folder |
| `HunterStory.apk` | `ubuntu-latest` | debug-signed sideload APK (aarch64) |
| `HunterStory-ios.zip` | `macos-latest` | unsigned device Payload zip; re-sign with your team for a device |
| `HunterStory-web.zip` | `ubuntu-latest` | the one multi-file bundle (html+js+wasm); unzip and serve |

macOS/iOS zips are unavoidable: those platforms' apps are *folders*
(`.app` bundles / `Payload/*.app`), so the zip is the single download.

## Play in your browser (GitHub Pages)

The Web build is also published to GitHub Pages automatically (see
`.github/workflows/pages.yml`): every `v*` tag and every manual
"Run workflow" rebuilds `dist/` and deploys it to
**https://servepeak.github.io/Hunter-Story/**, so the playable build
always mirrors the latest tagged Release. No action is needed beyond
pushing a tag.

Manual runs (Actions tab → Release → Run workflow) upload the same files
as workflow artifacts without creating a Release. The existing `ci.yml` (fmt/clippy/tests on every push/PR)
(fmt/clippy/tests on every push/PR) is unchanged.
