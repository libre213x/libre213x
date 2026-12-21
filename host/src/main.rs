// SPDX-License-Identifier: GPL-2.0-only

#![forbid(unsafe_code)]

//! Control, inspect, configure, and flash MacroSilicon MS213x HDMI capture devices.

mod cli;

use cli::config::ResolvedSetOp;
use cli::output;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};

use ms213xtool::chip::{ChipError, WriteMode};
use ms213xtool::hid::{DeviceSelector, TransportError};
use ms213xtool::proto::cfg::{
    EDID_HPD_HOLD_DEFAULT_MS, EDID_HPD_HOLD_MAX_MS, EDID_HPD_HOLD_MIN_MS, TestgenMode,
};
use ms213xtool::proto::image::OsdFit;

const TOP_AFTER_HELP: &str = "\
Examples:
  ms213xtool status                                    Show chip/firmware info and live telemetry
  ms213xtool flash dump backup.bin --recovery          Back up SPI flash via recovery mode
  ms213xtool image patch fw.bin custom.bin -s nosig_mode=hold_stream
  ms213xtool flash write --backup backup.bin --reboot custom.bin";

const LIST_AFTER_HELP: &str = "\
Use --port, --serial, or --index on other commands when multiple devices are attached.";

const STATUS_AFTER_HELP: &str = "\
Shows chip/firmware/USB/capabilities info on open, stock, and 345f:0001 recovery modes.
Includes lightweight live telemetry on open firmware. Pass --full for raw hardware registers.

Examples:
  ms213xtool status                    One-shot device info and live telemetry
  ms213xtool status -w                 Refresh every 100 ms
  ms213xtool status -w 250             Refresh every 250 ms
  ms213xtool status --changes --json   Stream one NDJSON line per state change
  ms213xtool status --full             Full low-level register dump (when not capturing)";

const WATCH_AFTER_HELP: &str = "\
Polls open-firmware zero-MMIO telemetry (0x1F20/0x1F40) and emits edge-triggered events:
snapshot, signal_lock, signal_loss, mode_change, color_change, hdr_change, audio_rate.

Examples:
  ms213xtool watch                              Human-readable event stream
  ms213xtool watch --json                       Single-line NDJSON stream on stdout
  ms213xtool watch --count 1 --json             Emit initial snapshot and exit 0
  ms213xtool watch --exec ./on_hdmi_event.sh    Run hook with MS213X_* env vars on each event";

const FLASH_AFTER_HELP: &str = "\
Examples:
  ms213xtool flash dump backup.bin --recovery
  ms213xtool flash write --dry-run --backup backup.bin --reboot
  ms213xtool flash write --backup backup.bin --reboot build/artifacts/ms2131s.bin
  ms213xtool flash write --in-recovery --no-backup-check --reboot backup.bin";

const FLASH_DUMP_AFTER_HELP: &str = "\
Strictly read-only by default. Pass --recovery for a clean backup before flashing.

Examples:
  ms213xtool flash dump backup.bin --recovery    Recommended full flash backup before flashing
  ms213xtool flash dump fw.bin --image-only      Save firmware image region only";

const FLASH_WRITE_AFTER_HELP: &str = "\
Verifies live flash against --backup before erasing, erases only needed 4 KiB sectors,
and verifies 100% of written bytes via SHA-256 readback.

Examples:
  ms213xtool flash dump backup.bin --recovery
  ms213xtool flash write --dry-run --backup backup.bin --reboot
  ms213xtool flash write --backup backup.bin --reboot build/artifacts/ms2131s.bin
  ms213xtool flash write --in-recovery --no-backup-check --reboot backup.bin
  ms213xtool flash write --wait-replug --port 4-2 --no-backup-check --reboot -y fw.bin";

const IMAGE_AFTER_HELP: &str = "\
Strictly offline (no USB access). Inspect or customize .bin firmware images and flash dumps.

Examples:
  ms213xtool image inspect build/artifacts/ms2131s.bin
  ms213xtool image inspect backup.bin --extract-edid stock.edid
  ms213xtool image patch ms2131s.bin hsdaoh.bin --preset hsdaoh
  ms213xtool image patch ms2131s.bin custom.bin -s nosig_mode=hold_stream --edid-preset 1080p60-2ch";

const IMAGE_INSPECT_AFTER_HELP: &str = "\
Strictly offline (no USB access). Works on firmware .bin images and raw flash dumps.

Examples:
  ms213xtool image inspect build/artifacts/ms2131s.bin
  ms213xtool image inspect backup.bin --extract-edid stock.edid";

const IMAGE_PATCH_AFTER_HELP: &str = "\
Strictly offline (no USB access). Updates all firmware checksums automatically.
Use repeatable -s/--set KEY=VAL with the same keys and values as 'ms213xtool config set'.

Examples:
  ms213xtool image patch ms2131s.bin hsdaoh.bin --preset hsdaoh
  ms213xtool image patch ms2131s.bin custom.bin -s nosig_mode=hold_stream --edid-preset 1080p60-2ch
  ms213xtool image patch ms2131s.bin branded.bin --splash logo.png --splash-dither
  ms213xtool flash write --backup backup.bin --reboot custom.bin";

const CONFIG_AFTER_HELP: &str = "\
Open firmware only. Changes take effect immediately in RAM and reset on unplug
until 'ms213xtool config save' persists them to 2-sector SPI flash NVS.

Examples:
  ms213xtool config get                           Show all live settings
  ms213xtool config set nosig_mode hold_stream    Hold last frame on signal loss (RAM only)
  ms213xtool config save                          Persist live config (+ mixer) to SPI flash NVS
  ms213xtool config reset-saved                   Erase saved NVS and restore factory defaults
  ms213xtool config preset                        List built-in configuration presets (offline)
  ms213xtool config preset hsdaoh                 Apply bit-exact raw hsdaoh profile in 1 command
  ms213xtool config diff                          Show settings changed from firmware defaults
  ms213xtool config export profile.toml           Save current changes to a profile file
  ms213xtool config import profile.toml           Apply settings from a profile file into RAM
  ms213xtool config reset                         Revert live RAM settings to firmware defaults";

const CONFIG_PRESET_AFTER_HELP: &str = "\
Omit <NAME> to list built-in presets offline, or pass --show <NAME> to print a preset profile.
Applying a preset writes volatile RAM settings immediately (resets on unplug). Use
'ms213xtool config save' to persist to NVS or 'ms213xtool image patch --preset <NAME>' to bake into a .bin.

Examples:
  ms213xtool config preset                 List built-in presets (offline)
  ms213xtool config preset --show hsdaoh   Show hsdaoh preset profile (offline)
  ms213xtool config preset hsdaoh          Apply hsdaoh raw bit-exact profile to live RAM";

const CONFIG_SET_AFTER_HELP: &str = "\
Changes take effect immediately in RAM and reset on unplug (open firmware only).
Run 'ms213xtool config save' to persist to NVS, or use 'ms213xtool image patch -s KEY=VAL'.

Valid keys and values:
  nosig_mode       colorbar | hold_stream
                     Output when HDMI signal is lost: test bars or hold last frame
  raw_bypass_mode  0 | 1 | 2 | 3
                     0: normal pipeline (default)
                     1: bypass color/sharpness (V2 no width throttle, V3 RGB24 bypass)
                     2: V3 transparent RGB24 bypass (no 4:2:2 effect on V2)
                     3: full raw bit-exact pass-through (e.g. for hsdaoh)
  sharpness        true | false  (also: on/off, 1/0)
                     Hardware sharpness filter (forced off in MJPEG and raw bypass)
  mjpeg_q_default  auto | q75 | q55 | q35 | q25
                     Default MJPEG quantization quality
  mjpeg_vehc_mode  neutral | stock
                     MJPEG color matrix: neutral (true colors) or stock (boosted)
  spdif_out_mode   true | false  (also: on/off, 1/0)
                     Enable SPDIF/I2S audio output (requires SPDIF-capable firmware)
  edid_mode        auto | fallback
                     EDID source: copy HDMI loop-out (auto) or use built-in (fallback)
  pu_brightness    0..=100   Picture brightness default (neutral: 50)
  pu_contrast      0..=100   Picture contrast default (neutral: 50)
  pu_hue           0..=100   Picture hue default (neutral: 50)
  pu_saturation    0..=100   Picture saturation default (neutral: 50)
  pu_def           B,C,H,S   Set all four picture defaults at once (each 0..=100)
  aspect_mode      stretch | aspect | native
                     Scaling mode: stretch to fill, preserve ratio, or no scaling with the
                     source 1:1 in the top-left corner (non-S chips only)
  deinterlace      auto | bypass
                     Interlaced HDMI handling: hardware deinterlacer or raw pass-through
  rgb_limit        auto | off | on
                     Full-to-limited RGB range conversion (V2 0xF039[4], V3 0xF135[0])
  low_latency      auto | genlock
                     Single-buffer / output genlock sync within 1.5 Hz (1-frame lag)

Note: 'serial' is read-only at runtime. Change it offline with 'ms213xtool image patch --serial'.

Examples:
  ms213xtool config set nosig_mode hold_stream
  ms213xtool config set raw_bypass_mode 3
  ms213xtool config set pu_def 50,50,50,50";

const EDID_AFTER_HELP: &str = "\
Defaults to 'read' when no subcommand is given. Uploaded EDIDs live in RAM and
reset on unplug. Use 'ms213xtool image patch --edid' or '--edid-preset' for a permanent EDID.

Examples:
  ms213xtool edid                               Show active EDID summary
  ms213xtool edid read live.edid                Save active EDID to a binary file
  ms213xtool edid presets                       List built-in EDID presets (offline)
  ms213xtool edid write --preset 1080p60-2ch    Load a built-in preset in RAM and pulse HPD
  ms213xtool edid write custom.edid             Load a 128- or 256-byte EDID file in RAM
  ms213xtool edid restore                       Restore firmware default / loop-out EDID";

const MIXER_AFTER_HELP: &str = "\
MS2131S open firmware only (CJC8988 codec + S-series hardware 3-way mixer).
Defaults to 'get' when no subcommand is given. Changes live in RAM until 'config save'.

Examples:
  ms213xtool mixer                         Show live routing, gains, mute, and jack status
  ms213xtool mixer set capture mix         Mix HDMI audio + 3.5 mm mic into USB capture
  ms213xtool mixer set balance 160         Weight MIX2 toward HDMI (0=mic, 128=sum, 255=HDMI)
  ms213xtool mixer set monitor mix         Route capture mix to 3.5 mm headphone jack
  ms213xtool mixer set mic_gain 40         Set CJC8988 mic PGA gain (0..63, +0.75 dB/step)
  ms213xtool mixer set hp_vol 240          Set CJC8988 headphone DAC volume (0..255)
  ms213xtool mixer reset                   Reset live mixer and codec gains to boot defaults
  ms213xtool config save                   Persist live config and mixer settings to flash NVS";

const MIXER_SET_AFTER_HELP: &str = "\
Valid keys and values (volatile RAM, resets on unplug until 'ms213xtool config save'):
  capture    auto | hdmi | mic | mix
               USB capture source (auto uses P0.6 mic jack detect)
  monitor    hdmi | mix | usb_out | mix_usb
               3.5 mm headphone DAC source (usb_out/mix_usb require -Duac_out=true)
  balance    0..=255
               HDMI vs Mic MIX2 balance (0=100% mic/line, 128=50/50 sum, 255=100% HDMI)
  mic_gain   0..=63
               CJC8988 R0/R1 mic PGA gain (-17.25 dB to +30.00 dB, default 35 = +9.00 dB)
  mic_mute   true | false  (also: on/off, 1/0)
               Mute CJC8988 mic PGA (R0/R1) and ADC (R21/R22)
  adc_vol    0..=255
               CJC8988 R21/R22 ADC digital volume (0=mute, 195=0.0 dB, 255=+30.0 dB)
  hp_vol     0..=255
               CJC8988 R10/R11 headphone DAC volume (0=mute, 232=-11.5 dB, 255=0.0 dB)
  hp_mute    true | false  (also: on/off, 1/0)
               Soft-mute CJC8988 headphone DAC (R5 + R10/R11)

Examples:
  ms213xtool mixer set capture mix
  ms213xtool mixer set monitor usb_out
  ms213xtool mixer set mic_mute on
  ms213xtool mixer set hp_vol 240";

const OSD_AFTER_HELP: &str = "\
Live SDRAM no-signal OSD banner control (S-series V3 open firmware, volatile RAM).
Swaps custom BRB/splash PNG banners directly in live SDRAM without erasing or wearing
SPI flash, resets on unplug. For permanent flash splash slots, use 'ms213xtool image patch --splash'.

Examples:
  ms213xtool osd                            Show live SDRAM OSD banner state
  ms213xtool osd upload brb.png             Upload a PNG banner live to SDRAM
  ms213xtool osd upload brb.png --dither    Upload with Floyd-Steinberg dithering
  ms213xtool osd upload brb.png --force     Display banner even with HDMI input active
  ms213xtool osd clear                      Clear live SDRAM banner and restore default";

const PATTERN_AFTER_HELP: &str = "\
Hardware AV test pattern generator and A/V sync calibrator (S-series V3 open firmware).
Works with zero HDMI input on the no-signal canvas, or pass --force to override live HDMI.

Modes:
  status   Show active test pattern state (default when omitted, read-only)
  off      Disable test pattern and restore normal no-signal/HDMI behavior
  smpte    SMPTE 75% color bars, reverse bars, and PLUGE black/white reference
  checker  1-px H/V resolution stripes, checkerboard, multiburst, and 4:4:4 chroma blocks
  ramp     16-step discrete gray strip and smooth 0..255 Gray/R/G/B vertical gradients
  avsync   A/V sync flash+beep: 1-frame 100% white flash + 1 kHz UAC beep every 60 frames

Examples:
  ms213xtool pattern                  Show active test pattern state
  ms213xtool pattern smpte            Show SMPTE 75% color bars + PLUGE
  ms213xtool pattern checker          Check 1:1 pixel sharpness and 4:4:4 chroma
  ms213xtool pattern ramp             Check 0..255 grayscale and RGB banding
  ms213xtool pattern avsync --force   Measure OBS/PipeWire A/V sync offset with flash+beep
  ms213xtool pattern off              Disable test pattern";

const TX_AFTER_HELP: &str = "\
Hardware HDMI TX loop-out and privacy blanking control (open firmware, 0% CPU overhead).
Privacy blank defaults to --scope both (blanks BOTH HDMI loop-out and USB capture).
Partial privacy scopes (--scope loopout or --scope capture) emit a persistent warning banner.
Transient blank/AVMUTE states are never saved to NVS; preferences persist via 'config save'.

Examples:
  ms213xtool tx                                    Show live TX and privacy control state
  ms213xtool tx blank                              Blank BOTH loop-out and USB capture (safe default)
  ms213xtool tx blank #000040 --mute-audio         Blank both with custom RGB and audio mute
  ms213xtool tx blank --cap-pattern colorbar       Blank both using HW colorbar on USB capture
  ms213xtool tx blank --scope loopout              Blank HDMI loop-out only (USB capture stays LIVE!)
  ms213xtool tx blank off                          Unblank both outputs
  ms213xtool tx audio-src mic                      Replace HDMI loop-out audio with 3.5 mm mic (MS2131S)
  ms213xtool tx audio-vol -6dB                     Attenuate HDMI TX audio by 6 dB
  ms213xtool tx avmute on                          Send HDMI GCP Set_AVMUTE packet
  ms213xtool tx hdr strip                          Strip HDR DRM InfoFrame on loop-out
  ms213xtool tx dvi force                          Force DVI (no audio/InfoFrames) on loop-out
  ms213xtool tx reset                              Reset TX/privacy settings to defaults";

const TX_BLANK_AFTER_HELP: &str = "\
Safety default: --scope both blanks BOTH HDMI loop-out and USB capture atomically.
Colors: white (default #FFFFFF), black, blue, green, red, gray, fosdem (#AB1B93), #RRGGBB, or R,G,B ('off' unblanks).
Passing white, black, blue, green, or red without --cap-pattern automatically syncs USB capture to the same color.
Capture patterns (--cap-pattern): white (default, 0x04), black (0x11), blue (0x01), green (0x02), red (0x03),
grid (0x05), hgrad (0x06), vgrad (0x07), colorbar (0x08), hramp (0x09), vramp (0x0A),
graybars (0x0B), rgbw (0x0C), stripes (0x0D), redramp (0x0E), greenramp (0x0F), blueramp (0x10), or 0..=17.

Examples:
  ms213xtool tx blank                                Blank both outputs with matching solid white (#FFFFFF / 0x04)
  ms213xtool tx blank blue                           Blank both outputs with matching solid blue (#0000FF / 0x01)
  ms213xtool tx blank black --cap-pattern colorbar   Black loop-out + 8-color SMPTE USB capture
  ms213xtool tx blank --scope capture                Blank USB capture only (HDMI loop-out stays LIVE!)
  ms213xtool tx blank off                            Unblank both outputs";

const REG_AFTER_HELP: &str = "\
Low-level chip memory and register access for debugging.

Examples:
  ms213xtool reg read xdata 0xFF00 4                       Read chip ID bytes
  ms213xtool reg read sfr 0xC7                             Read SPI config SFR
  ms213xtool reg write xdata 0xF01D 0x00 --mask 0x0F       Dry-run preview
  ms213xtool reg write xdata 0xF01D 0x00 --mask 0x0F --apply";

const REG_READ_AFTER_HELP: &str = "\
Examples:
  ms213xtool reg read xdata 0xFF00 4    Read chip ID bytes
  ms213xtool reg read sfr 0xC7          Read SPI config SFR";

const REG_WRITE_AFTER_HELP: &str = "\
Dry-run by default: previews the change without writing until --apply is passed.

Examples:
  ms213xtool reg write xdata 0xF01D 0x00 --mask 0x0F          Dry-run preview
  ms213xtool reg write xdata 0xF01D 0x00 --mask 0x0F --apply  Commit and read back";

/// Control, inspect, configure, and flash MacroSilicon MS213x HDMI capture devices.
#[derive(Debug, Parser)]
#[command(
    name = "ms213xtool",
    version,
    about = "Control, inspect, configure, and flash MacroSilicon MS213x HDMI capture devices",
    after_help = TOP_AFTER_HELP
)]
pub struct Cli {
    /// Emit machine-readable JSON on stdout (progress and diagnostics go to stderr).
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Args, Clone, Default)]
pub struct DeviceArgs {
    /// Select device by USB physical port (e.g. 1-2.3 or usb-0000:00:14.0-2.3).
    #[arg(
        long,
        global = true,
        value_name = "PORT",
        help_heading = "Device Selection"
    )]
    pub port: Option<String>,

    /// Select device by exact OS device path (e.g. /dev/hidraw0 or /dev/bus/usb/001/005).
    #[arg(long, global = true, help_heading = "Device Selection")]
    pub path: Option<String>,

    /// Select device by 0-based index from 'ms213xtool list'.
    #[arg(long, global = true, help_heading = "Device Selection")]
    pub index: Option<usize>,

    /// Filter by USB vendor ID in hex (e.g. 345f or 0x345f).
    #[arg(long, global = true, value_parser = parse_u16_hex, help_heading = "Device Selection")]
    pub vid: Option<u16>,

    /// Filter by USB product ID in hex (e.g. 2133 or 0x2133).
    #[arg(long, global = true, value_parser = parse_u16_hex, help_heading = "Device Selection")]
    pub pid: Option<u16>,

    /// Filter by USB serial string.
    #[arg(long, global = true, help_heading = "Device Selection")]
    pub serial: Option<String>,
}

impl DeviceArgs {
    pub fn to_selector(&self) -> DeviceSelector {
        DeviceSelector {
            vid: self.vid,
            pid: self.pid,
            serial: self.serial.clone(),
            path: self.path.clone(),
            port: self.port.clone(),
            index: self.index,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List connected MS213x devices and USB ports (read-only).
    #[command(after_help = LIST_AFTER_HELP)]
    List {
        #[command(flatten)]
        device: DeviceArgs,
    },

    /// Show chip/firmware/USB info and live HDMI/UVC/UAC telemetry (-w to watch).
    #[command(after_help = STATUS_AFTER_HELP)]
    Status {
        #[command(flatten)]
        device: DeviceArgs,

        /// Refresh continuously every N milliseconds (default: 100, range: 20..=60000).
        #[arg(
            short = 'w',
            long,
            value_name = "MS",
            num_args = 0..=1,
            default_missing_value = "100",
            value_parser = parse_watch_ms_arg
        )]
        watch: Option<u64>,

        /// Poll and output only on initial sample and when status changes (implies --watch 100).
        #[arg(long)]
        changes: bool,

        /// Read all low-level HDMI, audio, scaler, PLL, MJPEG, TX, and OSD registers (refused while capturing unless --force).
        #[arg(long)]
        full: bool,

        /// Allow --full register reads while video capture is active (may drop frames on non-S chips).
        #[arg(short = 'f', long, requires = "full")]
        force: bool,
    },

    /// Watch HDMI/UVC/UAC state changes and optionally trigger an external hook command.
    #[command(after_help = WATCH_AFTER_HELP)]
    Watch {
        #[command(flatten)]
        device: DeviceArgs,

        /// Polling interval in milliseconds (default: 100, range: 20..=60000).
        #[arg(
            long,
            value_name = "MS",
            default_value_t = cli::status::WATCH_DEFAULT_MS,
            value_parser = parse_watch_interval_arg
        )]
        interval: u64,

        /// Execute command via shell whenever an event is emitted (receives MS213X_* env vars).
        #[arg(long, value_name = "CMD")]
        exec: Option<String>,

        /// Stop cleanly after emitting N events (must be >= 1).
        #[arg(long, value_name = "N", value_parser = parse_watch_count_arg)]
        count: Option<u64>,
    },

    /// Run full read-only diagnostics (USB speed, permissions, firmware, HDMI, V4L2/ALSA).
    Doctor {
        #[command(flatten)]
        device: DeviceArgs,
    },

    /// Back up or write SPI flash firmware images.
    #[command(after_help = FLASH_AFTER_HELP)]
    Flash {
        #[command(flatten)]
        device: DeviceArgs,

        #[command(subcommand)]
        action: FlashCommand,
    },

    /// Inspect or customize offline .bin firmware images (no USB access).
    #[command(after_help = IMAGE_AFTER_HELP)]
    Image {
        #[command(subcommand)]
        action: ImageCommand,
    },

    /// Manage live RAM settings and persistent SPI flash NVS (open firmware).
    #[command(after_help = CONFIG_AFTER_HELP)]
    Config {
        #[command(flatten)]
        device: DeviceArgs,

        #[command(subcommand)]
        action: ConfigCommand,
    },

    /// Read, test, or restore HDMI EDID and pulse HPD (temporary in RAM).
    #[command(after_help = EDID_AFTER_HELP)]
    Edid {
        #[command(flatten)]
        device: DeviceArgs,

        #[command(subcommand)]
        action: Option<EdidCommand>,
    },

    /// Control MS2131S hardware audio mixer and CJC8988 mic/headphone codec.
    #[command(after_help = MIXER_AFTER_HELP)]
    Mixer {
        #[command(flatten)]
        device: DeviceArgs,

        #[command(subcommand)]
        action: Option<MixerCommand>,
    },

    /// Upload or clear a live SDRAM no-signal OSD banner without SPI flash wear (S-series V3).
    #[command(after_help = OSD_AFTER_HELP)]
    Osd {
        #[command(flatten)]
        device: DeviceArgs,

        #[command(subcommand)]
        action: Option<OsdCommand>,
    },

    /// Hardware AV test pattern generator and A/V sync flash+beep (S-series V3 open firmware).
    #[command(after_help = PATTERN_AFTER_HELP)]
    Pattern {
        #[command(flatten)]
        device: DeviceArgs,

        /// Pattern mode: status (default), off, smpte, checker, ramp, or avsync.
        #[arg(value_enum)]
        mode: Option<PatternModeArg>,

        /// Override live HDMI input (by default pattern displays on no-signal only).
        #[arg(short = 'f', long)]
        force: bool,
    },

    /// HDMI TX loop-out and privacy blanking control (0% CPU hardware control).
    #[command(after_help = TX_AFTER_HELP)]
    Tx {
        #[command(flatten)]
        device: DeviceArgs,

        #[command(subcommand)]
        action: Option<TxCommand>,
    },

    /// [debug] Read or write raw chip registers (reg write is dry-run by default).
    #[command(after_help = REG_AFTER_HELP)]
    Reg {
        #[command(flatten)]
        device: DeviceArgs,

        #[command(subcommand)]
        action: RegCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum FlashCommand {
    /// Back up current SPI flash to a .bin file (read-only).
    #[command(after_help = FLASH_DUMP_AFTER_HELP)]
    Dump {
        /// Output .bin file path.
        #[arg(value_name = "OUT")]
        out: PathBuf,

        /// Start offset in flash bytes (decimal or 0x hex, default: 0).
        #[arg(long, value_parser = parse_u32_auto)]
        offset: Option<u32>,

        /// Number of bytes to read (decimal or 0x hex, default: full flash).
        #[arg(long, value_parser = parse_u32_auto)]
        len: Option<u32>,

        /// Save only the firmware image (and splash slots if present) instead of the whole flash chip.
        #[arg(long)]
        image_only: bool,

        /// Switch to recovery mode for a clean read, then exit recovery when done.
        #[arg(long)]
        recovery: bool,

        /// Leave the device in recovery mode after dumping (requires --recovery).
        #[arg(long, requires = "recovery")]
        stay_in_recovery: bool,

        /// Seconds to wait for USB re-enumeration when switching modes.
        #[arg(long, default_value_t = 10.0, value_name = "SECS")]
        timeout: f64,
    },

    /// Write a .bin firmware image to SPI flash (with backup check and SHA-256 verify).
    #[command(after_help = FLASH_WRITE_AFTER_HELP)]
    Write(Box<FlashWriteArgs>),
}

#[derive(Debug, Args)]
pub struct FlashWriteArgs {
    /// Firmware .bin image to write (omit when using --dry-run).
    #[arg(value_name = "IMAGE")]
    pub image: Option<PathBuf>,

    /// Test recovery entry and flash readback without erasing or writing.
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// Verified backup .bin required before erasing (in --dry-run: file to verify against).
    #[arg(long, value_name = "FILE")]
    pub backup: Option<PathBuf>,

    /// Skip matching live flash against --backup before erasing (for rescue/recovery).
    #[arg(long)]
    pub no_backup_check: bool,

    /// Allow flashing an image for another chip in the same family (non-S vs S-series mismatch is always blocked).
    #[arg(long)]
    pub force_target: bool,

    /// Device is already in recovery / Mask ROM mode (skip sending recovery command).
    #[arg(long)]
    pub in_recovery: bool,

    /// Wait for USB replug (5 ms poll), retry udev EACCES/EBUSY, and immediately catch into recovery mode.
    #[arg(long, conflicts_with = "in_recovery")]
    pub wait_replug: bool,

    /// Reboot into the new firmware after verification (automatic cold reboot on capable open firmware, else prompts to replug).
    #[arg(long)]
    pub reboot: bool,

    /// Flash write method (default: auto selects fastest supported mode).
    #[arg(long, value_enum, default_value_t = WriteModeArg::Auto)]
    pub write_mode: WriteModeArg,

    /// Seconds to wait for USB replug / recovery re-enumeration (default: 10, or 60 with --wait-replug).
    #[arg(long, value_name = "SECS")]
    pub timeout: Option<f64>,

    /// Skip confirmation prompt (required when running non-interactively).
    #[arg(short = 'y', long)]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum ImageCommand {
    /// Inspect an offline .bin firmware file (target, checksums, defaults, EDID, splash).
    #[command(after_help = IMAGE_INSPECT_AFTER_HELP)]
    Inspect {
        /// Path to a firmware .bin image or SPI flash dump.
        file: PathBuf,

        /// Save the first embedded EDID block to this file.
        #[arg(long, value_name = "FILE")]
        extract_edid: Option<PathBuf>,
    },

    /// Customize a .bin image offline (permanent defaults, EDID, splash logo, USB names/serial).
    #[command(after_help = IMAGE_PATCH_AFTER_HELP)]
    Patch(Box<PatchArgs>),
}

#[derive(Debug, Args)]
pub struct PatchArgs {
    /// Input firmware .bin file.
    pub input: PathBuf,

    /// Output path for the customized .bin file.
    #[arg(value_name = "OUT")]
    pub out: PathBuf,

    /// Allow overwriting <INPUT> in place when <OUT> points to the same file.
    #[arg(short = 'f', long)]
    pub force: bool,

    /// Set a permanent MSCF default (repeatable, e.g. -s nosig_mode=hold_stream -s raw_bypass_mode=3).
    #[arg(short = 's', long = "set", value_name = "KEY=VAL", value_parser = parse_patch_set_arg)]
    pub set: Vec<ResolvedSetOp>,

    /// Apply a built-in configuration preset as base (e.g. hsdaoh, overridden by --profile and -s flags).
    #[arg(long, value_name = "NAME")]
    pub preset: Option<String>,

    /// Load base settings from a JSON or TOML profile (CLI flags override profile values).
    #[arg(long, value_name = "FILE")]
    pub profile: Option<PathBuf>,

    /// Replace built-in 256-byte fallback EDID with a validated EDID file.
    #[arg(long, value_name = "EDID.BIN", conflicts_with = "edid_preset")]
    pub edid: Option<PathBuf>,

    /// Replace built-in 256-byte fallback EDID with a preset (see 'ms213xtool edid presets').
    #[arg(long, value_name = "NAME", conflicts_with = "edid")]
    pub edid_preset: Option<String>,

    /// Set USB vendor ID in hex (e.g. 345f or 0x345f).
    #[arg(long, value_parser = parse_u16_hex)]
    pub vid: Option<u16>,

    /// Set USB product ID in hex (e.g. 2133 or 0x2133).
    #[arg(long, value_parser = parse_u16_hex)]
    pub pid: Option<u16>,

    /// Set USB serial string (8 ASCII digits, or "auto" to use flash/chip serial).
    #[arg(long)]
    pub serial: Option<String>,

    /// Set USB video device name (1..15 ASCII chars, or "" to clear).
    #[arg(long, value_name = "STR")]
    pub video: Option<String>,

    /// Set USB audio device name (1..15 ASCII chars, or "" to clear).
    #[arg(long, value_name = "STR")]
    pub audio: Option<String>,

    /// Replace S-series no-signal splash logo from a PNG (encoded to 260x77 4bpp grayscale).
    #[arg(long, value_name = "PNG", conflicts_with = "splash_raw")]
    pub splash: Option<PathBuf>,

    /// How --splash fits into 260x77: contain (letterbox) or stretch.
    #[arg(long, value_enum, default_value_t = OsdFitArg::Contain)]
    pub splash_fit: OsdFitArg,

    /// Apply Floyd-Steinberg dithering when converting --splash PNG to 4bpp grayscale.
    #[arg(long)]
    pub splash_dither: bool,

    /// Replace S-series no-signal splash logo from a raw 10,010-byte 4bpp bitmap.
    #[arg(long, value_name = "RAW", conflicts_with = "splash")]
    pub splash_raw: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Show current live RAM settings (all keys or one key).
    Get {
        /// Optional key name (e.g. nosig_mode, raw_bypass_mode, aspect_mode, deinterlace, rgb_limit, low_latency, pu_brightness, pu_def, serial).
        key: Option<String>,
    },

    /// Change one setting live in RAM (temporary, resets on unplug until 'config save').
    #[command(after_help = CONFIG_SET_AFTER_HELP)]
    Set {
        /// Setting name (see valid keys below).
        key: String,

        /// New value (see valid values below).
        value: String,
    },

    /// Show only settings that differ from firmware defaults.
    Diff,

    /// Save live settings (diff or --all) to a JSON or TOML profile (defaults to stdout).
    Export {
        /// Output file path (.json or .toml picks format, omit for stdout).
        #[arg(value_name = "OUT")]
        out: Option<PathBuf>,

        /// Output format (json or toml).
        #[arg(long, value_enum)]
        format: Option<ExportFormat>,

        /// Export all settings instead of only those changed from firmware defaults.
        #[arg(long)]
        all: bool,
    },

    /// Load and apply settings from a JSON or TOML profile file into RAM.
    Import {
        /// Path to JSON or TOML profile file.
        #[arg(value_name = "FILE")]
        file: PathBuf,
    },

    /// List, inspect, or apply a built-in configuration preset (e.g. hsdaoh).
    #[command(after_help = CONFIG_PRESET_AFTER_HELP)]
    Preset {
        /// Preset name to apply (omit to list built-in presets offline).
        name: Option<String>,

        /// Print the preset profile offline (TOML or --json) without touching USB.
        #[arg(long, requires = "name")]
        show: bool,
    },

    /// Reset live RAM settings back to firmware defaults.
    Reset,

    /// Persist live config (and MS2131S mixer settings) to SPI flash NVS.
    Save,

    /// Erase saved SPI flash NVS settings and restore factory defaults.
    ResetSaved,
}

#[derive(Debug, Subcommand)]
pub enum EdidCommand {
    /// Read active EDID from device RAM (default when no subcommand is given).
    Read {
        /// Optional output path to save raw EDID bytes.
        #[arg(value_name = "OUT")]
        out: Option<PathBuf>,
    },

    /// Load a custom EDID file or built-in preset into RAM and pulse HPD (open firmware only).
    Write {
        /// Path to 128-byte or 256-byte EDID binary (conflicts with --preset).
        #[arg(
            value_name = "FILE",
            required_unless_present = "preset",
            conflicts_with = "preset"
        )]
        file: Option<PathBuf>,

        /// Built-in EDID preset name from 'ms213xtool edid presets' (conflicts with <FILE>).
        #[arg(
            long,
            value_name = "NAME",
            required_unless_present = "file",
            conflicts_with = "file"
        )]
        preset: Option<String>,

        /// How long to hold HDMI HPD low in milliseconds (100..=1000).
        #[arg(
            long,
            value_name = "MS",
            default_value_t = EDID_HPD_HOLD_DEFAULT_MS,
            value_parser = parse_hold_ms_arg
        )]
        hold_ms: u16,
    },

    /// Restore firmware default or loop-out EDID and pulse HPD (open firmware only).
    Restore {
        /// How long to hold HDMI HPD low in milliseconds (100..=1000).
        #[arg(
            long,
            value_name = "MS",
            default_value_t = EDID_HPD_HOLD_DEFAULT_MS,
            value_parser = parse_hold_ms_arg
        )]
        hold_ms: u16,
    },

    /// Pulse HDMI HPD to make the source re-read the active EDID (open firmware only).
    Pulse {
        /// How long to hold HDMI HPD low in milliseconds (100..=1000).
        #[arg(
            long,
            value_name = "MS",
            default_value_t = EDID_HPD_HOLD_DEFAULT_MS,
            value_parser = parse_hold_ms_arg
        )]
        hold_ms: u16,
    },

    /// List built-in verified 256-byte EDID presets (offline).
    Presets,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum MixerCommand {
    /// Show live hardware mixer routing, CJC8988 gains/mute, and mic jack status.
    Get,

    /// Change one live audio mixer or CJC8988 codec setting in RAM.
    #[command(after_help = MIXER_SET_AFTER_HELP)]
    Set {
        /// Mixer key (capture, monitor, balance, mic_gain, mic_mute, adc_vol, hp_vol, hp_mute).
        key: String,

        /// New value for the key.
        value: String,
    },

    /// Reset live mixer routing and CJC8988 gains/mute to boot defaults.
    Reset,
}

#[derive(Debug, Subcommand)]
pub enum OsdCommand {
    /// Show live SDRAM OSD banner status (default when omitted, read-only).
    Status,

    /// Upload a PNG (or raw 4bpp bitmap) live into SDRAM without touching SPI flash.
    Upload {
        /// Path to PNG image (or raw 4bpp 260x77 bitmap when --raw is passed).
        file: PathBuf,

        /// How PNG fits into 260x77: contain (letterbox) or stretch.
        #[arg(long, value_enum, default_value_t = OsdFitArg::Contain)]
        fit: OsdFitArg,

        /// Apply Floyd-Steinberg dithering when converting PNG to 4bpp grayscale.
        #[arg(long)]
        dither: bool,

        /// Treat <FILE> as a raw 4bpp bitmap (1..=10010 bytes) instead of a PNG.
        #[arg(long)]
        raw: bool,

        /// Display the live banner even when HDMI input is active.
        #[arg(short = 'f', long)]
        force: bool,
    },

    /// Clear the live SDRAM OSD banner and restore default no-signal behavior.
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TxScopeArg {
    /// Blank BOTH HDMI loop-out and USB capture (safety default).
    Both,
    /// Blank ONLY HDMI loop-out (WARNING: USB capture stays LIVE!).
    #[value(alias = "loopout-only")]
    Loopout,
    /// Blank ONLY USB capture (WARNING: HDMI loop-out stays LIVE!).
    #[value(alias = "capture-only")]
    Capture,
    /// Unblank both outputs.
    Off,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum TxCommand {
    /// Show live HDMI TX loop-out and privacy control state (default, read-only).
    Status,

    /// Blank or unblank HDMI loop-out and/or USB capture (default: --scope both).
    #[command(after_help = TX_BLANK_AFTER_HELP)]
    Blank {
        /// Optional solid RGB color (black, blue, #RRGGBB, R,G,B) or 'off' to unblank.
        color: Option<String>,

        /// Privacy scope: both (default), loopout, capture, or off.
        #[arg(long, value_enum)]
        scope: Option<TxScopeArg>,

        /// Hardware test pattern for USB capture blanking (black [0x11], colorbar [0x00], checker, 0..=17).
        #[arg(long, value_name = "PAT")]
        cap_pattern: Option<String>,

        /// Mute audio while privacy blank is active.
        #[arg(long, conflicts_with = "no_mute_audio")]
        mute_audio: bool,

        /// Do not mute audio while privacy blank is active.
        #[arg(long, conflicts_with = "mute_audio")]
        no_mute_audio: bool,

        /// Also send HDMI GCP Set_AVMUTE during TX blanking.
        #[arg(long, conflicts_with = "no_gcp_avmute")]
        gcp_avmute: bool,

        /// Do not send HDMI GCP Set_AVMUTE during TX blanking.
        #[arg(long, conflicts_with = "gcp_avmute")]
        no_gcp_avmute: bool,

        /// Enable or disable hardware P2.1 privacy button toggle (on/off).
        #[arg(long, value_name = "ON|OFF")]
        button: Option<String>,
    },

    /// Select MS2131S HDMI TX loop-out audio source (hdmi, mic, line, i2s2).
    AudioSrc {
        /// Audio source: hdmi, mic, line, or i2s2.
        src: String,
    },

    /// Adjust HDMI TX audio attenuation, mute, or L/R channel swap.
    AudioVol {
        /// Attenuation: bypass/0, 0..=255, or -XdB (e.g. -6dB, -12.5dB; 0.5 dB/step).
        vol: Option<String>,

        /// Mute or unmute HDMI TX audio (on/off).
        #[arg(long, value_name = "ON|OFF")]
        mute: Option<String>,

        /// Swap left/right HDMI TX audio channels (on/off).
        #[arg(long, value_name = "ON|OFF")]
        swap_lr: Option<String>,
    },

    /// Control manual HDMI GCP AVMUTE and automatic transition AVMUTE.
    Avmute {
        /// Manual GCP AVMUTE state (on/off).
        state: Option<String>,

        /// Auto-AVMUTE on mode transition (on/off).
        #[arg(long, value_name = "ON|OFF")]
        auto: Option<String>,
    },

    /// Control HDMI TX HDR DRM InfoFrame forwarding (auto or strip).
    Hdr {
        /// HDR DRM InfoFrame mode: auto or strip.
        mode: String,
    },

    /// Control HDMI TX Vendor-Specific InfoFrame policy (auto, passthrough, or strip).
    Vsif {
        /// VSIF mode: auto, passthrough (S-series), or strip.
        mode: String,
    },

    /// Force HDMI TX output signaling / color space (auto, force/dvi, rgb, or hdmi-rgb).
    Dvi {
        /// Output mode: auto, force (DVI), rgb, or hdmi-rgb.
        mode: String,
    },

    /// Reset all HDMI TX and privacy settings to defaults (volatile RAM).
    Reset,
}

#[derive(Debug, Subcommand)]
pub enum RegCommand {
    /// Read raw chip memory or registers (XDATA, IDATA, or SFR).
    #[command(after_help = REG_READ_AFTER_HELP)]
    Read {
        /// Memory space to read (xdata, sfr, or idata).
        space: ReadSpace,

        /// Start address (decimal or 0x hex).
        #[arg(value_parser = parse_u16_auto)]
        addr: u16,

        /// Number of bytes to read (default: 1 for sfr, 16 for xdata/idata).
        #[arg(value_parser = parse_usize_auto)]
        len: Option<usize>,
    },

    /// Write one raw byte to chip memory/registers (dry-run by default, --apply to write).
    #[command(after_help = REG_WRITE_AFTER_HELP)]
    Write {
        /// Memory space to write (xdata or sfr).
        space: WriteSpace,

        /// Target register address (decimal or 0x hex).
        #[arg(value_parser = parse_u16_auto)]
        addr: u16,

        /// Byte value to write (decimal or 0x hex).
        #[arg(value_parser = parse_u8_auto)]
        value: u8,

        /// Read-modify-write bitmask: new = (old & !mask) | (value & mask).
        #[arg(short = 'm', long, value_parser = parse_u8_auto)]
        mask: Option<u8>,

        /// Commit the write (without --apply, only previews what would change).
        #[arg(long)]
        apply: bool,

        /// Allow hazardous register writes (e.g. SPI pin mux, HDMI RX bank, recovery mode).
        #[arg(short = 'f', long)]
        force: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExportFormat {
    Json,
    Toml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReadSpace {
    Xdata,
    Sfr,
    Idata,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WriteSpace {
    Xdata,
    Sfr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PatternModeArg {
    /// Show current test pattern state (read-only).
    Status,
    /// Disable test pattern generator.
    Off,
    /// SMPTE 75% color bars, reverse bars, and PLUGE reference.
    Smpte,
    /// 1-px H/V resolution stripes, checkerboard, and 4:4:4 chroma sharpness blocks.
    Checker,
    /// 16-step discrete gray strip and smooth 0..255 Gray/R/G/B vertical gradients.
    Ramp,
    /// A/V sync calibrator: 1-frame white flash + 1 kHz UAC beep every 60 frames.
    Avsync,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OsdFitArg {
    Contain,
    Stretch,
}

impl From<OsdFitArg> for OsdFit {
    fn from(arg: OsdFitArg) -> Self {
        match arg {
            OsdFitArg::Contain => Self::Contain,
            OsdFitArg::Stretch => Self::Stretch,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WriteModeArg {
    Auto,
    Bulk,
    #[value(name = "4b")]
    Write4b,
    #[value(name = "1b")]
    Write1b,
}

impl From<WriteModeArg> for WriteMode {
    fn from(arg: WriteModeArg) -> Self {
        match arg {
            WriteModeArg::Auto => Self::Auto,
            WriteModeArg::Bulk => Self::Bulk,
            WriteModeArg::Write4b => Self::Write4b,
            WriteModeArg::Write1b => Self::Write1b,
        }
    }
}

fn parse_patch_set_arg(s: &str) -> Result<ResolvedSetOp, String> {
    cli::config::parse_set_kv(s).map_err(|e| e.message)
}

fn parse_watch_ms_arg(s: &str) -> Result<u64, String> {
    let ms = s
        .trim()
        .parse::<u64>()
        .map_err(|_| cli::status::watch_interval_error_message())?;
    if !(cli::status::WATCH_MIN_MS..=cli::status::WATCH_MAX_MS).contains(&ms) {
        return Err(cli::status::watch_interval_error_message());
    }
    Ok(ms)
}

fn parse_watch_interval_arg(s: &str) -> Result<u64, String> {
    let ms = s
        .trim()
        .parse::<u64>()
        .map_err(|_| cli::watch::watch_interval_error_message())?;
    if !(cli::status::WATCH_MIN_MS..=cli::status::WATCH_MAX_MS).contains(&ms) {
        return Err(cli::watch::watch_interval_error_message());
    }
    Ok(ms)
}

fn parse_watch_count_arg(s: &str) -> Result<u64, String> {
    let count = s
        .trim()
        .parse::<u64>()
        .map_err(|_| cli::watch::watch_count_error_message())?;
    if count < 1 {
        return Err(cli::watch::watch_count_error_message());
    }
    Ok(count)
}

fn parse_hold_ms_arg(s: &str) -> Result<u16, String> {
    let ms = s.trim().parse::<u16>().map_err(|_| {
        format!(
            "invalid --hold-ms '{s}' (expected {EDID_HPD_HOLD_MIN_MS}..={EDID_HPD_HOLD_MAX_MS})"
        )
    })?;
    if !(EDID_HPD_HOLD_MIN_MS..=EDID_HPD_HOLD_MAX_MS).contains(&ms) {
        return Err(format!(
            "--hold-ms {ms} out of range (expected {EDID_HPD_HOLD_MIN_MS}..={EDID_HPD_HOLD_MAX_MS})"
        ));
    }
    Ok(ms)
}

fn parse_u16_hex(s: &str) -> Result<u16, String> {
    let trimmed = s
        .trim()
        .strip_prefix("0x")
        .or_else(|| s.trim().strip_prefix("0X"))
        .unwrap_or(s.trim());
    u16::from_str_radix(trimmed, 16).map_err(|e| format!("invalid hex u16 '{s}': {e}"))
}

fn parse_u8_auto(s: &str) -> Result<u8, String> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u8::from_str_radix(hex, 16).map_err(|e| format!("invalid hex u8 '{s}': {e}"))
    } else {
        t.parse::<u8>()
            .map_err(|e| format!("invalid u8 '{s}': {e}"))
    }
}

fn parse_u16_auto(s: &str) -> Result<u16, String> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u16::from_str_radix(hex, 16).map_err(|e| format!("invalid hex u16 '{s}': {e}"))
    } else {
        t.parse::<u16>()
            .map_err(|e| format!("invalid u16 '{s}': {e}"))
    }
}

fn parse_u32_auto(s: &str) -> Result<u32, String> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).map_err(|e| format!("invalid hex u32 '{s}': {e}"))
    } else {
        t.parse::<u32>()
            .map_err(|e| format!("invalid u32 '{s}': {e}"))
    }
}

fn parse_usize_auto(s: &str) -> Result<usize, String> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16).map_err(|e| format!("invalid hex length '{s}': {e}"))
    } else {
        t.parse::<usize>()
            .map_err(|e| format!("invalid length '{s}': {e}"))
    }
}

/// CLI error mapped to documented exit codes:
/// 0 = success, 1 = operational/device/checksum error, 2 = CLI usage error, 3 = no/ambiguous device.
#[derive(Debug)]
pub struct CliError {
    pub code: u8,
    pub message: String,
}

impl CliError {
    pub fn operational(msg: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: msg.into(),
        }
    }

    pub fn usage(msg: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: msg.into(),
        }
    }

    pub fn selection(msg: impl Into<String>) -> Self {
        Self {
            code: 3,
            message: msg.into(),
        }
    }
}

impl From<TransportError> for CliError {
    fn from(err: TransportError) -> Self {
        match err {
            TransportError::NoDevice | TransportError::AmbiguousDevice { .. } => {
                Self::selection(err.to_string())
            }
            other => Self::operational(other.to_string()),
        }
    }
}

impl From<ChipError> for CliError {
    fn from(err: ChipError) -> Self {
        match err {
            ChipError::Transport(te) => Self::from(te),
            other => Self::operational(other.to_string()),
        }
    }
}

impl From<std::io::Error> for CliError {
    fn from(err: std::io::Error) -> Self {
        Self::operational(err.to_string())
    }
}

fn run(cli: Cli) -> Result<u8, CliError> {
    match cli.command {
        Command::List { device } => cli::list::run(&device.to_selector(), cli.json).map(|()| 0),
        Command::Status {
            device,
            watch,
            changes,
            full,
            force,
        } => cli::status::run(&device.to_selector(), watch, changes, full, force, cli.json)
            .map(|()| 0),
        Command::Watch {
            device,
            interval,
            exec,
            count,
        } => cli::watch::run(
            &device.to_selector(),
            cli::watch::WatchOptions {
                interval_ms: interval,
                exec,
                count,
                json: cli.json,
            },
        )
        .map(|()| 0),
        Command::Doctor { device } => cli::doctor::run(&device.to_selector(), cli.json),
        Command::Flash { device, action } => match action {
            FlashCommand::Dump {
                out,
                offset,
                len,
                image_only,
                recovery,
                stay_in_recovery,
                timeout,
            } => cli::dump::run(
                &device.to_selector(),
                &out,
                offset,
                len,
                image_only,
                recovery,
                recovery && !stay_in_recovery,
                timeout,
                cli.json,
            ),
            FlashCommand::Write(args) => {
                let FlashWriteArgs {
                    image,
                    dry_run,
                    backup,
                    no_backup_check,
                    force_target,
                    in_recovery,
                    wait_replug,
                    reboot,
                    write_mode,
                    timeout,
                    yes,
                } = *args;
                let reenum_timeout = timeout.unwrap_or(if wait_replug { 60.0 } else { 10.0 });
                cli::flash::run(
                    &device.to_selector(),
                    cli::flash::FlashCliArgs {
                        image,
                        dry_run,
                        verify_backup: backup,
                        force_skip_backup_check: no_backup_check,
                        allow_target_mismatch: force_target,
                        already_hid_only: in_recovery,
                        wait_replug,
                        exit_hid_only: dry_run && reboot,
                        reboot: !dry_run && reboot,
                        write_mode: write_mode.into(),
                        reenum_timeout,
                        yes,
                    },
                    cli.json,
                )
            }
        },
        Command::Image { action } => match action {
            ImageCommand::Inspect { file, extract_edid } => {
                cli::inspect::run(&file, extract_edid.as_deref(), cli.json)
            }
            ImageCommand::Patch(args) => {
                let PatchArgs {
                    input,
                    out,
                    force,
                    set,
                    preset,
                    profile,
                    edid,
                    edid_preset,
                    vid,
                    pid,
                    serial,
                    video,
                    audio,
                    splash,
                    splash_fit,
                    splash_dither,
                    splash_raw,
                } = *args;
                let opts = cli::patch_fw::PatchFwOptions {
                    input,
                    out,
                    force,
                    preset,
                    profile,
                    edid,
                    edid_preset,
                    vid,
                    pid,
                    video,
                    audio,
                    serial,
                    sets: set,
                    osd_png: splash,
                    osd_fit: splash_fit.into(),
                    osd_dither: splash_dither,
                    osd_raw: splash_raw,
                };
                cli::patch_fw::run(opts, cli.json).map(|()| 0)
            }
        },
        Command::Config { device, action } => {
            cli::config::run(&device.to_selector(), action, cli.json).map(|()| 0)
        }
        Command::Edid { device, action } => {
            if matches!(action, Some(EdidCommand::Presets)) {
                return cli::edid::run_presets(cli.json).map(|()| 0);
            }
            let args = match action {
                None => cli::edid::EdidCliArgs {
                    raw_out: None,
                    write_path: None,
                    write_preset: None,
                    restore: false,
                    hpd_pulse: false,
                    hold_ms: EDID_HPD_HOLD_DEFAULT_MS,
                },
                Some(EdidCommand::Presets) => unreachable!(),
                Some(EdidCommand::Read { out }) => cli::edid::EdidCliArgs {
                    raw_out: out,
                    write_path: None,
                    write_preset: None,
                    restore: false,
                    hpd_pulse: false,
                    hold_ms: EDID_HPD_HOLD_DEFAULT_MS,
                },
                Some(EdidCommand::Write {
                    file,
                    preset,
                    hold_ms,
                }) => cli::edid::EdidCliArgs {
                    raw_out: None,
                    write_path: file,
                    write_preset: preset,
                    restore: false,
                    hpd_pulse: false,
                    hold_ms,
                },
                Some(EdidCommand::Restore { hold_ms }) => cli::edid::EdidCliArgs {
                    raw_out: None,
                    write_path: None,
                    write_preset: None,
                    restore: true,
                    hpd_pulse: false,
                    hold_ms,
                },
                Some(EdidCommand::Pulse { hold_ms }) => cli::edid::EdidCliArgs {
                    raw_out: None,
                    write_path: None,
                    write_preset: None,
                    restore: false,
                    hpd_pulse: true,
                    hold_ms,
                },
            };
            cli::edid::run(&device.to_selector(), args, cli.json).map(|()| 0)
        }
        Command::Mixer { device, action } => {
            cli::mixer::run(&device.to_selector(), action, cli.json).map(|()| 0)
        }
        Command::Osd { device, action } => {
            let cli_action = match action {
                None | Some(OsdCommand::Status) => cli::osd::OsdCliAction::Status,
                Some(OsdCommand::Upload {
                    file,
                    fit,
                    dither,
                    raw,
                    force,
                }) => cli::osd::OsdCliAction::Upload {
                    file,
                    fit: fit.into(),
                    dither,
                    raw,
                    force,
                },
                Some(OsdCommand::Clear) => cli::osd::OsdCliAction::Clear,
            };
            cli::osd::run(&device.to_selector(), cli_action, cli.json).map(|()| 0)
        }
        Command::Pattern {
            device,
            mode,
            force,
        } => {
            let action = match mode {
                None | Some(PatternModeArg::Status) => {
                    if force {
                        return Err(CliError::usage(
                            "--force requires a pattern mode (smpte, checker, ramp, or avsync)",
                        ));
                    }
                    cli::testgen::TestgenCliAction::Status
                }
                Some(PatternModeArg::Off) => cli::testgen::TestgenCliAction::Set {
                    mode: TestgenMode::Off,
                    force: false,
                },
                Some(PatternModeArg::Smpte) => cli::testgen::TestgenCliAction::Set {
                    mode: TestgenMode::Smpte,
                    force,
                },
                Some(PatternModeArg::Checker) => cli::testgen::TestgenCliAction::Set {
                    mode: TestgenMode::Checker,
                    force,
                },
                Some(PatternModeArg::Ramp) => cli::testgen::TestgenCliAction::Set {
                    mode: TestgenMode::Ramp,
                    force,
                },
                Some(PatternModeArg::Avsync) => cli::testgen::TestgenCliAction::Set {
                    mode: TestgenMode::Avsync,
                    force,
                },
            };
            cli::testgen::run(&device.to_selector(), action, cli.json).map(|()| 0)
        }
        Command::Tx { device, action } => {
            cli::tx::run(&device.to_selector(), action, cli.json).map(|()| 0)
        }
        Command::Reg { device, action } => match action {
            RegCommand::Read { space, addr, len } => {
                cli::read::run(&device.to_selector(), space, addr, len, cli.json).map(|()| 0)
            }
            RegCommand::Write {
                space,
                addr,
                value,
                mask,
                apply,
                force,
            } => cli::write::run(
                &device.to_selector(),
                cli::write::WriteOptions {
                    space,
                    addr,
                    value,
                    mask,
                    apply,
                    force,
                },
                cli.json,
            )
            .map(|()| 0),
        },
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            if !err.message.is_empty() {
                eprintln!("error: {}", err.message);
            }
            ExitCode::from(err.code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use ms213xtool::proto::cfg::CfgKey;

    #[test]
    fn clap_command_tree_has_no_conflicts_and_exact_13_top_commands() {
        let cmd = Cli::command();
        cmd.clone().debug_assert();

        let names: Vec<&str> = cmd.get_subcommands().map(|s| s.get_name()).collect();
        assert_eq!(
            names,
            vec![
                "list", "status", "watch", "doctor", "flash", "image", "config", "edid", "mixer",
                "osd", "pattern", "tx", "reg",
            ]
        );

        // Zero legacy top-level aliases
        for removed in [
            "info", "dump", "backup", "patch", "inspect", "testgen", "read", "write",
        ] {
            assert!(
                Cli::try_parse_from(["ms213xtool", removed]).is_err(),
                "legacy command '{removed}' must not exist"
            );
        }
        assert!(Cli::try_parse_from(["ms213xtool", "edid", "upload", "my.edid"]).is_err());

        // Verify `tx` subcommand parsing and scope aliases
        let tx_def = Cli::try_parse_from(["ms213xtool", "tx"]).unwrap();
        assert!(matches!(tx_def.command, Command::Tx { action: None, .. }));

        let tx_blank = Cli::try_parse_from([
            "ms213xtool",
            "tx",
            "blank",
            "#000040",
            "--scope",
            "loopout-only",
            "--cap-pattern",
            "colorbar",
            "--mute-audio",
            "--gcp-avmute",
        ])
        .unwrap();
        assert!(matches!(
            tx_blank.command,
            Command::Tx {
                action: Some(TxCommand::Blank {
                    scope: Some(TxScopeArg::Loopout),
                    mute_audio: true,
                    gcp_avmute: true,
                    ..
                }),
                ..
            }
        ));

        let tx_cap =
            Cli::try_parse_from(["ms213xtool", "tx", "blank", "--scope", "capture-only"]).unwrap();
        assert!(matches!(
            tx_cap.command,
            Command::Tx {
                action: Some(TxCommand::Blank {
                    scope: Some(TxScopeArg::Capture),
                    ..
                }),
                ..
            }
        ));
    }

    #[test]
    fn clap_parses_image_patch_set_flags_and_rejects_usb_selectors() {
        let cli = Cli::try_parse_from([
            "ms213xtool",
            "image",
            "patch",
            "in.bin",
            "out.bin",
            "--vid",
            "0x345f",
            "--pid",
            "2131",
            "--video",
            "FOSDEM Cam 1",
            "--audio",
            "FOSDEM Aud 1",
            "--serial",
            "20260105",
            "-s",
            "nosig_mode=hold_stream",
            "-s",
            "raw_bypass_mode=3",
            "-s",
            "sharpness=false",
            "-s",
            "mjpeg_q_default=q75",
            "-s",
            "mjpeg_vehc_mode=neutral",
            "-s",
            "spdif_out_mode=true",
            "-s",
            "edid_mode=fallback",
            "-s",
            "pu_def=45,55,50,60",
            "-s",
            "aspect_mode=aspect",
            "-s",
            "deinterlace=bypass",
            "--set",
            "rgb_limit=off",
            "--set",
            "low_latency=genlock",
            "--edid",
            "edid.bin",
            "--profile",
            "prof.toml",
        ])
        .unwrap();

        match cli.command {
            Command::Image {
                action: ImageCommand::Patch(args),
            } => {
                assert_eq!(args.input, PathBuf::from("in.bin"));
                assert_eq!(args.out, PathBuf::from("out.bin"));
                assert_eq!(args.vid, Some(0x345F));
                assert_eq!(args.pid, Some(0x2131));
                assert_eq!(args.serial.as_deref(), Some("20260105"));
                assert_eq!(args.set.len(), 12);
                assert_eq!(args.set[0], ResolvedSetOp::Single(CfgKey::NosigMode, 1));
                assert_eq!(args.set[1], ResolvedSetOp::Single(CfgKey::RawBypassMode, 3));
                assert_eq!(args.set[7], ResolvedSetOp::PuDef([45, 55, 50, 60]));
                assert_eq!(args.splash, None);
                assert_eq!(args.splash_raw, None);
                assert_eq!(args.splash_fit, OsdFitArg::Contain);
                assert!(!args.splash_dither);
            }
            other => panic!("expected Image Patch, got {other:?}"),
        }

        // USB selectors rejected on offline image subcommands
        assert!(
            Cli::try_parse_from([
                "ms213xtool",
                "image",
                "patch",
                "--port",
                "1-2",
                "in.bin",
                "out.bin"
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from(["ms213xtool", "image", "inspect", "--port", "1-2", "in.bin"])
                .is_err()
        );
        // Old individual MSCF flags removed
        assert!(
            Cli::try_parse_from([
                "ms213xtool",
                "image",
                "patch",
                "in.bin",
                "out.bin",
                "--nosig",
                "hold_stream"
            ])
            .is_err()
        );
    }

    #[test]
    fn clap_parses_image_patch_splash_flags_and_rejects_png_plus_raw_conflict() {
        let cli_png = Cli::try_parse_from([
            "ms213xtool",
            "image",
            "patch",
            "in.bin",
            "out.bin",
            "--splash",
            "logo.png",
            "--splash-fit",
            "stretch",
            "--splash-dither",
        ])
        .unwrap();
        match cli_png.command {
            Command::Image {
                action: ImageCommand::Patch(args),
            } => {
                assert_eq!(args.splash, Some(PathBuf::from("logo.png")));
                assert_eq!(args.splash_raw, None);
                assert_eq!(args.splash_fit, OsdFitArg::Stretch);
                assert!(args.splash_dither);
            }
            other => panic!("expected Image Patch, got {other:?}"),
        }

        let cli_raw = Cli::try_parse_from([
            "ms213xtool",
            "image",
            "patch",
            "in.bin",
            "out.bin",
            "--splash-raw",
            "logo.raw",
        ])
        .unwrap();
        match cli_raw.command {
            Command::Image {
                action: ImageCommand::Patch(args),
            } => {
                assert_eq!(args.splash, None);
                assert_eq!(args.splash_raw, Some(PathBuf::from("logo.raw")));
                assert_eq!(args.splash_fit, OsdFitArg::Contain);
                assert!(!args.splash_dither);
            }
            other => panic!("expected Image Patch, got {other:?}"),
        }

        let conflict = Cli::try_parse_from([
            "ms213xtool",
            "image",
            "patch",
            "in.bin",
            "out.bin",
            "--splash",
            "logo.png",
            "--splash-raw",
            "logo.raw",
        ]);
        assert!(conflict.is_err());
    }

    #[test]
    fn clap_parses_flash_write_and_dump_flags() {
        let cli = Cli::try_parse_from([
            "ms213xtool",
            "flash",
            "write",
            "--port",
            "1-2.3",
            "--backup",
            "backup.bin",
            "--write-mode",
            "4b",
            "--timeout",
            "12.5",
            "--in-recovery",
            "--reboot",
            "-y",
            "fw.bin",
        ])
        .unwrap();
        match cli.command {
            Command::Flash {
                device,
                action: FlashCommand::Write(args),
            } => {
                assert_eq!(device.port.as_deref(), Some("1-2.3"));
                assert_eq!(args.image, Some(PathBuf::from("fw.bin")));
                assert!(!args.dry_run);
                assert_eq!(args.backup, Some(PathBuf::from("backup.bin")));
                assert_eq!(args.write_mode, WriteModeArg::Write4b);
                assert!((args.timeout.expect("explicit --timeout") - 12.5).abs() < 1e-6);
                assert!(args.in_recovery);
                assert!(!args.wait_replug);
                assert!(args.reboot);
                assert!(args.yes);
            }
            other => panic!("expected Flash Write, got {other:?}"),
        }

        let replug_cli = Cli::try_parse_from([
            "ms213xtool",
            "flash",
            "--port",
            "4-2",
            "write",
            "--wait-replug",
            "--no-backup-check",
            "-y",
            "fw.bin",
        ])
        .unwrap();
        match replug_cli.command {
            Command::Flash {
                device,
                action: FlashCommand::Write(args),
            } => {
                assert_eq!(device.port.as_deref(), Some("4-2"));
                assert!(args.wait_replug);
                assert!(!args.in_recovery);
                assert_eq!(args.timeout, None);
            }
            other => panic!("expected Flash Write, got {other:?}"),
        }

        // Removed dry-run debug flags must fail to parse
        for removed in ["--expect-sha256", "--save-dump", "--read-len"] {
            assert!(
                Cli::try_parse_from(["ms213xtool", "flash", "write", "--dry-run", removed, "x"])
                    .is_err()
            );
        }

        let dump_cli = Cli::try_parse_from([
            "ms213xtool",
            "flash",
            "dump",
            "dump.bin",
            "--recovery",
            "--stay-in-recovery",
            "--timeout",
            "8",
        ])
        .unwrap();
        match dump_cli.command {
            Command::Flash {
                action:
                    FlashCommand::Dump {
                        out,
                        recovery,
                        stay_in_recovery,
                        timeout,
                        ..
                    },
                ..
            } => {
                assert_eq!(out, PathBuf::from("dump.bin"));
                assert!(recovery);
                assert!(stay_in_recovery);
                assert!((timeout - 8.0).abs() < 1e-6);
            }
            other => panic!("expected Flash Dump, got {other:?}"),
        }

        assert!(
            Cli::try_parse_from([
                "ms213xtool",
                "flash",
                "dump",
                "dump.bin",
                "--stay-in-recovery"
            ])
            .is_err()
        );
    }

    #[test]
    fn clap_parses_edid_subcommands() {
        let def = Cli::try_parse_from(["ms213xtool", "edid"]).unwrap();
        assert!(matches!(def.command, Command::Edid { action: None, .. }));

        let rd = Cli::try_parse_from(["ms213xtool", "edid", "read", "edid.bin"]).unwrap();
        assert!(matches!(
            rd.command,
            Command::Edid {
                action: Some(EdidCommand::Read { out: Some(_) }),
                ..
            }
        ));

        let wr = Cli::try_parse_from([
            "ms213xtool",
            "edid",
            "--port",
            "8-1.3",
            "write",
            "custom.edid",
            "--hold-ms",
            "250",
        ])
        .unwrap();
        match wr.command {
            Command::Edid {
                device,
                action:
                    Some(EdidCommand::Write {
                        file,
                        preset,
                        hold_ms,
                    }),
            } => {
                assert_eq!(device.port.as_deref(), Some("8-1.3"));
                assert_eq!(file, Some(PathBuf::from("custom.edid")));
                assert_eq!(preset, None);
                assert_eq!(hold_ms, 250);
            }
            other => panic!("expected Edid write, got {other:?}"),
        }

        let presets = Cli::try_parse_from(["ms213xtool", "edid", "presets", "--json"]).unwrap();
        assert!(presets.json);
        assert!(matches!(
            presets.command,
            Command::Edid {
                action: Some(EdidCommand::Presets),
                ..
            }
        ));

        let wr_preset = Cli::try_parse_from([
            "ms213xtool",
            "edid",
            "write",
            "--preset",
            "fosdem-1080p60",
            "--hold-ms",
            "200",
        ])
        .unwrap();
        match wr_preset.command {
            Command::Edid {
                action:
                    Some(EdidCommand::Write {
                        file,
                        preset,
                        hold_ms,
                    }),
                ..
            } => {
                assert_eq!(file, None);
                assert_eq!(preset.as_deref(), Some("fosdem-1080p60"));
                assert_eq!(hold_ms, 200);
            }
            other => panic!("expected Edid write preset, got {other:?}"),
        }

        assert!(
            Cli::try_parse_from([
                "ms213xtool",
                "edid",
                "write",
                "my.edid",
                "--preset",
                "1080p60-2ch"
            ])
            .is_err()
        );
        assert!(Cli::try_parse_from(["ms213xtool", "edid", "write"]).is_err());

        let rst =
            Cli::try_parse_from(["ms213xtool", "edid", "restore", "--hold-ms", "100"]).unwrap();
        assert!(matches!(
            rst.command,
            Command::Edid {
                action: Some(EdidCommand::Restore { hold_ms: 100 }),
                ..
            }
        ));

        let pulse =
            Cli::try_parse_from(["ms213xtool", "edid", "pulse", "--hold-ms", "1000"]).unwrap();
        assert!(matches!(
            pulse.command,
            Command::Edid {
                action: Some(EdidCommand::Pulse { hold_ms: 1000 }),
                ..
            }
        ));

        assert!(Cli::try_parse_from(["ms213xtool", "edid", "pulse", "--hold-ms", "99"]).is_err());
        assert!(Cli::try_parse_from(["ms213xtool", "edid", "pulse", "--hold-ms", "1001"]).is_err());
    }

    #[test]
    fn clap_parses_status_full_force_and_watch_flags() {
        let def = Cli::try_parse_from(["ms213xtool", "status"]).unwrap();
        assert!(!def.json);
        assert!(matches!(
            def.command,
            Command::Status {
                watch: None,
                changes: false,
                full: false,
                force: false,
                ..
            }
        ));

        let changes_json =
            Cli::try_parse_from(["ms213xtool", "status", "--changes", "--json"]).unwrap();
        assert!(changes_json.json);
        assert!(matches!(
            changes_json.command,
            Command::Status {
                watch: None,
                changes: true,
                full: false,
                force: false,
                ..
            }
        ));

        let changes_watch =
            Cli::try_parse_from(["ms213xtool", "status", "-w", "250", "--changes"]).unwrap();
        assert!(matches!(
            changes_watch.command,
            Command::Status {
                watch: Some(250),
                changes: true,
                full: false,
                force: false,
                ..
            }
        ));

        let full_once = Cli::try_parse_from(["ms213xtool", "status", "--full"]).unwrap();
        assert!(matches!(
            full_once.command,
            Command::Status {
                watch: None,
                full: true,
                force: false,
                ..
            }
        ));

        let full_force_watch = Cli::try_parse_from([
            "ms213xtool",
            "--json",
            "status",
            "--full",
            "-f",
            "-w",
            "200",
        ])
        .unwrap();
        assert!(full_force_watch.json);
        assert!(matches!(
            full_force_watch.command,
            Command::Status {
                watch: Some(200),
                full: true,
                force: true,
                ..
            }
        ));

        let bare_watch = Cli::try_parse_from(["ms213xtool", "status", "--watch"]).unwrap();
        assert!(matches!(
            bare_watch.command,
            Command::Status {
                watch: Some(100),
                full: false,
                force: false,
                ..
            }
        ));

        let bare_short_watch =
            Cli::try_parse_from(["ms213xtool", "status", "-w", "--full"]).unwrap();
        assert!(matches!(
            bare_short_watch.command,
            Command::Status {
                watch: Some(100),
                full: true,
                force: false,
                ..
            }
        ));

        for bad in ["0", "19", "60001"] {
            let err = Cli::try_parse_from(["ms213xtool", "status", "--watch", bad]).unwrap_err();
            let rendered = err.to_string();
            assert!(
                rendered
                    .contains("--watch interval must be between 20 and 60000 ms (default: 100 ms)"),
                "unexpected error for {bad}: {rendered}"
            );
        }

        assert!(Cli::try_parse_from(["ms213xtool", "status", "--force"]).is_err());
    }

    #[test]
    fn clap_parses_watch_flags_and_validates_bounds() {
        let def = Cli::try_parse_from(["ms213xtool", "watch"]).unwrap();
        assert!(!def.json);
        assert!(matches!(
            def.command,
            Command::Watch {
                interval: 100,
                exec: None,
                count: None,
                ..
            }
        ));

        let custom = Cli::try_parse_from([
            "ms213xtool",
            "--json",
            "watch",
            "--port",
            "8-1.3",
            "--interval",
            "250",
            "--exec",
            "echo $MS213X_EVENT",
            "--count",
            "3",
        ])
        .unwrap();
        assert!(custom.json);
        match custom.command {
            Command::Watch {
                device,
                interval,
                exec,
                count,
            } => {
                assert_eq!(device.port.as_deref(), Some("8-1.3"));
                assert_eq!(interval, 250);
                assert_eq!(exec.as_deref(), Some("echo $MS213X_EVENT"));
                assert_eq!(count, Some(3));
            }
            other => panic!("expected Watch, got {other:?}"),
        }

        for bad in ["0", "19", "60001"] {
            assert!(Cli::try_parse_from(["ms213xtool", "watch", "--interval", bad]).is_err());
        }
        assert!(Cli::try_parse_from(["ms213xtool", "watch", "--count", "0"]).is_err());
    }

    #[test]
    fn clap_parses_image_patch_edid_preset_and_rejects_conflict_with_edid_file() {
        let ok = Cli::try_parse_from([
            "ms213xtool",
            "image",
            "patch",
            "in.bin",
            "out.bin",
            "--edid-preset",
            "1440p60-2ch",
        ])
        .unwrap();
        match ok.command {
            Command::Image {
                action: ImageCommand::Patch(args),
            } => {
                assert_eq!(args.edid, None);
                assert_eq!(args.edid_preset.as_deref(), Some("1440p60-2ch"));
            }
            other => panic!("expected Image Patch, got {other:?}"),
        }

        assert!(
            Cli::try_parse_from([
                "ms213xtool",
                "image",
                "patch",
                "in.bin",
                "out.bin",
                "--edid",
                "a.edid",
                "--edid-preset",
                "1080p60-2ch",
            ])
            .is_err()
        );
    }

    #[test]
    fn clap_parses_doctor_flags() {
        let plain = Cli::try_parse_from(["ms213xtool", "doctor"]).unwrap();
        assert!(!plain.json);
        assert!(matches!(plain.command, Command::Doctor { .. }));

        let scoped =
            Cli::try_parse_from(["ms213xtool", "doctor", "--port", "8-1.3", "--json"]).unwrap();
        assert!(scoped.json);
        match scoped.command {
            Command::Doctor { device } => {
                assert_eq!(device.port.as_deref(), Some("8-1.3"));
            }
            other => panic!("expected Doctor, got {other:?}"),
        }
    }

    #[test]
    fn clap_parses_reg_read_and_write_dry_run_default() {
        let rd =
            Cli::try_parse_from(["ms213xtool", "reg", "read", "xdata", "0xF00C", "16"]).unwrap();
        assert!(matches!(
            rd.command,
            Command::Reg {
                action: RegCommand::Read {
                    space: ReadSpace::Xdata,
                    addr: 0xF00C,
                    len: Some(16),
                },
                ..
            }
        ));

        let def =
            Cli::try_parse_from(["ms213xtool", "reg", "write", "xdata", "0xF01D", "0x80"]).unwrap();
        match def.command {
            Command::Reg {
                action:
                    RegCommand::Write {
                        space,
                        addr,
                        value,
                        mask,
                        apply,
                        force,
                    },
                ..
            } => {
                assert_eq!(space, WriteSpace::Xdata);
                assert_eq!(addr, 0xF01D);
                assert_eq!(value, 0x80);
                assert_eq!(mask, None);
                assert!(!apply);
                assert!(!force);
            }
            other => panic!("expected Reg Write, got {other:?}"),
        }

        let rmw = Cli::try_parse_from([
            "ms213xtool",
            "reg",
            "write",
            "--port",
            "8-1.1",
            "xdata",
            "0xF015",
            "0x00",
            "-m",
            "0x04",
            "--apply",
            "-f",
        ])
        .unwrap();
        match rmw.command {
            Command::Reg {
                device,
                action:
                    RegCommand::Write {
                        space,
                        addr,
                        value,
                        mask,
                        apply,
                        force,
                    },
            } => {
                assert_eq!(device.port.as_deref(), Some("8-1.1"));
                assert_eq!(space, WriteSpace::Xdata);
                assert_eq!(addr, 0xF015);
                assert_eq!(value, 0x00);
                assert_eq!(mask, Some(0x04));
                assert!(apply);
                assert!(force);
            }
            other => panic!("expected Reg Write, got {other:?}"),
        }

        assert!(
            Cli::try_parse_from(["ms213xtool", "reg", "write", "idata", "0x10", "0x01"]).is_err()
        );
    }

    #[test]
    fn clap_parses_mixer_subcommands_and_save() {
        let def = Cli::try_parse_from(["ms213xtool", "mixer"]).unwrap();
        assert!(!def.json);
        assert!(matches!(def.command, Command::Mixer { action: None, .. }));

        let get = Cli::try_parse_from(["ms213xtool", "--json", "mixer", "get"]).unwrap();
        assert!(get.json);
        assert!(matches!(
            get.command,
            Command::Mixer {
                action: Some(MixerCommand::Get),
                ..
            }
        ));

        let set = Cli::try_parse_from(["ms213xtool", "mixer", "set", "capture", "mix"]).unwrap();
        assert!(matches!(
            set.command,
            Command::Mixer {
                action: Some(MixerCommand::Set { ref key, ref value }),
                ..
            } if key == "capture" && value == "mix"
        ));

        let rst = Cli::try_parse_from(["ms213xtool", "mixer", "reset"]).unwrap();
        assert!(matches!(
            rst.command,
            Command::Mixer {
                action: Some(MixerCommand::Reset),
                ..
            }
        ));

        // Removed duplicate/legacy save forms (use 'config save')
        assert!(Cli::try_parse_from(["ms213xtool", "mixer", "save"]).is_err());
        assert!(Cli::try_parse_from(["ms213xtool", "mixer", "--save"]).is_err());
    }

    #[test]
    fn clap_parses_pattern_and_osd_commands() {
        let pat_def = Cli::try_parse_from(["ms213xtool", "pattern"]).unwrap();
        assert!(matches!(
            pat_def.command,
            Command::Pattern {
                mode: None,
                force: false,
                ..
            }
        ));

        let pat_av = Cli::try_parse_from(["ms213xtool", "pattern", "avsync", "--force"]).unwrap();
        assert!(matches!(
            pat_av.command,
            Command::Pattern {
                mode: Some(PatternModeArg::Avsync),
                force: true,
                ..
            }
        ));

        let osd_def = Cli::try_parse_from(["ms213xtool", "osd"]).unwrap();
        assert!(matches!(osd_def.command, Command::Osd { action: None, .. }));

        let osd_up = Cli::try_parse_from([
            "ms213xtool",
            "osd",
            "upload",
            "brb.png",
            "--dither",
            "--force",
            "--fit",
            "stretch",
        ])
        .unwrap();
        match osd_up.command {
            Command::Osd {
                action:
                    Some(OsdCommand::Upload {
                        file,
                        fit,
                        dither,
                        raw,
                        force,
                    }),
                ..
            } => {
                assert_eq!(file, PathBuf::from("brb.png"));
                assert_eq!(fit, OsdFitArg::Stretch);
                assert!(dither);
                assert!(!raw);
                assert!(force);
            }
            other => panic!("expected Osd Upload, got {other:?}"),
        }

        let osd_clr = Cli::try_parse_from(["ms213xtool", "osd", "clear"]).unwrap();
        assert!(matches!(
            osd_clr.command,
            Command::Osd {
                action: Some(OsdCommand::Clear),
                ..
            }
        ));
    }

    #[test]
    fn clap_parses_config_subcommands_including_save_reset_saved_and_export_positional() {
        let cfg_save = Cli::try_parse_from(["ms213xtool", "config", "save"]).unwrap();
        assert!(matches!(
            cfg_save.command,
            Command::Config {
                action: ConfigCommand::Save,
                ..
            }
        ));

        let cfg_reset_saved = Cli::try_parse_from(["ms213xtool", "config", "reset-saved"]).unwrap();
        assert!(matches!(
            cfg_reset_saved.command,
            Command::Config {
                action: ConfigCommand::ResetSaved,
                ..
            }
        ));

        let cfg_export =
            Cli::try_parse_from(["ms213xtool", "config", "export", "profile.toml"]).unwrap();
        assert!(matches!(
            cfg_export.command,
            Command::Config {
                action: ConfigCommand::Export { out: Some(_), .. },
                ..
            }
        ));

        let cfg_import =
            Cli::try_parse_from(["ms213xtool", "config", "import", "profile.toml"]).unwrap();
        assert!(matches!(
            cfg_import.command,
            Command::Config {
                action: ConfigCommand::Import { .. },
                ..
            }
        ));

        // Legacy flags removed and bare config requires subcommand
        assert!(Cli::try_parse_from(["ms213xtool", "config"]).is_err());
        assert!(Cli::try_parse_from(["ms213xtool", "config", "--save"]).is_err());
        assert!(Cli::try_parse_from(["ms213xtool", "config", "--reset-saved"]).is_err());
    }
}
