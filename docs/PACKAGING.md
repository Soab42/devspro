# Packaging DevsPro

```sh
npm run package
```

Produces a `.deb` and an `.rpm` on Linux, and an NSIS installer (`.exe`) on
Windows. macOS has its own command, `npm run package:mac` (see [macOS](#macos)).
Cross-building is not set up: each platform's artifacts are built on that
platform.

Artifacts land in `src-tauri/target/release/bundle/{deb,rpm,nsis}/`.

### Where each platform's bundle settings live

`tauri.conf.json` holds `"targets": ["deb", "rpm"]` and everything shared.
Windows adds its own on top, in `tauri.windows.conf.json`, which Tauri merges
automatically when building for that platform:

```json
{ "bundle": { "targets": ["nsis"], "windows": { "nsis": { "installMode": "perMachine" } } } }
```

The alternative — one array listing `deb`, `rpm` *and* `nsis`, leaving the
bundler to skip whatever the host can't build — does work on Windows, where deb
and rpm are quietly ignored. It was not worth relying on: it assumes the skipping
is symmetric on Linux, and the cost of being wrong is a broken Linux release. A
platform file leaves the Linux target list exactly as it has always been.

## Step 1 is not optional, on either platform

`npm run package` is two steps on purpose:

```sh
cargo build --release -p ldm-helper --manifest-path src-tauri/Cargo.toml
tauri build
```

`src-tauri/build.rs` copies `target/<profile>/ldm-helper` into
`binaries/ldm-helper-<target-triple>`, which is what `bundle.externalBin`
ships. It deliberately does **not** invoke cargo itself — a build script
shelling out to cargo can deadlock on cargo's own package-cache lock.

If the release helper isn't there, the build script drops in a **placeholder**
and packaging succeeds anyway. The result is an installable package in which
every elevated action fails at runtime. Watch for this line in the build output:

```
warning: ldm-helper binary not found at ... — dropping a placeholder
```

Verify before shipping:

```sh
# Linux
file src-tauri/binaries/ldm-helper-x86_64-unknown-linux-gnu
# want: ELF 64-bit LSB pie executable ... stripped
# NOT:  POSIX shell script
```

```powershell
# Windows — the placeholder is a zero-byte file, so size alone tells you
Get-Item src-tauri\binaries\ldm-helper-x86_64-pc-windows-msvc.exe |
  Select-Object Name, Length
# want: a few hundred KB. A Length of 0 is the placeholder.
```

Skipping step 1 also ships a *debug* helper if one happens to be lying around
from `cargo build` — 8 MB unstripped instead of a few hundred KB.

## Linux

### What the package installs

| Path | What |
| --- | --- |
| `/usr/bin/devsuite` | Main binary |
| `/usr/bin/ldm-helper` | Privileged helper, invoked via `pkexec` |
| `/usr/share/polkit-1/actions/com.codevionix.devspro.policy` | Authorises the helper |
| `/usr/share/applications/DevsPro.desktop` | Menu entry (`Name=DevsPro`, `Exec=devsuite`) |
| `/usr/share/icons/hicolor/*/apps/devsuite.png` | Icons |

### Which name comes from where

This trips people up, because `productName` is *not* the source of most of it.
Verified against a built package:

| Thing | Source |
| --- | --- |
| Binary, `Exec=`, `Icon=`, icon filename | Cargo `package.name` (`devsuite`) |
| `.desktop` `Name=` (menu label), window title | `productName` (`DevsPro`) |
| deb package name | `productName`, sanitised — `DevsPro` → `devs-pro` |
| deb `Maintainer` | Cargo `package.authors[0]` — **not** `bundle.publisher` |

Two consequences worth knowing:

- `<icon_name>` in the `.policy` file must be **`devsuite`**, the crate name.
  Setting it to `DevsPro` gives a broken icon in the pkexec dialog.
- Left at the Tauri template's `authors = ["you"]`, every package ships with
  `Maintainer: you`. `bundle.publisher` does not override it.

The policy's `org.freedesktop.policykit.exec.path` is hardcoded to
`/usr/bin/ldm-helper` — where the deb/rpm bundlers place an `externalBin`
sidecar. The Rust side never names the polkit action; polkit matches on this
path.

### Runtime dependencies

Declared in `tauri.conf.json`:

- deb: `pkexec | policykit-1` — Ubuntu 24.04+ and Pop!_OS split `pkexec` out of
  `policykit-1`, so the alternation covers both old and new naming.
- rpm: `polkit`

Without pkexec, the app runs but every privileged action fails.

### Why not AppImage

An AppImage is a self-contained file with no install step, so it cannot place a
file in `/usr/share/polkit-1/actions/`. Since polkit only authorises actions it
has a policy for, elevation would fail on every attempt — nginx config,
`/etc/hosts`, the certificate trust store, package installs. That is most of the
app.

If an AppImage is ever wanted, the policy has to be installed separately by the
user, and that requirement documented loudly.

## Windows

### The installer is per-machine on purpose

`bundle.windows.nsis.installMode` is `perMachine`, which puts the app in
`Program Files` and requires an administrator to install it. NSIS defaults to
offering a per-user install into `%LOCALAPPDATA%`, and that would be a
privilege-escalation hole in this particular app:

`ldm-helper.exe` sits next to the main executable and is what DevsPro launches
**elevated** through UAC. If it lived in a directory the logged-in user can
write to, any program running as that user could overwrite it and then wait for
DevsPro to elevate it — turning a normal-user process into an administrator one.
`Program Files` is writable only by administrators, which is what makes the UAC
prompt mean something.

This is the Windows counterpart of the guarantee the Linux packages get for
free: the deb and rpm install the helper into root-owned `/usr/bin`.

### What the installer places

| Path | What |
| --- | --- |
| `C:\Program Files\DevsPro\DevsPro.exe` | Main binary |
| `C:\Program Files\DevsPro\ldm-helper.exe` | Privileged helper, launched via UAC |
| Start-menu and (optionally) desktop shortcuts | Created by NSIS |

There is no polkit equivalent to install. `elevate::platform::windows` raises
the UAC prompt with `ShellExecuteExW` and the `runas` verb, which needs no
registration — which is also why nothing here corresponds to the `.policy` file
the Linux packages ship.

### No code signing

The installer and the executables are unsigned, so SmartScreen shows
"Windows protected your PC" on first run and the user has to choose **More
info → Run anyway**. Signing needs a code-signing certificate; until there is
one, say so in the release notes rather than letting people wonder.

### Verifying a built package

```powershell
# The helper really is inside the installer, not the placeholder
Get-Item src-tauri\target\release\ldm-helper.exe | Select-Object Length
Get-ChildItem src-tauri\target\release\bundle\nsis\
```

After installing, open Settings → Elevation helper → **Test elevation**. It
round-trips a harmless Ping through the real UAC prompt, which is the fastest
way to confirm the helper is where the app expects and that elevation works.

## macOS

```sh
npm run package:mac      # on a Mac; scripts/package-mac.sh
```

One universal app for Apple Silicon and Intel Macs, built for the
`universal-apple-darwin` target, so its artifacts are under
`src-tauri/target/universal-apple-darwin/release/bundle/`:

| File | For |
| --- | --- |
| `macos/DevsPro.app` | the app |
| `dmg/DevsPro_<version>_universal.dmg` | what people download (drag to Applications) |
| `macos/DevsPro_<version>_universal.app.tar.gz` | what the in-app updater downloads |

Needs Xcode's command line tools (`xcode-select --install`), Rust and Node. The
script adds both Rust Apple targets itself. Settings live in
`tauri.macos.conf.json` (targets `app` and `dmg`, ad-hoc signing, macOS 11+)
and `Info.plist` (the sentences macOS shows in its privacy prompts).

### What the script does that `tauri build` doesn't

1. **Builds the helper for both architectures and fuses them** with `lipo`
   into `binaries/ldm-helper-universal-apple-darwin`. That's the name the bundler
   looks for in a universal build. Without it, build.rs's placeholder would ship,
   just as on the other platforms.
2. **Re-signs inside out** (`codesign --force --sign -` on the helper, then the
   app), then checks with `codesign --verify --deep --strict`. Apple Silicon
   refuses to run code with no signature at all. A bundle whose seal doesn't
   match its contents is reported as "damaged" rather than "unverified".
3. **Packs the `.app.tar.gz`** for the updater, and remakes the `.dmg` from the
   re-signed app.

### No Developer ID, no notarization

The app is signed ad hoc (`"signingIdentity": "-"`). That costs nothing and
needs no Apple account, but Gatekeeper still blocks the first launch of a
downloaded copy. Since macOS 15, right-click → Open no longer gets past it.
Say this in the release notes:

> Open DevsPro once; macOS says it can't verify it. Then go to **System
> Settings → Privacy & Security**, scroll down, click **Open Anyway** next to
> DevsPro, and confirm. Or, in Terminal:
> `xattr -dr com.apple.quarantine /Applications/DevsPro.app`

That is needed once per download. Updates installed from inside the app aren't
quarantined, so they open without it.

The consequences of an ad-hoc signature:

- **Privacy permissions may be asked for again after every update.** The
  permissions in question are Files & Folders, Full Disk Access and Local
  Network. macOS ties them to the exact build of an ad-hoc signed app, so it
  may treat a new version as a new app.
- **Elevation is `osascript … with administrator privileges`**
  (src/elevate/platform/macos.rs), macOS's own admin-password dialog. It needs
  no privileged helper tool installed through SMAppService, so no Developer ID.
  The helper runs from inside the app bundle. Anything that can rewrite the
  bundle could swap it, the same exposure as any user-writable app that asks
  for the admin password.
- The official Homebrew cask repository no longer takes apps that fail
  Gatekeeper's check, so a cask would have to live in a tap of our own.

### What the elevated helper does on macOS

| Operation | macOS |
| --- | --- |
| Local CA | `security add-trusted-cert -d -r trustRoot` into the System keychain; Firefox through Homebrew's `certutil` (`brew install nss`) |
| hosts file | `/etc/hosts`, then the DNS cache is flushed (`dscacheutil`, `mDNSResponder`) |
| Services | launchd labels in the system domain (`kickstart` / `bootout`) |
| Packages | refused: Homebrew must never run as root, so the app runs `brew` as the user |
| Drop caches | `purge`; reclaiming swap is not offered |
| Laravel permissions | group `_www` |
| Update | unpacks the verified `.app.tar.gz` in `/var/db/devspro-update`, copies it beside the installed app with `ditto`, gives it the old one's owner, and swaps them with two renames |

The in-app updater refuses to run from the disk image or from App
Translocation's read-only copy, and says to move the app to Applications first.

## Releasing an update

Installed copies check `https://devspro.codevionix.com/latest.json` a little
after they start and every six hours, and from Settings → Updates. The feed is
in the shape Tauri's updater reads; each package in it is a release asset of
the public repository `code-vionix/devspro-release`, with a minisign signature.
That repository holds only a README and the LICENSE, so a release's automatic
"Source code" archives contain nothing from this one.

The website, the changelog and the feed are the `site/` folder, served from
the VPS behind `devspro.codevionix.com`. Deploying it is a separate step.

```sh
npm run release:version 0.2.0   # every version field, and dates CHANGELOG's "Unreleased"
npm run package                 # on each platform: .deb + .rpm on Linux, the .exe on Windows
npm run release:feed            # signs this machine's bundles into site/latest.json
npm run release:publish         # creates the release v0.2.0 in code-vionix/devspro-release, or adds to it
git add -A && git commit -m "Release 0.2.0" && git push
# then deploy site/ to devspro.codevionix.com
```

Run `release:feed` and `release:publish` on the Linux machine and again on the
Windows one and the Mac (after `npm run package:mac`); the feed keeps every
platform's entries for the same version. The Mac's universal archive is listed
under both `darwin-aarch64-app` and `darwin-x86_64-app`, and its `.dmg` is
uploaded to the release without going into the feed.
Deploy `site/latest.json` only after every package it names is uploaded — a
copy that sees the feed downloads at once.

### GitHub Actions

`.github/workflows/pages.yml` and `release-windows.yml` were written for
GitHub Pages and for releases in this repository. Both are disabled on GitHub
and have to be rewritten for the VPS and `code-vionix/devspro-release` before
they run again. `release-macos.yml` follows `release-windows.yml` step for step
(on `macos-latest`, running `npm run package:mac`), so it needs the same
rewrite. Don't run the Windows and macOS workflows at the same time: both
commit `site/latest.json`.

### The signing key

`src-tauri/updater.pub` is compiled into both the app and the helper. The
private key it pairs with is `~/.tauri/devspro-updater.key` (or
`TAURI_SIGNING_PRIVATE_KEY_PATH`, with `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` if
it has one). Back it up somewhere safe: **every installed copy trusts only
that key, so losing it means no more in-app updates for them** — those users
would have to install the next version by hand. To replace it before the first
release that ships it: `npx tauri signer generate -w ~/.tauri/devspro-updater.key`,
then copy the `.pub` over `src-tauri/updater.pub`.

`release:feed` checks every signature against `updater.pub` with Node's own
Ed25519 and BLAKE2b before it writes the feed, so a key that doesn't match is
caught there rather than by users' copies refusing the update.

### What an installed copy does

- Downloads the package for how it was installed (`dpkg-query -S` /
  `rpm -qf` on its own binary; NSIS on Windows) and checks the signature as
  it streams in.
- Hands it to the helper as `InstallUpdate`. The helper reads the file once,
  checks the signature again with the key compiled into it, refuses one not
  signed as a newer release than the installed one (the file name in the
  signature's trusted comment carries the version), and works from its own
  copy: Linux installs from `/var/cache/devspro-update` with
  `apt-get install -y` or `rpm -U`, both of which refuse a downgrade, then the
  app restarts itself; Windows starts the installer from a fresh
  Administrators-only folder under `%SystemRoot%\Temp` with `/P /UPDATE /R`
  (passive, keep data, relaunch as the user) and the app exits so it can be
  replaced.
- A development build never checks on its own, and can't install.

## Release profile

`[profile.release]` in `src-tauri/Cargo.toml` sets `lto = "thin"`,
`codegen-units = 1` and `strip = true`. It applies to the helper too, since the
helper is a workspace member. `panic` is left at `"unwind"` deliberately: the
elevated helper should run its destructors on a panic rather than abort partway
through applying an operation manifest.
