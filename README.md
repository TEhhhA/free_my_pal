> **Disclaimer:** This project was mostly made by DeepSeek. I do not claim any specific achievement for it.

# instax-pal

Linux CLI, bluetui-style TUI and virtual webcam for the FUJIFILM **instax Pal**
(`FI026`/BO26, Bluetooth Classic SPP) and **instax Pal 2** (`FI054`/BO54, BLE GATT).

Device protocol and firmware notes live in the companion wiki repository.

## Build

Requirements: Linux, BlueZ, Rust, and a paired camera. Optional webcam output uses
`v4l2loopback` (or PipeWire).

```bash
cargo build --release
# binary: target/release/instax-pal
```

## Quick start

```bash
# discover, pair and keep the Bluetooth link open
instax-pal scan
instax-pal --address 88:B4:36:C1:78:A0 pair --force
instax-pal --address 88:B4:36:C1:78:A0 connect

# another terminal; commands reuse the persistent connection
instax-pal device-info
instax-pal camera-info
instax-pal live-view              # auto-detects v4l2loopback, else PipeWire
instax-pal tui
```

Global options: `--address AA:BB:CC:DD:EE:FF`, `--transport auto|spp|ble`,
`--adapter hci0`, `--channel N` (Default SPP RFCOMM channel is 6).

## Commands

Names follow the Android app / firmware protocol domains.

| Domain | Commands |
|---|---|
| Connection | `scan`, `pair`, `connect`, `tui` |
| Information | `device-info`, `camera-info`, `support-function-info`, `camera-settings-get`, `identify-information`, `additional-camera-info`, `sw-information`, `image-auto-upload-info`, `camera-log`, `usb-enable` |
| Live view | `live-view`, `capture` |
| Image transfer | `image-manual-info`, `image-manual-transfer`, `image-manual-transfer-all`, `image-auto-transfer` |
| Shooting | `interval-record` |
| Parameters | `parameter-read`, `parameter-read-all`, `parameter-write`, `set-date-time` |
| Sound | `sound-play-status`, `sound-play-start`, `sound-play-stop`, `sound-register`, `sound-download-cancel` |
| Effects (Pal 2) | `effects-get-all`, `effects-set`, `effects-set-all`, `effects-set-remote-capture`, `effects-information` |
| Misc | `camera-command`, `led-pattern`, `raw`, `shut-down` |

Run `instax-pal <command> --help` for arguments.

## Webcam

`live-view` writes MJPEG frames to the first v4l2loopback device found, or to a
PipeWire virtual camera if none exists. Use `--v4l2 /dev/videoN`, `--pipewire`,
`--file stream.mjpeg`, `--stdout`, `--duration N`; optional `--flash`, `--format`,
`--film`, `--effect`.

`sudo ./setup-webcam-name.sh` (one-time) labels the v4l2loopback device `Instax Pal`.

## TUI

`instax-pal tui` starts live view and exposes all commands in a menu (`m`/`?`).

- `c` capture · `a` auto-transfer · `g` gallery · `v` toggle live view
- `f` cycle flash · `r` refresh · `q` quit
- Gallery: arrows select media/image, `t` image type, `Enter` fetch, `A` fetch all
- Menu forms: `Tab`/arrows field, `Enter` submit, `Esc` cancel, `Ctrl-U` clear

Photos are saved under `./instax_photos/`.

## Notes

- One request is in flight per camera connection; the `connect` daemon keeps the
  link (and sound playback) alive between commands and pings every 10 s.
- Sound slots are 1-based: voice shutter 1..5, BGM 1..6.
- Effects require Pal 2; firmware flashing is intentionally not wrapped (`raw` can
  still send arbitrary SIDs — use with care).
- Pairing EACCES usually means a stale bond: run `pair --force`.
- If a browser holds the v4l2loopback device open, start `live-view` first or
  restart the browser; the producer adapts to MJPG if needed.
