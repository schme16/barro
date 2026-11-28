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

The updater (task 55) looks for exactly these names, so don't rename them without changing it too.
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
