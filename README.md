# libre213x

[![CI](https://github.com/libre213x/libre213x/actions/workflows/ci.yml/badge.svg)](https://github.com/libre213x/libre213x/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/libre213x/libre213x)](https://github.com/libre213x/libre213x/releases)
[![crates.io](https://img.shields.io/crates/v/ms213xtool)](https://crates.io/crates/ms213xtool)

Free and Open Source firmware and `ms213xtool` CLI for MacroSilicon MS2130, MS2131, MS2130S, and MS2131S HDMI capture cards.
See [docs/vs-stock.md](docs/vs-stock.md) for differences from stock firmware and image-quality comparisons.

Browser flasher, config, and patcher: https://libre213x.org

| MS2130 | MS2131 | MS2130S | MS2131S |
|:---:|:---:|:---:|:---:|
| <img src="docs/images/boards/ms2130-hagibis-ext.jpg" alt="MS2130" height="150"> | <img src="docs/images/boards/ms2131-hagibis-ext.jpg" alt="MS2131" height="150"> | <img src="docs/images/boards/ms2130s-lanstar-u3plus-ext.jpg" alt="MS2130S" height="150"> | <img src="docs/images/boards/ms2131s-generic-loopout-ext.jpg" alt="MS2131S" height="150"> |

> [!WARNING]
> Back up SPI flash before flashing. Flashing is at your own risk and may brick hardware.
> Independent project unaffiliated with MacroSilicon, provided as-is without warranty. USB VID `0x345F` is kept for compatibility.

## Build

### Host CLI

Prebuilt `x86_64` and `aarch64` binaries for Linux, macOS, and Windows are attached to [GitHub Releases](https://github.com/libre213x/libre213x/releases).
Install from [crates.io](https://crates.io/crates/ms213xtool) with Rust >= 1.85 (`libudev` headers and `pkg-config` required on Linux):

```sh
cargo install ms213xtool
```

Or build from source:

```sh
cargo build --release
cargo install --path host
```

### Firmware

Dependencies:
- `sdcc` >= 4.6.0
- `meson` >= 1.1
- `ninja`
- `python3`

```sh
meson setup build && meson compile -C build && meson test -C build
```

To build firmware and tests without the Rust CLI:

```sh
meson setup build-fw -Dhost=disabled && meson compile -C build-fw && meson test -C build-fw
```

Built images are written to `build/artifacts/`. See [firmware/README.md](firmware/README.md) for targets and [meson_options.txt](meson_options.txt) for options.

## Usage

Flashing, live config, and offline patching are also available in any [supported browser](https://developer.mozilla.org/en-US/docs/Web/API/WebHID_API#browser_compatibility) at https://libre213x.org.

For the `ms213xtool` CLI on Linux, install the udev rules for non-root access:

```sh
sudo install -Dm644 host/udev/71-libre213x.rules /etc/udev/rules.d/71-libre213x.rules && sudo udevadm control --reload && sudo udevadm trigger
```

Back up SPI flash, optionally patch defaults offline, and flash:

```sh
ms213xtool status -w
ms213xtool flash dump backup.bin --recovery
ms213xtool image inspect build/artifacts/ms2131s.bin
ms213xtool image patch build/artifacts/ms2131s.bin custom.bin -s nosig_mode=hold_stream --edid-preset 1080p60-2ch
ms213xtool flash write --backup backup.bin --reboot custom.bin
```

Live RAM controls on open firmware, persisted to flash with `config save`:

```sh
ms213xtool config set nosig_mode hold_stream
ms213xtool tx blank
ms213xtool mixer set capture mix
ms213xtool config save
ms213xtool pattern smpte
ms213xtool reg read xdata 0xFF00 4
```

Recovery from `345f:0001` or Mask ROM:

```sh
ms213xtool flash write --in-recovery --no-backup-check --reboot backup.bin
```

> [!NOTE]
> If the board is unbootable, hold SPI NOR SO pin 2 to GND while plugging in USB to enter Mask ROM recovery.

Run `ms213xtool --help` or `ms213xtool <cmd> --help` for all commands and options.

## Docs

- [firmware/README.md](firmware/README.md): firmware targets and custom builds
- [host/README.md](host/README.md): `ms213xtool` CLI
- [tests/hw/README.md](tests/hw/README.md): Linux hardware test suite
- [docs/tested-boards.md](docs/tested-boards.md): board identification, verified hardware, and onboarding guide
- [docs/vs-stock.md](docs/vs-stock.md): stock firmware issues and root causes
- [docs/](docs/): hardware, register, video, audio, EDID, and USB/HID docs

## License

GPL-2.0-only ([COPYING](COPYING)).
