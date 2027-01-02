# Native releases

The **Release builds** workflow builds and smoke-tests five default-feature CLI
variants on native GitHub-hosted machines:

| Platform | Rust target | Runner | Archive |
| --- | --- | --- | --- |
| Windows x64 | `x86_64-pc-windows-msvc` | Windows 2025 | ZIP |
| macOS Apple Silicon | `aarch64-apple-darwin` | macOS ARM64 (`macos-latest`) | tar.gz |
| macOS Intel | `x86_64-apple-darwin` | macOS 15 Intel | tar.gz |
| Linux x64 | `x86_64-unknown-linux-musl` | Ubuntu 24.04 x64 | tar.gz |
| Linux ARM64 | `aarch64-unknown-linux-musl` | Ubuntu 24.04 ARM64 | tar.gz |

Linux uses musl to avoid a dependency on the build runner's glibc version.
The optional `db` feature is not included. Windows ARM64 is not built. Binaries
are not Authenticode-signed or Apple Developer ID-signed/notarized; operating
systems can therefore show an unrecognized-publisher warning. The desktop app
packages are described in [Desktop app](#desktop-app); they are signed only when
the [signing secrets](#signing-secrets) are set.

## Build and security flow

Only `v*` tags and manual runs build all variants; pushes to `main` and pull
requests run CI and Security only, because the macOS and Windows runners are
slow and expensive.
Every native binary must pass its version/help, real dependency-analysis,
graph-JSON and terminal-diagram smoke test. Packaging includes the binary, README, this guide,
project licenses, Cargo.lock and `release-info.json` (version, target, commit,
features and binary SHA-256). Each archive has its own SHA-256 file.

An independent Linux job downloads **all five** archives, rejects missing or
unexpected files, verifies checksums, commit/version/target metadata and exact
archive contents, and safely extracts only regular expected files. ClamAV with
fresh signatures scans both the final archives and their extracted contents.
Detections, scanner errors and scan limits fail the job. Only after success is
`release-scanned` uploaded with the archives and `SHA256SUMS` as an internal
verified handoff. For downloads, use **release-bundle**: it contains
`svelo-<version>-release-bundle.zip` and its SHA-256 checksum. The short-lived `release-candidate-*` artifacts are internal,
not yet malware-cleared build outputs.

Tag runs also call the existing complete CI and Security workflows for the same
revision (Rust tests/clippy, dependency advisories, source malware and Git-history
secret scanning). The release job requires **all** of these gates. It downloads
the scanned bundle and re-verifies its contents and checksums before uploading;
it never rebuilds binaries after the scan.

For merge protection, require the CI and Security checks in the repository
ruleset. **Verify and scan all release artifacts** does not run on pull requests,
so it cannot be a required merge check. The workflow does not change GitHub
branch-protection settings.

## Create a version

1. Set the workspace version in `Cargo.toml`, update `Cargo.lock` if required,
   and merge the reviewed change through the normal CI process.
2. Create and push the matching tag, for example `v0.1.0`. A mismatched tag fails.
3. Inspect the successful **Release builds** run. It creates a **draft** GitHub
   release with the five scanned archives, `SHA256SUMS`, the report ZIP, and the
   scanned desktop packages with `SHA256SUMS-desktop`.
4. Review the draft's notes and assets, then publish it in GitHub.

Manual builds only produce workflow artifacts; they do not create a
GitHub release. Only the final tag-release job has `contents: write`; scanners
and build jobs have read-only permissions. Re-running a tag whose draft/release
already exists fails instead of silently replacing its assets. Deliberately
remove the draft first if you need to regenerate it.

## Use an archive

Choose your OS and CPU, verify the archive against `SHA256SUMS`, and extract it.
Run `svelo --version` (`svelo.exe --version` on Windows), then
`svelo check /path/to/project` and `svelo diagram /path/to/project`;
the desktop app is a separate download. External compiler and scanner
requirements still depend on the analyzed language and KPI; see
`svelo doctor`.

SHA-256 checksums verify consistency with the downloaded manifest; they are not
a publisher signature. A successful malware scan is not a guarantee of safety.

## Desktop app

The same workflow packages the native desktop app (`crates/svelo-desktop`):

| Platform | Rust target | Runner | Package |
| --- | --- | --- | --- |
| macOS Apple Silicon | `aarch64-apple-darwin` | macOS ARM64 (`macos-latest`) | `Svelo-<version>-aarch64-apple-darwin.dmg` |
| macOS Intel | `x86_64-apple-darwin` | macOS 15 Intel | `Svelo-<version>-x86_64-apple-darwin.dmg` |
| Windows x64 | `x86_64-pc-windows-msvc` | Windows 2025 | `.msi` installer and a plain `-portable.zip` |
| Linux x64 | `x86_64-unknown-linux-gnu` | Ubuntu 24.04 x64 | `.AppImage` |
| Linux ARM64 | `aarch64-unknown-linux-gnu` | Ubuntu 24.04 ARM64 | `.AppImage` |

`scripts/release/package_desktop.py` builds the packages; its unit tests cover
the Info.plist, `.desktop` and WiX source, the file names and the complete-set
check. The `.dmg` holds `Svelo.app` and an `/Applications` link. The `.msi`
(WiX 5.0.2) installs to `Program Files\Svelo` with a Start menu shortcut. The
AppImages are built with appimagetool 1.9.1 and type2 runtime 20251108 of the
matching architecture, all pinned and checked by SHA-256. Linux uses glibc (Slint needs fontconfig), not
musl: the AppImage needs glibc 2.39 or newer and the system's fontconfig.

Each desktop job checks its package without starting the app: the `.dmg` is
mounted and its app checked with `plutil -lint` and `codesign --verify`, the
`.msi` is unpacked by an administrative install, the AppImage is extracted and
its `.desktop` file validated. The scan job then rejects missing or extra
packages, verifies every `.sha256`, writes `SHA256SUMS-desktop` and runs ClamAV
over all packages and the extracted Windows ZIP. ClamAV unpacks the `.dmg` and
`.msi` as far as it supports these formats; the AppImage's SquashFS is scanned
as one file. `svelo update` updates the CLI only, never the desktop app.

### Signing secrets

The desktop job signs the macOS and Windows packages only when the repository
has these GitHub Actions secrets. Never put their values into files, logs or
commits.

| Secret | Platform | Content |
| --- | --- | --- |
| `APPLE_CERTIFICATE_P12` | macOS | Base64 of the "Developer ID Application" certificate with its private key, exported as `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | macOS | Password of that `.p12` |
| `APPLE_ID` | macOS | Apple ID of the developer account, for `notarytool` |
| `APPLE_TEAM_ID` | macOS | Team ID of the developer account |
| `APPLE_APP_PASSWORD` | macOS | App-specific password of that Apple ID |
| `WINDOWS_CERTIFICATE_PFX` | Windows | Base64 of the Authenticode code-signing certificate with its private key, exported as `.pfx` |
| `WINDOWS_CERTIFICATE_PASSWORD` | Windows | Password of that `.pfx` |

Per platform the job needs **all or none** of its secrets:

- **All macOS secrets:** after the build, the certificate goes into a temporary
  keychain in `$RUNNER_TEMP` together with a `notarytool` profile;
  `package_desktop.py` signs `Svelo.app` with
  `codesign --options runtime --timestamp`, builds the `.dmg`, submits it with
  `xcrun notarytool submit --wait`, then runs `xcrun stapler staple` and
  `stapler validate` (a rejected submission has no ticket, so stapling fails the
  job). The check step also runs `spctl --assess`. The keychain is deleted
  right after packaging, also after a failure.
- **All Windows secrets:** after the build, the `.pfx` is imported into
  `Cert:\CurrentUser\My` and deleted from disk; `package_desktop.py` signs
  `svelo-desktop.exe` (before the `.msi` and the portable `.zip` take their
  copies) and then the `.msi` with
  `signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256`
  (RFC 3161 timestamp) and checks each with `signtool verify /pa`. The check
  step requires a valid, timestamped signature on the `.msi` and on the exe
  inside it. The certificate is removed from the store right after packaging, also
  after a failure.
- **None:** the packages are built as before, with a workflow warning: macOS
  gets only an ad-hoc signature, Windows none.
- **Some but not all:** the desktop job fails and names the missing secrets,
  so a misconfiguration never ships unsigned packages silently.

The secrets reach only the import and packaging steps, never `cargo build`.
The release notes say per platform whether the packages are signed. Linux
AppImages are never signed. The `.dmg` itself is notarized and stapled, the app
inside it is signed but carries no stapled ticket of its own: Gatekeeper looks
its ticket up online on first start.

### Unsigned packages

Without the secrets the packages are **not signed**: no Apple Developer ID, no
notarization, no Windows code-signing certificate. The macOS app has only an
ad-hoc signature, which Apple Silicon needs to start it at all. On first start:

- **macOS:** drag `Svelo.app` to Applications, then right-click it and choose
  **Open**, and confirm. Or remove the quarantine flag:
  `xattr -dr com.apple.quarantine /Applications/Svelo.app`.
- **Windows:** when SmartScreen shows "Windows protected your PC", click
  **More info**, then **Run anyway**.
- **Linux:** `chmod +x Svelo-<version>-<arch>-unknown-linux-gnu.AppImage`
  (`x86_64` or `aarch64`) and run it.

The app links Slint under the Slint Royalty-free License 2.0; the attribution it
requires is shown in the app's About dialog.

## Update an installed binary

`svelo update --check` reports whether a newer release exists;
`svelo update` installs it in place. It reads the latest **published**
release from the GitHub API (drafts and pre-releases are invisible to it), picks
the archive for the target the binary was built for, verifies the archive
against `SHA256SUMS` and the binary against `release-info.json`, and only then
replaces the running executable. Any mismatch leaves the installed binary
untouched and exits with code 3. A binary built for a target without a release
archive (for example `*-linux-gnu` from `cargo build`) cannot update itself.
`SVELO_UPDATE_API` replaces `https://api.github.com`, e.g. for a mirror.

The lookup, download limit, checksum checks and install live in the crate
`crates/svelo-update`, shared with the desktop app. A request fails
after 30 seconds without progress (connecting, waiting for the response or for
the next bytes); a slow download that keeps moving is not cut off.

## Update the desktop app

The desktop app updates itself from the same published releases. **Help →
Check for updates…** looks for a newer release; the app also checks on its own
at start-up, at most once every 24 hours. Both run in the background; a check at
start-up stays silent unless it finds an update (no network, no release: no
message). A manual check without update says "Svelo is up to date
(version X)", and its errors are shown.

A newer release shows a notice below the header with **Install**, **Release
notes** (opens the release page) and **Later**. Install downloads the package of
the app's target, verifies it against `SHA256SUMS-desktop` and installs it the
way the app was installed:

- **macOS:** the `.app` is swapped from the mounted `.dmg`; **Restart now** quits
  (asking about unsaved changes first) and starts the new bundle with `open -n`.
- **Linux AppImage:** the AppImage file is replaced in place; **Restart now**
  starts it again.
- **Windows:** the `.msi` is saved to the temp directory and runs with
  `msiexec /passive` when the app quits (**Quit and install**, or any later quit).
- Anything else (a binary outside an `.app` bundle or AppImage, such as a
  `cargo build`; an `.app` or AppImage in a folder the user cannot write): the
  release page opens for a manual download.

Any failure, a checksum mismatch included, is shown in the notice and leaves the
installed app untouched. To turn the start-up check off, set in `desktop.toml`
(macOS `~/Library/Application Support/Svelo`, Windows `%APPDATA%\Svelo`,
Linux `$XDG_CONFIG_HOME/svelo`, default `~/.config/svelo`):

```toml
[updates]
check = false
```

The app records the last automatic check there as `last_check` (Unix seconds).
`SVELO_UPDATE_API` replaces the API base here as well.

Tested without network against a local API stub: the 24-hour throttle and the
opt-out, the notice's states, the silent start-up, the AppImage replacement and
the checksum mismatch. **Not tested yet:** an update against a real GitHub
release, the `.dmg` swap and the restart of a real `.app`, the AppImage restart
and the Windows installer run, all in a real app window.

## Report ZIP

The `release-bundle` artifact and the tag release draft include one ZIP containing:

- `report.html`: readable offline report, also printable from the browser.
- `report.json` and `report.txt`: structured and plain-text outcomes.
- `logs/release-malware.log` and `logs/release-signatures.log`, when produced:
  scanner version, signature update and the full scan summary.
- `packages/`: the five unchanged, verified platform archives, their SHA-256
  files and `SHA256SUMS`, only when the applicable gates permit inclusion.
- `CONTENTS.sha256`: checksums for the ZIP contents. The ZIP itself has a separate
  `.zip.sha256` file alongside it.

The report records commit, UTC generation time, platform targets, job outcomes,
artifact hashes and a link to the full pipeline/build logs. Individual platform
build/smoke success is confirmed only when the entire native build matrix passed;
failed matrix runs require inspecting their linked job logs for individual results.
ClamAV scans the platform archives and extracted binaries before the report ZIP
is assembled; the report states this scope explicitly.

On manual runs, the tag-only CI/security jobs are explicitly marked
**not run**, not passed. If any gate failed/cancelled, the ZIP contains only a
diagnostic report and available logs, without binaries. A failed scan before log
creation is recorded as failed without inventing a scan result. Release creation
still requires every original gate **and** successful report packaging.
