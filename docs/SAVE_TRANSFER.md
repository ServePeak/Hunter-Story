# Save transfer

## Save transfer (local file / copy-paste code / free cloud)

Your progress lives in `hunterstory_save.json` (desktop/mobile) or
browser `localStorage` (web). To move it between devices, open
**Options → Save transfer** in-game:

- **Export code / Import code** — a single-line `HS1.…` code
  (compressed + checksummed save). Copy it, paste it on any other
  build, import. Truncated/corrupted codes are rejected cleanly.
- **Export file / Import file** — plain `hunterstory_save.json`
  (download / file-picker on web; save dialog on desktop).
- **Cloud upload / download** — free, no server to run: stores the
  `HS1.…` code in the hidden **app-data folder of your own Google
  Drive** (scope `drive.appdata`; invisible in Drive UI, only this
  app can read it). Any Google account works, on every platform.
  One-time setup: create a Google Cloud **OAuth 2.0 Web client**:
  APIs & Services → Credentials → OAuth client ID → Web application,
  enable the Drive API, add your origins/redirects
  (`https://servepeak.github.io` / `http://127.0.0.1` for desktop).
  Then either (a) the publisher sets repo variable
  `HS_GOOGLE_CLIENT_ID` so the web build signs in with one click, or
  (b) each player pastes `GOOGLE_CLIENT <your-client-id>…` as the
  first line via Import code. Desktop then opens your browser for
  loopback + PKCE sign-in; web uses Google Identity Services. On
  Android, Cloud sign-in is native: the app asks Play services for
  offline Drive access against the Web client id (no browser, no
  redirect URI - Google rejects custom-scheme/loopback redirects for
  Android clients with a "doesn't comply" 400), shows the system
  consent sheet, and stores the refresh token on-device. On iOS
  paste `GOOGLE_CLIENT <id>` plus a `TOKEN <access-token>`
  (or `REFRESH <token>`) line via Import code. Native shells also
  accept `HS_GOOGLE_CLIENT_ID` / `HS_GOOGLE_ACCESS_TOKEN` /
  `HS_GOOGLE_REFRESH_TOKEN` env vars or a `hunterstory_cloud.json`
  beside the save file. The Drive app-data folder only ever holds
  your `HS1.…` code text.

Built-in OAuth clients: **iOS**
(`678024842729-kat6j21j03ekekihvq5g10nmmmphh14c…`), **Desktop**
(`678024842729-dfcbvd3s0hvv4d3h0iu59ntv12hfuvbv…`), and **Web/server**
(`678024842729-c5v0lgq13sj7tl1gj715bu12kmu0msca…`) clients are built
into the app as defaults. Desktop builds use the Desktop-app client
for browser loopback sign-in. Android uses the Web client as its
Play-services server client id in
`AuthorizationRequest.Builder.requestOfflineAccess(webClientId)` —
using the Desktop client there causes Play services to fail after
account selection with `ApiException 8: [28405]`. The Drive grant is
bound to the Android app at runtime (package + signing SHA-1), so
the consent UI needs no redirect URI (Google rejects custom-scheme/
loopback redirects for Android clients with a "doesn't comply"
400). **But the binding still requires an Android OAuth client
registered in the same Cloud project** (see below): without it,
Play services fails after the account pick with
`ApiException 8: [28405]` (`INTERNAL_ERROR`) — the picker shows,
consent appears to succeed, and no code/token is ever minted.
The Android build has no env var override at runtime; paste
`GOOGLE_CLIENT <id>` via Import code if your project differs
from the built-in defaults.

**iOS/Android clients (required for native sign-in):** create
additional OAuth clients in the same Cloud project as the Web
client above — iOS: application type **`iOS`**, Bundle ID
**`com.servepeak.hunterstory`**; Android: application type
**`Android`**, package name **`com.servepeak.hunterstory`** plus
the **SHA-1 fingerprint of your signing key** (the debug-signed
test/release APKs use:
`BA:E2:B8:22:61:CC:13:C5:B2:4D:12:E7:6C:E5:0C:5B:AA:58:3C:68`).
Also required in that project: **Google Drive API enabled**, and
the **OAuth consent screen** either published or with your
Google account listed under **Test users** (Testing mode blocks
everyone else with the same internal-error symptom). Registration
takes ~5 minutes to propagate. Paste that platform's
`GOOGLE_CLIENT <id>` + `TOKEN`/`REFRESH` lines via Import code
on the device if your clients differ from the built-ins.
setup, not an app bug. The registered Android client in project
`678024842729` is
`678024842729-it3esct4i4rcmdgtcubbo06rv8ak7bna.apps.googleusercontent.com`
(created 2026-12-13; its ID is never sent to GMS — Play services
resolves the binding from package + signing SHA-1 — but keep it
recorded here so the registration is findable).

Importing always replaces the current save (the confirmation line
shows the imported level/mesos afterwards).
