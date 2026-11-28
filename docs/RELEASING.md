# Releasing

Barro is built and released by GitHub Actions (`.github/workflows/`). You never build a release
by hand.

## What runs when

- **Every push and pull request** (`test.yml`): `cargo test --release` on Linux, with no GPU. A red
  run on `development` means something broke that doesn't need a card to find.
- **A pull request to `main`** (`release.yml`, when it's opened, gets new commits or is reopened):
  builds Windows, macOS and Linux, then keeps **one draft release** for that version holding the
  builds. More commits to the pull request rebuild and replace the files in the same draft, so
  you never end up with a pile of drafts.

Nothing is published automatically. When the builds look right, open the draft on the Releases
page and press **Publish release**; that creates the tag.

## The version

The version is `version` in `Cargo.toml`, and the release is tagged `v<version>` (`v0.1.0`). Raise it
before the pull request that should ship as something new. If a published release already has the
tag, the run stops at its first step and says so, rather than touching it.

The notes are the commit subjects in the pull request, one line each, so write them for a person
reading a changelog.

## File names

The updater (`src/update.rs`) looks for exactly these names, so don't rename them without changing it too.
`<version>` is the number from `Cargo.toml`, without the `v`.

| File | What it is |
| --- | --- |
| `barro-<version>-windows-x86_64.zip` | `barro.exe` (icon inside, no installer, no C++ runtime to add) and the licence, in a folder |
| `barro-<version>-macos-universal.zip` | `Barro.app`, one build for both Apple silicon and Intel, macOS 11 or later |
| `barro-<version>-linux-x86_64.AppImage` | one file you make executable and run |
| `barro-<version>-linux-x86_64.tar.gz` | the binary, `barro.svg` and `barro.desktop` in a folder, for people who'd rather not use an AppImage |
| `barro-<version>-SHA256SUMS.txt` | a checksum for each file above, as `sha256sum` writes them |

## Good to know

- The macOS app is signed ad hoc, not with a developer account, so the first time you open it,
  right-click it and choose **Open**. Windows will show its own "unknown publisher" warning the
  same way, until there's a certificate.
- The Linux build is made on Ubuntu 22.04 so it runs on anything with a glibc that old or newer.
  The graphics, X11 and Wayland libraries are loaded at run time from the machine, not packed in.
- Icons come from `assets/icon/barro.svg` through `scripts/render-icons.sh`: the workflow renders
  `barro.ico` and `barro.icns` each time, and `build.rs` puts the `.ico` into the Windows `.exe`
  when `BARRO_ICO` names it. A plain `cargo build` needs none of that.
- The pen code is Linux only (`cfg(target_os = "linux")`); on Windows and macOS a pen's pressure
  arrives as touch force. Check the other targets compile without a runner:
  `rustup target add x86_64-pc-windows-gnu && cargo check --release --target x86_64-pc-windows-gnu`.
  There's no way to check macOS from Linux, so a change near `cfg` gates waits for the pull
  request's macOS job.
- The workflows use only the built-in `GITHUB_TOKEN`, and only the last job (**Draft release**) may
  write. Actions are pinned to a full commit, with the version beside it; move them on purpose.
- A pull request from a fork builds but makes no draft, since its token can't write.

## How Barro updates itself

Barro asks GitHub for the newest **published** release (`releases/latest`, so a draft never shows
and nobody is offered a build you're still trying) a few seconds after it starts, on a worker
thread, at most once a day. Offline, rate limited or nothing newer, it says nothing. If the release
is newer than `Cargo.toml`'s version it asks **Update now**, **Not now** or **Skip this version**,
and remembers the answer, so each version is asked about once. **File > Check for updates now**
asks again by hand, and **File > Check for updates by itself** turns the daily check off. The
settings live in `update.json` in Barro's config folder (`~/.config/barro`, `%APPDATA%\Barro`,
`~/Library/Application Support/Barro`).

On yes it downloads the file for this system, checks its size against GitHub's and its sha256
against `barro-<version>-SHA256SUMS.txt`, and only then swaps it in:

- **AppImage** (the file named by `$APPIMAGE`) and **tarball** (the `barro` binary): renamed over the
  old one, which the running Barro keeps using until it closes.
- **Windows**: the running `barro.exe` is renamed to `barro.exe.old`, the new one takes its name, and
  the next start deletes the `.old`.
- **macOS**: the new `Barro.app` is unpacked beside the old one, the old one renamed away and
  deleted.

It then offers **Restart now**. That goes through the same unsaved-changes question as closing, so
work is saved first or kept in the recovery folder, never lost. If Barro isn't somewhere it can
write beside itself (an install owned by someone else), there's no checksums file, or no build for
this system, it only offers the release page.

The checksum catches a damaged or cut-short download, not a release tampered with by someone who can
write to the repository (the checksums sit beside the files). Builds aren't signed yet.
