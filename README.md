# Airwaves OS Flasher

A cross-platform desktop app that writes **Airwaves OS** — the
[Airframes](https://airframes.io) aviation-data feeder OS — to SD cards and USB
drives, and pre-configures a device for headless first boot. Built with
**Tauri 2 + Rust + React**. Original code, architecturally inspired by
rpi-imager / balenaEtcher / caligula.

See [Airwaves Flasher](https://flasher.airwavesos.com/) for installer availability and the [manual installation guide](https://docs.airframes.io/docs/aros/download/).

> Choose an image → choose a drive → (optionally) customize → write → verify → done.

![Choose an image](docs/screenshots/01-choose-image.png)

| Storage | Customize | Writing | Done |
|---|---|---|---|
| ![](docs/screenshots/02-choose-storage.png) | ![](docs/screenshots/03-customize.png) | ![](docs/screenshots/05-writing.png) | ![](docs/screenshots/06-done.png) |

The visual design mirrors the airwavesos.com "night-watch" aesthetic — ink-dark
navy, an amber beacon accent, Archivo + IBM Plex Mono, film grain and vignette.
Dark and light themes both ship.

---

## What it does

- **Image catalog** — fetches a published `catalog.json` over HTTPS (configurable
  URL) listing every board image per channel (stable / beta / dev), with sizes,
  checksums and release notes. The default catalog also pulls new board images
  from the 50 most recent Airwaves OS releases. Either source can work by itself.
  Custom catalogs are not enriched. You can always pick a **custom image**.
- **Every Armbian board** — the board picker lists all ~314 platforms Armbian
  supports (generated from `armbian-build` via `scripts/gen-catalog.mjs`). Boards
  with a published Airwaves OS image are shown first; the rest are searchable and
  can be flashed from a local file. Pick a board, then a **version** from a
  dropdown that defaults to the channel's latest.
- **Safe drive selection** — lists removable drives only; system/internal disks
  are hidden and the elevated writer re-validates the target independently.
- **Custom image** — pick a local IMG, RAW or ISO, including XZ, gzip, Zstandard
  and single-image ZIP files. No board selection, catalog access or account is
  required. Enter the publisher’s SHA-256 for the selected file if available.
  Only enable **This file is an Airwaves OS image** for a trusted Airwaves OS
  build when you want to pre-configure it. Other local images bypass provisioning.
- **Preflight** — stream the whole image before erasing to check decoding,
  integrity, expanded capacity and alignment. The writer uses the same open
  file for both passes, compares their SHA-256 digests and checks the target
  again before opening it. No temporary copy of the expanded image is needed.
  A matching write cannot establish bootability or hardware compatibility.
- **Streaming write** — downloads (or opens) the image, decompresses
  `.xz` / `.gz` / `.zst` / `.zip` **on the fly** (never staging a decompressed
  copy), writes the raw device, flushes, then **reads back and verifies** by
  SHA-256.
- **First-boot customization** — writes `airwaves-install.json` directly into the
  FAT32 **AWCFG** partition on the card (no OS mount needed), pre-seeding
  hostname, Wi-Fi, time zone, update channel and SSH keys — exactly the fields
  the OS's `airwaves-preconfig` service applies on first boot. Station identity
  (operator, location, feeds) is configured afterwards in the device's web
  dashboard, by design.

---

## Architecture

A thin **unprivileged GUI** plus a small **elevated one-shot helper** — only the
device-touching code ever runs as root/admin, which keeps the auto-updater and
the rest of the app unprivileged.

```
airwaves-flasher (Tauri, unprivileged)
  React UI ⇄ Rust commands (fetch_catalog, list_drives, inspect_image,
                            detect_ssh_keys, start_flash, cancel_flash)
        │ spawns elevated, tails NDJSON → flash://progress events
        ▼
awflash-helper (elevated CLI)
  assert-safe-target → unmount → write → flush → read-back verify
                     → write AWCFG config → eject
```

| Crate | Role |
|---|---|
| `crates/awflash-core` | catalog, enumeration, image inspection, decompress, raw device I/O, verify, FAT customize, escalation |
| `crates/awflash-helper` | the elevated writer; streams `FlashProgress` NDJSON to a file the GUI tails |
| `src-tauri` | the unprivileged Tauri app: commands + flash orchestrator + window chrome |
| `src/` | React 19 + Zustand wizard (runs against a mock in a plain browser) |

macOS uses Authorization Services and authopen in the app. Linux uses `pkexec` → `sudo` → `doas`, Windows `Start-Process -Verb RunAs`
(UAC). See `docs/RESEARCH-PLAN.md` for the full design and rationale.

---

## Develop

Prerequisites: Node 20+, pnpm, Rust 1.89+, and the Tauri 2 system deps for your
OS (https://tauri.app/start/prerequisites).

```bash
pnpm install

# UI only, in a browser, against the mock backend (fast design loop):
pnpm dev          # → http://localhost:1420

# Full desktop app (real Rust backend). Build the elevated helper once so the
# app can find it next to its own binary:
cargo build -p awflash-helper
pnpm tauri dev
```

Run `cargo test --locked -p awflash-core` and `pnpm build` for offline checks.
With Chrome installed, `node scripts/check-wizard.mjs` tests the production
web bundle against simulated media. The helper’s `--dry-run` requires an
unused output filename and creates it exclusively. It never unmounts or
opens a physical target. The normal writer refuses regular files.
For distributable bundles, use the tag workflow. It stages the target-specific
helper and applies `src-tauri/tauri.release.conf.json`. Plain local builds lack
the packaged helper needed on Linux and Windows. Keep releases in draft until
signing and platform-specific hardware testing are complete.

The app icons were generated from the official `airwaves.png` with
`pnpm tauri icon`.

---

## The catalog

The flasher consumes an original, flat schema (see `src/types.ts` and
`docs/catalog.example.json`). Default URL:

```
https://raw.githubusercontent.com/airframesio/airwaves-os/main/flasher/catalog.json
```

The desktop app supplements this list with uploaded board images such as
`Airwaves_OS_1.0.77_Rpi4b_noble_current_6.18.68_minimal.img.xz`. It excludes
LiveUSB, update archives, drafts and assets without a valid SHA-256 digest.
The most recent flashable image can trail the latest dashboard update.

`downloadSha256` checks compressed downloads, including cache hits. Custom
catalog entries without a digest require an exact positive `downloadSize` and bypass
the cache. Drives with unknown capacity cannot be selected.
`sha256` refers to the uncompressed image. The writer verifies the bytes
read back from the device against the stream it wrote when verification is enabled.

**Board + version coverage.** The full device list and the current image set are
generated from the Armbian board configs:

```bash
node scripts/gen-catalog.mjs            # Refresh board metadata from armbian-build
node scripts/gen-catalog.mjs --images-only ../airwaves-os/flasher/catalog.json
```

This data is for the browser mock and board directory. Version
filtering is channel-aware: legacy Armbian-era date versions (`23.11.*`, `24.*`)
are always hidden, stable/beta require `>= 1.0.37`, and dev also permits earlier 1.x builds.

---

## Status / verification

- **Frontend** — simulated release and custom-image flows run in Chrome in CI.
- **Rust backend** — the read-only commands (catalog + GitHub fallback, drive
  enumeration, image inspection incl. xz uncompressed-size parsing, SSH-key
  detection) and the full write/verify/customize pipeline are implemented and
  compile cleanly. The macOS write path uses `/dev/rdiskN` + `F_NOCACHE`; Linux
  uses `O_EXCL`; Windows uses `FILE_FLAG_WRITE_THROUGH`. **The destructive device
  write should be validated against real hardware on each OS before release**
  (the helper supports a regular-file dry-run target for safe pipeline testing).
  See `docs/RESEARCH-PLAN.md §9` (Phases 2–4).

## License

MIT © Airframes
# airwaves-flasher
