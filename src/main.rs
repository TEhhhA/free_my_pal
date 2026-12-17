mod daemon;
mod device;
mod protocol;
mod pwcam;
mod transport;
mod tui;
mod video;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use device::InstaxPal;
use protocol::*;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};
use transport::{LinkKind, open_adapter_named};
use video::{Webcam, decode_jpeg_to_yuyv};

#[derive(Parser, Debug)]
#[command(
    name = "instax-pal",
    version,
    about = "Linux CLI, TUI and virtual webcam for FUJIFILM instax Pal / Pal 2"
)]
struct Cli {
    /// Bluetooth address (AA:BB:CC:DD:EE:FF). If omitted, uses the single known Instax camera.
    #[arg(long, global = true)]
    address: Option<String>,

    /// Transport selection (auto detects BO26 SPP vs BO54 BLE from name/UUIDs).
    #[arg(long, global = true, value_enum, default_value_t = TransportArg::Auto)]
    transport: TransportArg,

    /// BlueZ adapter name (e.g. hci0). Default: system default adapter.
    #[arg(long, global = true)]
    adapter: Option<String>,

    /// RFCOMM channel override for Classic SPP (otherwise discovered via SDP).
    #[arg(long, global = true)]
    channel: Option<u8>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum TransportArg {
    Auto,
    Spp,
    Ble,
}
impl TransportArg {
    fn link(self) -> Option<LinkKind> {
        match self {
            TransportArg::Auto => None,
            TransportArg::Spp => Some(LinkKind::Spp),
            TransportArg::Ble => Some(LinkKind::Ble),
        }
    }
}

#[derive(Subcommand, Debug, Clone)]
enum Commands {
    /// Internal PipeWire virtual-camera helper.
    #[command(hide = true, name = "__pwcam-helper")]
    PwCamHelper {
        #[arg(long)]
        name: String,
        #[arg(long)]
        media_name: String,
    },
    /// Interactive bluetui-style TUI (live preview, capture, gallery, status).
    Tui,
    /// Open and maintain a persistent Bluetooth connection for other CLI commands.
    Connect,
    /// Scan for nearby/known Instax Pal devices.
    Scan {
        /// Show all Bluetooth devices, not only Instax-looking ones.
        #[arg(long)]
        all: bool,
        /// Scan duration in seconds.
        #[arg(long, default_value_t = 8)]
        duration: u64,
    },
    /// Pair and trust the selected camera via BlueZ.
    Pair {
        /// Remove existing pairing first and pair again.
        #[arg(long)]
        force: bool,
    },
    /// Initialize camera and print device information (INSTAX_INFO / DEVICE_INFO_SERVICE).
    DeviceInfo,
    /// Query camera function/history, battery, media and SW information (CAMERA_INFO).
    CameraInfo,
    /// Stream live view (MJPEG poll) to a v4l2loopback/PipeWire webcam, file or stdout.
    LiveView {
        /// v4l2loopback output device, e.g. /dev/video0.
        #[arg(long)]
        v4l2: Option<String>,
        /// Use a PipeWire virtual camera instead of v4l2loopback.
        #[arg(long)]
        pipewire: bool,
        /// PipeWire camera display name.
        #[arg(long, default_value = "Instax Pal")]
        pipewire_name: String,
        /// Write raw concatenated JPEG frames to this file (MJPEG-like).
        #[arg(long)]
        file: Option<String>,
        /// Write raw concatenated JPEG frames to stdout.
        #[arg(long)]
        stdout: bool,
        /// Stop after this many seconds (default: run until Ctrl-C).
        #[arg(long)]
        duration: Option<u64>,
        /// Optional flash setting before live view: auto|on|off.
        #[arg(long)]
        flash: Option<String>,
        /// Optional image transfer format: mini|mini_h|square|wide.
        #[arg(long)]
        format: Option<String>,
        /// Optional film format: mini|sq|wide|none.
        #[arg(long)]
        film: Option<String>,
        /// Optional live-view effect number (EFFECTS_SET_REMOTE_CAPTURE).
        #[arg(long)]
        effect: Option<u8>,
    },
    /// Start live view, take one photo, download it, stop live view.
    Capture {
        /// Output JPEG file.
        #[arg(long, short, default_value = "capture.jpg")]
        output: String,
    },
    /// IMAGE_MANUAL_UPLOAD_INFO: count photos available on a media.
    ImageManualInfo {
        /// Media: sd|internal|current (or 0|1|2).
        #[arg(long, default_value = "current")]
        media: String,
    },
    /// IMAGE_MANUAL_UPLOAD: transfer one photo by index from camera/SD.
    ImageManualTransfer {
        /// Zero-based photo index.
        index: u32,
        /// Media: sd|internal|current (or 0|1|2).
        #[arg(long, default_value = "current")]
        media: String,
        /// Image type: thumb|main|medium (or 0|1|2).
        #[arg(long, default_value = "main")]
        image_type: String,
        /// Output JPEG file (default: instax_<media>_<index>.jpg).
        #[arg(long, short)]
        output: Option<String>,
    },
    /// IMAGE_AUTO_UPLOAD: transfer the pending auto-transfer photo.
    ImageAutoTransfer {
        /// Output JPEG file (default: auto_<dbIndex>_<dateStamp>.jpg).
        #[arg(long, short)]
        output: Option<String>,
        /// Keep downloading while pending images remain.
        #[arg(long)]
        all: bool,
        #[arg(long, short, default_value = ".")]
        out_dir: String,
    },
    /// IMAGE_MANUAL_UPLOAD: transfer all photos from a media.
    ImageManualTransferAll {
        #[arg(long, default_value = "current")]
        media: String,
        #[arg(long, default_value = "main")]
        image_type: String,
        #[arg(long, short, default_value = ".")]
        out_dir: String,
    },
    /// INTERVAL_RECORD_CONTROL: remote interval / time-lapse shooting.
    IntervalRecord {
        /// Interval mode: short|long|off (or 0/1/255).
        #[arg(long, default_value = "short")]
        kind: String,
        /// Duration to record in seconds (default 10; omit and Ctrl-C to stop manually).
        #[arg(long)]
        duration: Option<u64>,
        #[arg(long)]
        flash: Option<String>,
        #[arg(long)]
        format: Option<String>,
        /// Exposure: 0, +1/3, +2/3, +1, +4/3, +5/3, +2, -1/3 ... -2.
        #[arg(long)]
        exposure: Option<String>,
        /// Interval shooting time enum 0..3 (6/15/30/60 s or 15/30/45/60 min).
        #[arg(long)]
        shooting_time: Option<u8>,
        /// Voice shutter sound 0..5 or 255 random.
        #[arg(long)]
        voice: Option<u8>,
        /// BGM sound 0..6.
        #[arg(long)]
        bgm: Option<u8>,
        /// After stopping, try to download pending auto-transfer images into out-dir.
        #[arg(long)]
        download: bool,
        #[arg(long, short, default_value = ".")]
        out_dir: String,
    },
    /// PARAMETER_RW read (mode 0 current, 1 factory).
    ParameterRead {
        param: String,
        /// Read the factory setting instead of the current setting.
        #[arg(long)]
        factory: bool,
    },
    /// READ_PARAM_COMMAND: read all PARAMETER_RW values in app order.
    ParameterReadAll,
    /// PARAMETER_RW write (mode 2, dt0..dt3).
    ParameterWrite {
        param: String,
        /// dt0 value (numeric or auto/on/off).
        value: String,
        /// Optional dt1 byte for multi-byte settings (e.g. voice_language profile).
        #[arg(long)]
        dt1: Option<u8>,
        /// Optional dt2 byte (e.g. volume settings).
        #[arg(long)]
        dt2: Option<u8>,
        /// Optional dt3 byte (e.g. volume settings).
        #[arg(long)]
        dt3: Option<u8>,
    },
    /// SUPPORT_FUNCTION_INFO: query response types 0..5.
    SupportFunctionInfo,
    /// CAMERA_SETTINGS_GET (0 favorite experience, 1 favorite slots, 2 media info).
    CameraSettingsGet {
        #[arg(long, default_value_t = 0)]
        kind: u8,
    },
    /// IDENTIFY_INFORMATION (0 serial/SSID, 1 light-pen S/N, 2 brightness, 3 BT/MAC).
    IdentifyInformation {
        #[arg(long = "type", default_value_t = 1)]
        info_type: u8,
    },
    /// CURRENT_EFFECTS_GET_ALL: read the six effect slots.
    EffectsGetAll {
        /// Read factory defaults instead of current effects.
        #[arg(long)]
        default: bool,
    },
    /// CURRENT_EFFECTS_SET: copy effect src slot into dst slot.
    EffectsSet { dst: u8, src: u8 },
    /// CURRENT_EFFECTS_SET_ALL: write all effect slots.
    EffectsSetAll { effects: Vec<String> },
    /// EFFECTS_SET_REMOTE_CAPTURE: set live-view effect number.
    EffectsSetRemoteCapture { effect: u8 },
    /// INFORMATION_GET: request effects information (Pal 2).
    EffectsInformation,
    /// TIME_SETTING (SET_DATE_TIME): set camera clock to local time.
    SetDateTime,
    /// SOUND_PLAY_STATUS.
    SoundPlayStatus,
    /// SOUND_PLAY_STOP.
    SoundPlayStop,
    /// SOUND_PLAY_START.
    SoundPlayStart {
        /// Sound category: 0 startup, 1 voice shutter, 2 BGM, 3 warning.
        #[arg(long, default_value_t = 1)]
        category: u8,
        /// Sound slot number (1-based: voice shutter 1..5, BGM 1..6).
        #[arg(long, default_value_t = 1)]
        number: u8,
        #[arg(long, default_value_t = 0)]
        repeat: u8,
    },
    /// SOUND_REGISTER: download a custom sound (WAV) to a slot.
    SoundRegister {
        #[arg(long, short)]
        file: String,
        #[arg(long, default_value_t = 1)]
        category: u8,
        #[arg(long, default_value_t = 0)]
        number: u8,
    },
    /// SOUND_DOWNLOAD_CANCEL.
    SoundDownloadCancel,
    /// EXECUTE_CAMERA_COMMAND: command type + up to 8 parameter bytes.
    CameraCommand {
        #[arg(long, value_parser = parse_u8_auto)]
        command: u8,
        /// Parameters (decimal or 0x hex), up to 8.
        params: Vec<String>,
    },
    /// Undocumented 0x80 0x14 camera RGB LED pattern (ColorSettingsRequest layout).
    LedPattern {
        /// Pattern mode: normal (0), on-print (1), on-print-complete (2), pattern-switch (3).
        #[arg(long, default_value = "normal")]
        mode: String,
        /// Time per colour frame in milliseconds (10..=1000, 10 ms granularity).
        #[arg(long, default_value_t = 1000)]
        time_ms: u16,
        /// Repeat count 0..=255 (0 = play once, 255 = long-running).
        #[arg(long, default_value_t = 255)]
        repeat: u8,
        /// Colours (names, #RRGGBB, or R,G,B), in order. Multiple colours cycle.
        #[arg(value_name = "COLOR")]
        colors: Vec<String>,
    },
    /// Send an arbitrary raw protocol request and print the response.
    Raw {
        #[arg(long, value_parser = parse_u8_auto)]
        mode: u8,
        #[arg(long = "type", value_parser = parse_u8_auto)]
        typ: u8,
        /// Payload as hex string (spaces allowed). Default empty.
        #[arg(long, default_value = "")]
        payload: String,
    },
    /// ADDITIONAL_CAMERA_INFO (battery type, color variation, CPU, flash, format).
    AdditionalCameraInfo,
    /// SW_INFORMATION (lever detection etc.).
    SwInformation,
    /// IMAGE_AUTO_UPLOAD_GET_IMAGE_INFO.
    ImageAutoUploadInfo {
        #[arg(long, default_value_t = 0)]
        kind: u8,
    },
    /// CAMERA_LOG: read subtotal, shooting-date and print-date logs.
    CameraLog {
        /// Also clear logs on the camera after reading (the Android app does this).
        #[arg(long)]
        clear: bool,
    },
    /// USB_ENABLE (0x01 0x05, Bo54/Pal 2).
    UsbEnable {
        /// 0 = disabled, 1 = enabled.
        #[arg(long, default_value_t = 0)]
        status: u8,
    },
    /// SHUT_DOWN.
    ShutDown,
}

pub(crate) fn parse_u8_auto(s: &str) -> std::result::Result<u8, String> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u8::from_str_radix(hex, 16).map_err(|e| format!("invalid hex byte {s}: {e}"))
    } else {
        t.parse::<u8>()
            .map_err(|e| format!("invalid byte {s}: {e}"))
    }
}

pub(crate) fn parse_hex_payload(s: &str) -> Result<Vec<u8>> {
    let cleaned: String = s
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
        .collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    hex::decode(&cleaned).context("payload must be hexadecimal bytes")
}

pub(crate) fn parse_media(s: &str) -> Result<u8> {
    match s.to_ascii_lowercase().as_str() {
        "sd" | "sdcard" | "sd_card" | "0" => Ok(0),
        "internal" | "builtin" | "built-in" | "1" => Ok(1),
        "current" | "2" => Ok(2),
        _ => bail!("unknown media '{s}' (use sd|internal|current)"),
    }
}

pub(crate) fn parse_image_type(s: &str) -> Result<u8> {
    match s.to_ascii_lowercase().as_str() {
        "thumb" | "thumbnail" | "0" => Ok(0),
        "main" | "full" | "1" => Ok(1),
        "medium" | "med" | "2" => Ok(2),
        _ => bail!("unknown image type '{s}' (use thumb|main|medium)"),
    }
}

pub(crate) fn parse_flash(s: &str) -> Result<u8> {
    match s.to_ascii_lowercase().as_str() {
        "auto" | "0" => Ok(0),
        "on" | "1" => Ok(1),
        "off" | "2" => Ok(2),
        _ => bail!("unknown flash '{s}' (use auto|on|off)"),
    }
}

pub(crate) fn parse_format(s: &str) -> Result<u8> {
    match s.to_ascii_lowercase().as_str() {
        "mini" | "mini_vertical" | "mini-v" | "0" => Ok(0),
        "mini_h" | "mini-horizontal" | "mini-h" | "1" => Ok(1),
        "square" | "sq" | "2" => Ok(2),
        "wide" | "3" => Ok(3),
        _ => bail!("unknown transfer format '{s}' (use mini|mini_h|square|wide)"),
    }
}

pub(crate) fn parse_film(s: &str) -> Result<u8> {
    match s.to_ascii_lowercase().as_str() {
        "mini" | "0" => Ok(0),
        "sq" | "square" | "1" => Ok(1),
        "wide" | "2" => Ok(2),
        "none" | "255" => Ok(255),
        _ => bail!("unknown film format '{s}' (use mini|sq|wide|none)"),
    }
}

pub(crate) fn parse_interval_kind(s: &str) -> Result<u8> {
    match s.to_ascii_lowercase().as_str() {
        "long" | "0" => Ok(0),
        "short" | "1" => Ok(1),
        "off" | "255" => Ok(255),
        _ => bail!("unknown interval kind '{s}' (use short|long|off)"),
    }
}

pub(crate) fn parse_exposure(s: &str) -> Result<u8> {
    let t = s.trim().to_ascii_lowercase();
    let v = match t.as_str() {
        "0" | "0/3" => 0,
        "+1/3" | "1/3" => 1,
        "+2/3" | "2/3" => 2,
        "+1" | "+3/3" => 3,
        "+4/3" | "+1+1/3" => 4,
        "+5/3" | "+1+2/3" => 5,
        "+2" | "+6/3" => 6,
        "-1/3" => 129,
        "-2/3" => 130,
        "-1" => 131,
        "-4/3" | "-1-1/3" => 132,
        "-5/3" | "-1-2/3" => 133,
        "-2" => 134,
        _ => return parse_media_numeric(&t).or_else(|_| bail!("unknown exposure '{s}'")),
    };
    Ok(v)
}
fn parse_media_numeric(s: &str) -> Result<u8> {
    s.parse::<u8>().context("numeric exposure")
}

pub(crate) fn parse_param(s: &str) -> Result<u8> {
    let t = s.trim().to_ascii_lowercase();
    if let Ok(v) = parse_u8_auto(&t) {
        return Ok(v);
    }
    let v = match t.as_str() {
        "auto_power_off" | "auto-power-off" => param::AUTO_POWER_OFF,
        "led" | "led_at_start_up" => param::LED_AT_START_UP,
        "auto_delete" | "automatic_picture_deletion" => param::AUTOMATIC_PICTURE_DELETION,
        "volume" | "volume_setting" => param::VOLUME_SETTING,
        "power_on_sound" | "power_on_sound_type" => param::POWER_ON_SOUND_TYPE,
        "voice_shutter" | "voice_shutter_sound_type" => param::VOICE_SHUTTER_SOUND_TYPE,
        "bgm" | "bgm_sound_type" => param::BGM_SOUND_TYPE,
        "date_print" | "date_print_setting" => param::DATE_PRINT_SETTING,
        "date_print_order" | "date_print_order_setting" => param::DATE_PRINT_ORDER_SETTING,
        "threed_lut" | "threed_lut_print_setting" => param::THREED_LUT_PRINT_SETTING,
        "transfer_format" | "format" => param::TRANSFER_FORMAT,
        "flash" | "flash_setting" => param::FLASH_SETTING,
        "exposure" | "exposure_setting" => param::EXPOSURE_SETTING,
        "long_interval" | "long_interval_shoot_time" => param::LONG_INTERVAL_SHOOT_TIME,
        "short_interval" | "short_interval_shoot_time" => param::SHORT_INTERVAL_SHOOT_TIME,
        "voice_language" | "voice_language_settings" => param::VOICE_LANGUAGE_SETTINGS,
        "delete_original" | "delete_original_image_after_transfer" => {
            param::DELETE_ORIGINAL_IMAGE_AFTER_TRANSFER
        }
        "film_format" | "film" => param::FILM_FORMAT,
        "gif_shot_number" | "gif_shots" => param::GIF_SHOT_NUMBER,
        "still_gif_switch" | "shoot_mode" | "mode" => param::STILL_GIF_SWITCH,
        _ => bail!(
            "unknown parameter '{s}' (use numeric id or name, e.g. flash, transfer_format, film_format, still_gif_switch)"
        ),
    };
    Ok(v)
}

pub(crate) fn parse_led_mode(s: &str) -> Result<u8> {
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    match lower.as_str() {
        "normal" | "0" => Ok(0),
        "on-print" | "on_print" | "print" | "on-trigger" | "1" => Ok(1),
        "on-print-complete" | "on-print-completion" | "on_print_completion" | "complete" | "2" => {
            Ok(2)
        }
        "pattern-switch" | "pattern_switch" | "switch" | "3" => Ok(3),
        _ => {
            let v = parse_u8_auto(t).map_err(anyhow::Error::msg)?;
            if v > 3 {
                bail!("LED pattern mode must be 0..=3 (got {v})");
            }
            Ok(v)
        }
    }
}

pub(crate) fn parse_led_color(s: &str) -> Result<(u8, u8, u8)> {
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    match lower.as_str() {
        "red" => return Ok((255, 0, 0)),
        "green" => return Ok((0, 255, 0)),
        "blue" => return Ok((0, 0, 255)),
        "cyan" => return Ok((0, 255, 255)),
        "magenta" | "purple" => return Ok((255, 0, 255)),
        "yellow" => return Ok((255, 255, 0)),
        "white" => return Ok((255, 255, 255)),
        "black" | "off" => return Ok((0, 0, 0)),
        _ => {}
    }
    if t.contains(',') {
        let parts: Vec<&str> = t.split(',').collect();
        if parts.len() == 3 {
            let r = parse_u8_auto(parts[0].trim()).map_err(anyhow::Error::msg)?;
            let g = parse_u8_auto(parts[1].trim()).map_err(anyhow::Error::msg)?;
            let b = parse_u8_auto(parts[2].trim()).map_err(anyhow::Error::msg)?;
            return Ok((r, g, b));
        }
        bail!("invalid colour '{s}' (use R,G,B with three decimal/hex bytes)");
    }
    let h = lower.strip_prefix('#').unwrap_or(&lower);
    let h = h.strip_prefix("0x").unwrap_or(h);
    if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        let v = u32::from_str_radix(h, 16).context("invalid RGB hex colour")?;
        return Ok((
            ((v >> 16) & 0xff) as u8,
            ((v >> 8) & 0xff) as u8,
            (v & 0xff) as u8,
        ));
    }
    bail!("unknown LED colour '{s}' (use a name, #RRGGBB, or R,G,B)")
}

pub(crate) fn parse_led_colors(s: &str) -> Result<Vec<(u8, u8, u8)>> {
    let mut out = Vec::new();
    for tok in s.split_whitespace() {
        out.push(parse_led_color(tok)?);
    }
    Ok(out)
}

pub(crate) fn param_name(id: u8) -> &'static str {
    match id {
        0 => "auto_power_off",
        1 => "led_at_start_up",
        2 => "automatic_picture_deletion",
        3 => "volume_setting",
        4 => "power_on_sound_type",
        5 => "voice_shutter_sound_type",
        6 => "bgm_sound_type",
        7 => "date_print_setting",
        8 => "date_print_order_setting",
        9 => "threed_lut_print_setting",
        10 => "transfer_format",
        11 => "flash_setting",
        12 => "exposure_setting",
        14 => "long_interval_shoot_time",
        16 => "short_interval_shoot_time",
        17 => "voice_language_settings",
        18 => "delete_original_image_after_transfer",
        28 => "film_format",
        29 => "gif_shot_number",
        30 => "still_gif_switch",
        _ => "unknown",
    }
}

pub(crate) fn format_support_info(t: u8, res: &Result<SupportInfo>) -> String {
    match res {
        Ok(SupportInfo::ImageSupport {
            width,
            height,
            pic_type,
            pic_option,
            pic_option2,
            size,
        }) => format!(
            "type {} (IMAGE_SUPPORT): {}x{} picType={} picOption={} picOption2={:?} size={}",
            t, width, height, pic_type, pic_option, pic_option2, size
        ),
        Ok(SupportInfo::Battery(b)) => format!(
            "type {} (BATTERY): level={} capacity={}% chargerType={} chargerState={}",
            t,
            b.level_name(),
            b.capacity,
            b.charger_type,
            b.charger_state
        ),
        Ok(SupportInfo::CameraStatus(s)) => format!(
            "type {} (CAMERA_FUNCTION): status={} battery={} capacity={}% autoTransferCount={} chargerState={} error=0x{:08X}",
            t,
            s.status_name(),
            s.battery_level_info & 7,
            s.battery_capacity,
            s.auto_image_transfer_count,
            s.charger_state,
            s.camera_error
        ),
        Ok(SupportInfo::CameraHistory(n)) => {
            format!("type {} (CAMERA_HISTORY): totalShots={}", t, n)
        }
        Ok(SupportInfo::PrinterFunction {
            film_data,
            status_data,
            result_data,
            print_wait_time,
            error_data,
        }) => format!(
            "type {} (PRINTER_FUNCTION): film={} status={} result={} printWait={} error=0x{:08X}",
            t, film_data, status_data, result_data, print_wait_time, error_data
        ),
        Ok(SupportInfo::PrinterHistory {
            total_print_num,
            total_eject_fc_num,
        }) => format!(
            "type {} (PRINT_HISTORY): totalPrintNum={} totalEjectFCNum={}",
            t, total_print_num, total_eject_fc_num
        ),
        Ok(SupportInfo::Other { type_id, payload }) => {
            format!("type {} (other): payload={}", type_id, hex::encode(payload))
        }
        Err(e) => format!("type {}: error {e}", t),
    }
}

pub(crate) fn format_camera_log(log: &CameraLog) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "Subtotal log ({}):",
        if log.is_bo54 { "Bo54" } else { "Bo26" }
    ));
    lines.push(format!(
        "  cardVersionUPTimes: {}",
        log.subtotal.card_version_up_times
    ));
    lines.push(format!(
        "  appVersionUPTimes: {}",
        log.subtotal.app_version_up_times
    ));
    if log.is_bo54 {
        lines.push(format!(
            "  sdCardRecordTimes: {}",
            log.subtotal.sd_card_record_times
        ));
        lines.push(format!(
            "  internalMediaRecordTimes: {}",
            log.subtotal.internal_media_record_times
        ));
        lines.push(format!(
            "  highImageRecordTimes: {}",
            log.subtotal.high_image_record_times
        ));
        lines.push(format!(
            "  lowImageRecordTimes: {}",
            log.subtotal.low_image_record_times
        ));
        lines.push(format!(
            "  throughModeRecordTimes: {}",
            log.subtotal.through_mode_record_times
        ));
        lines.push(format!(
            "  jacketModeRecordTimes: {}",
            log.subtotal.jacket_mode_record_times
        ));
        lines.push(format!(
            "  transferLeverOperateTimes: {}",
            log.subtotal.transfer_lever_operate_times
        ));
        lines.push(format!(
            "  printLeverOperateTimes: {}",
            log.subtotal.print_lever_operate_times
        ));
    }
    lines.push(format!("Shooting-date logs ({}):", log.recordings.len()));
    if log.recordings.is_empty() {
        lines.push("  (none)".into());
    }
    for r in &log.recordings {
        lines.push(format!("  [{}]", r.date_stamp));
        if log.is_bo54 {
            lines.push(format!("    manualSingleRecordTimes={} manualContinuousRecordTimes={} manualContinuousExecuteTimes={}",
                r.manual_single_record_times, r.manual_continuous_record_times, r.manual_continuous_execute_times));
            lines.push(format!("    remoteRecordTimes={} remoteContinuousRecordTimes={} remoteContinuousExecuteTimes={}",
                r.remote_record_times, r.remote_continuous_record_times, r.remote_continuous_execute_times));
        } else {
            lines.push(format!(
                "    manualSingle={} manualContinuousRecord={} manualContinuousExecute={}",
                r.manual_single_record_times,
                r.manual_continuous_record_times,
                r.manual_continuous_execute_times
            ));
            lines.push(format!(
                "    miniPrinterButton={} sqPrinterButton={} widePrinterButton={}",
                r.mini_printer_button_record_times,
                r.sq_printer_button_record_times,
                r.wide_printer_button_record_times
            ));
            lines.push(format!("    remote={} autoShortRecord={} autoLongRecord={} autoShortExecute={} autoLongExecute={}",
                r.remote_record_times, r.automatic_short_interval_record_times, r.automatic_long_interval_record_times,
                r.automatic_short_interval_execute_times, r.automatic_long_interval_execute_times));
        }
    }
    lines.push(format!("Print-date logs ({}):", log.printings.len()));
    if log.printings.is_empty() {
        lines.push("  (none)".into());
    }
    for p in &log.printings {
        lines.push(format!("  [{}]", p.date_stamp));
        if log.is_bo54 {
            lines.push(format!("    connectedPrinterOK={} printAttempt={} miniOK={} sqOK={} wideOK={} threeDLutOK={}",
                p.connected_printer_ok_times, p.print_attempt_times, p.mini_print_ok_times,
                p.sq_print_ok_times, p.wide_print_ok_times, p.threed_lut_print_ok_times));
        } else {
            lines.push(format!(
                "    printAttempt={} miniOK={} sqOK={} wideOK={} threeDLutOK={}",
                p.print_attempt_times,
                p.mini_print_ok_times,
                p.sq_print_ok_times,
                p.wide_print_ok_times,
                p.threed_lut_print_ok_times
            ));
        }
    }
    lines
}

pub(crate) fn format_additional_info(
    info: &AdditionalCameraInfo,
    transfer_format: Option<u8>,
    flash: Option<u8>,
    raw: &[u8],
) -> Vec<String> {
    let mut lines = vec![
        format!(
            "battery type: {} (0x{:02X})",
            info.battery_type, info.battery_type
        ),
        format!(
            "color variation: {} (0x{:02X})",
            info.color_variation, info.color_variation
        ),
        format!(
            "printer CPU type: {} (byte {})",
            info.printer_cpu_type.name(),
            info.raw_cpu_byte
        ),
        format!("reserved byte: 0x{:02X}", info.reserved),
    ];
    if let Some(v) = transfer_format {
        lines.push(format!(
            "transfer format: {} ({})",
            match v {
                0 => "MINI_VERTICAL",
                1 => "MINI_HORIZONTAL",
                2 => "SQUARE",
                3 => "WIDE",
                _ => "UNKNOWN",
            },
            v
        ));
    }
    if let Some(v) = flash {
        lines.push(format!(
            "flash: {} ({})",
            match v {
                0 => "AUTO",
                1 => "ON",
                2 => "OFF",
                _ => "UNKNOWN",
            },
            v
        ));
    }
    lines.push(format!("raw payload: {}", hex::encode(raw)));
    lines
}

pub(crate) fn format_sw_info(sw: &SwInformation, raw: &[u8]) -> Vec<String> {
    vec![
        format!(
            "lever detected: {}",
            if sw.lever_detected { "YES" } else { "NO" }
        ),
        format!("flags byte: 0x{:02X} (bit 3 = lever)", sw.raw_flags),
        format!("raw payload: {}", hex::encode(raw)),
    ]
}

pub(crate) fn format_camera_settings(s: &CameraSettingsGet) -> Vec<String> {
    match s {
        CameraSettingsGet::FavoriteExperienceEvenOnce(v) => vec![
            format!("type: 0 (EXPERIENCE_IN_SETTING_FAVORITES)"),
            format!(
                "experienced favorites even once: {}",
                if *v { "YES" } else { "NO" }
            ),
        ],
        CameraSettingsGet::Favorites(v) => vec![
            "type: 1 (FAVORITE_SETTING)".into(),
            format!("favorite1: A={} B={}", v[0], v[1]),
            format!("favorite2: A={} B={}", v[2], v[3]),
            format!("favorite3: A={} B={}", v[4], v[5]),
        ],
        CameraSettingsGet::Media(m) => vec![
            "type: 2 (MEDIA_INFO)".into(),
            format!("active media: {} ({})", m.active_name(), m.active_media),
            format!("valid media: {} ({})", m.valid_name(), m.valid_media),
            format!("usb valid: {} ({})", m.usb_name(), m.usb_valid),
        ],
        CameraSettingsGet::Other { type_id, payload } => vec![
            format!("type: {} (other)", type_id),
            format!("payload: {}", hex::encode(payload)),
        ],
    }
}

pub(crate) fn format_identify(i: &IdentifyInfo) -> Vec<String> {
    let raw_hex = hex::encode(&i.raw_value);
    let mut lines = vec![
        format!("type: {} ({})", i.info_type, i.type_name()),
        format!("value: '{}'", i.value),
    ];
    if i.raw_value
        .iter()
        .any(|b| !b.is_ascii_graphic() && *b != b' ')
    {
        lines.push(format!("raw bytes: {}", raw_hex));
    }
    lines
}

pub(crate) fn format_version_info(v: &SupportVersionInfo) -> Vec<String> {
    vec![
        format!("supportFunctionInfo: 0x{:02X}", v.support_function_info),
        format!("deviceInfoVersion: {}", v.device_info_version),
        format!("supportImgInfoVersion: {}", v.support_img_info_version),
        format!("batteryInfoVersion: {}", v.battery_info_version),
        format!("printerFuncInfoVersion: {}", v.printer_func_info_version),
        format!(
            "printerHistoryInfoVersion: {}",
            v.printer_history_info_version
        ),
        format!("cameraFuncInfoVersion: {}", v.camera_func_info_version),
        format!(
            "cameraHistoryInfoVersion: {}",
            v.camera_history_info_version
        ),
    ]
}

async fn connect_real(cli: &Cli) -> Result<transport::Connection> {
    let forced = cli.transport.link();

    // Basic stable path for the Android/classic instax Pal:
    // with an explicit address and transport auto/spp, connect directly with a raw RFCOMM
    // socket (channel 6) without touching BlueZ D-Bus at all.
    let conn = if forced != Some(LinkKind::Ble) {
        if let Some(a) = &cli.address {
            let addr: bluer::Address = a
                .parse()
                .with_context(|| format!("invalid Bluetooth address: {a}"))?;
            println!("Target: {addr} via {}", LinkKind::Spp.label());
            let mut last_err = None;
            let mut connected = None;
            for attempt in 0..7 {
                match transport::connect_spp_direct(addr, cli.channel).await {
                    Ok(conn) => {
                        connected = Some(conn);
                        break;
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        let transient = msg.contains("timed out")
                            || msg.contains("Connection reset")
                            || msg.contains("Connection refused")
                            || msg.contains("Host is down")
                            || msg.contains("resource busy")
                            || msg.contains("os error 16");
                        if msg.contains("EACCES") || msg.contains("Permission denied") {
                            return Err(e);
                        }
                        last_err = Some(e);
                        if !transient || attempt == 6 {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(900)).await;
                    }
                }
            }
            match connected {
                Some(conn) => conn,
                None => {
                    return Err(
                        last_err.unwrap_or_else(|| anyhow::anyhow!("SPP connection failed"))
                    );
                }
            }
        } else {
            let adapter = open_adapter_named(cli.adapter.as_deref()).await?;
            let (addr, kind, name) = transport::resolve_target(&adapter, None, forced).await?;
            println!(
                "Target: {addr} {} via {}",
                if name.is_empty() { "<unnamed>" } else { &name },
                kind.label()
            );
            match kind {
                LinkKind::Spp => transport::connect_spp_direct(addr, cli.channel).await?,
                LinkKind::Ble => transport::connect(&adapter, addr, kind, cli.channel).await?,
            }
        }
    } else {
        let adapter = open_adapter_named(cli.adapter.as_deref()).await?;
        let (addr, kind, name) =
            transport::resolve_target(&adapter, cli.address.as_deref(), forced).await?;
        println!(
            "Target: {addr} {} via {}",
            if name.is_empty() { "<unnamed>" } else { &name },
            kind.label()
        );
        transport::connect(&adapter, addr, kind, cli.channel).await?
    };
    Ok(conn)
}

async fn open_client(cli: &Cli) -> Result<InstaxPal> {
    let addr_hint: bluer::Address = cli
        .address
        .as_deref()
        .and_then(|a| a.parse().ok())
        .unwrap_or_else(bluer::Address::any);
    let conn = if let Some(conn) = daemon::try_connect_proxy(addr_hint).await {
        conn
    } else {
        connect_real(cli).await?
    };

    let mut pal = InstaxPal::new(conn);
    let info = pal.init().await.context("protocol handshake failed")?;
    println!(
        "Camera: model={} serial={} fw={} sw={}",
        info.model.as_deref().unwrap_or("?"),
        info.serial.as_deref().unwrap_or("?"),
        info.fw_revision.as_deref().unwrap_or("?"),
        info.sw_revision.as_deref().unwrap_or("?")
    );
    Ok(pal)
}

async fn open_client_fi054(cli: &Cli, feature: &str) -> Result<InstaxPal> {
    let pal = open_client(cli).await?;
    if pal.model() != Some(device::MODEL_PAL2) {
        bail!(
            "{} requires instax Pal 2 (FI054); this camera reports {}",
            feature,
            pal.model().unwrap_or("unknown")
        );
    }
    Ok(pal)
}

async fn apply_live_settings(
    pal: &mut InstaxPal,
    flash: Option<&str>,
    format: Option<&str>,
    film: Option<&str>,
) -> Result<()> {
    if let Some(v) = flash {
        pal.parameter_write(param::FLASH_SETTING, parse_flash(v)?)
            .await?;
    }
    if let Some(v) = format {
        pal.parameter_write(param::TRANSFER_FORMAT, parse_format(v)?)
            .await?;
    }
    if let Some(v) = film {
        pal.parameter_write(param::FILM_FORMAT, parse_film(v)?)
            .await?;
    }
    Ok(())
}

fn find_v4l2loopback() -> Option<String> {
    for idx in 0..64 {
        let link = format!("/sys/class/video4linux/video{idx}");
        if let Ok(target) = std::fs::read_link(&link) {
            let t = target.to_string_lossy();
            if t.contains("virtual/video4linux") {
                let dev = format!("/dev/video{idx}");
                if std::path::Path::new(&dev).exists() {
                    return Some(dev);
                }
            }
        }
    }
    None
}

async fn cmd_live_view(
    cli: &Cli,
    v4l2: Option<String>,
    pipewire: bool,
    pipewire_name: String,
    file: Option<String>,
    stdout: bool,
    duration: Option<u64>,
    flash: Option<String>,
    format: Option<String>,
    film: Option<String>,
    effect: Option<u8>,
) -> Result<()> {
    let mut pal = open_client(cli).await?;
    if effect.is_some() || flash.is_some() || format.is_some() || film.is_some() {
        apply_live_settings(
            &mut pal,
            flash.as_deref(),
            format.as_deref(),
            film.as_deref(),
        )
        .await?;
        if let Some(e) = effect {
            pal.effects_set_remote_capture(e).await?;
            println!("Live-view effect set to {e}");
        }
    }

    // Default out-of-box webcam: use the existing v4l2loopback device (Firefox/LibreWolf
    // enumerate V4L2 directly). If no v4l2loopback exists, fall back to a PipeWire camera.
    let v4l2 = v4l2.or_else(|| {
        if !pipewire && file.is_none() && !stdout {
            find_v4l2loopback()
        } else {
            None
        }
    });
    let use_pipewire = pipewire || (v4l2.is_none() && file.is_none() && !stdout);

    let mut out_file: Option<File> = None;
    if let Some(path) = &file {
        out_file = Some(File::create(path).with_context(|| format!("create {path}"))?);
    }

    pal.live_view_start().await?;
    println!("Live view started. Press Ctrl-C to stop.");
    if let Some(dev) = &v4l2 {
        println!("Virtual webcam target: {dev} (format will be set from first JPEG frame)");
    }
    let mut pvcam: Option<pwcam::PipeWireCam> = if use_pipewire {
        println!(
            "Starting PipeWire virtual camera '{}' (select in a PipeWire-aware browser/app)",
            pipewire_name
        );
        Some(pwcam::PipeWireCam::start("instax-pal", &pipewire_name).await?)
    } else {
        None
    };

    let mut webcam: Option<Webcam> = None;
    let mut frame = Vec::new();
    let mut frames = 0u64;
    let start = Instant::now();
    let stop_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag_sig = stop_flag.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            stop_flag_sig.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    });

    loop {
        if stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
            println!("\nStopping...");
            break;
        }
        if let Some(d) = duration {
            if start.elapsed() >= Duration::from_secs(d) {
                println!("\nDuration reached, stopping...");
                break;
            }
        }
        // Do not cancel an in-flight request on Ctrl-C: finish it, then send LIVE_VIEW_STOP
        // cleanly. This avoids leaving the persistent daemon/camera protocol out of sync.
        match pal.live_view_next_chunk().await? {
            None => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Some(chunk) => {
                frame.extend_from_slice(&chunk.data);
                if chunk.is_frame_end() {
                    frames += 1;
                    if let Some(path) = &v4l2 {
                        if webcam.is_none() {
                            let (w, h, _yuyv) = decode_jpeg_to_yuyv(&frame)?;
                            let mut cam = Webcam::open(path, w, h)?;
                            cam.write_jpeg(&frame)?;
                            webcam = Some(cam);
                        } else if let Some(cam) = webcam.as_mut() {
                            if let Err(e) = cam.write_jpeg(&frame) {
                                eprintln!("webcam frame error: {e}");
                            }
                        }
                    }
                    if let Some(pc) = pvcam.as_mut() {
                        match video::decode_jpeg_to_rgb(&frame) {
                            Ok((w, h, rgb)) => {
                                if let Err(e) = pc.send_frame(w as u32, h as u32, &rgb).await {
                                    eprintln!("PipeWire camera frame error: {e}");
                                }
                            }
                            Err(e) => eprintln!("PipeWire JPEG decode error: {e}"),
                        }
                    }
                    if let Some(f) = out_file.as_mut() {
                        f.write_all(&frame).context("write MJPEG frame")?;
                        f.flush().ok();
                    }
                    if stdout {
                        use std::io::Write as _;
                        std::io::stdout().write_all(&frame).ok();
                        std::io::stdout().flush().ok();
                    }
                    if frames == 1 || frames % 30 == 0 {
                        println!(
                            "frames={} last_jpeg={} bytes elapsed={:.1}s",
                            frames,
                            frame.len(),
                            start.elapsed().as_secs_f32()
                        );
                    }
                    frame.clear();
                }
            }
        }
    }
    if let Some(pc) = pvcam.take() {
        pc.stop().await;
    }
    pal.live_view_stop().await?;
    if let Some(cam) = webcam {
        println!("Virtual webcam wrote {} frames", cam.frames());
    }
    println!("Live view stopped ({} frames received)", frames);
    Ok(())
}

async fn cmd_capture(cli: &Cli, output: String) -> Result<()> {
    let mut pal = open_client(cli).await?;
    pal.live_view_start().await?;
    // Wait for a first complete live-view frame so the camera is really streaming.
    let mut frame = Vec::new();
    let mut ready = false;
    for _ in 0..100 {
        if let Some(chunk) = pal.live_view_next_chunk().await? {
            frame.extend_from_slice(&chunk.data);
            if chunk.is_frame_end() {
                ready = true;
                break;
            }
        } else {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    if !ready {
        eprintln!("warning: no live-view frame received before capture, trying anyway");
    }
    let result = pal.capture_photo().await;
    let stop_result = pal.live_view_stop().await;
    let (data, date_stamp) = result?;
    stop_result?;
    fs::write(&output, &data).with_context(|| format!("write {output}"))?;
    println!(
        "Saved {} bytes to {} (camera dateStamp='{}')",
        data.len(),
        output,
        date_stamp
    );
    Ok(())
}

fn save_image(out_dir: &str, name: &str, data: &[u8]) -> Result<String> {
    fs::create_dir_all(out_dir).ok();
    let path = Path::new(out_dir).join(name);
    fs::write(&path, data).with_context(|| format!("write {}", path.display()))?;
    Ok(path.display().to_string())
}

async fn cmd_image_manual_info(cli: &Cli, media: String) -> Result<()> {
    let media_id = parse_media(&media)?;
    let mut pal = open_client(cli).await?;
    let count = pal.image_manual_transfer_info(media_id).await?;
    println!("Media {}: {} photo(s) available", media, count);
    Ok(())
}

async fn cmd_image_manual_transfer(
    cli: &Cli,
    index: u32,
    media: String,
    image_type: String,
    output: Option<String>,
) -> Result<()> {
    let media_id = parse_media(&media)?;
    let type_id = parse_image_type(&image_type)?;
    let mut pal = open_client(cli).await?;
    let (data, date_stamp) = pal.image_manual_transfer(media_id, type_id, index).await?;
    let path = output.unwrap_or_else(|| format!("instax_{}_{}.jpg", media_id, index));
    fs::write(&path, &data).with_context(|| format!("write {path}"))?;
    println!(
        "Saved {} bytes to {} (camera dateStamp='{}')",
        data.len(),
        path,
        date_stamp.trim()
    );
    Ok(())
}

async fn cmd_image_auto_transfer(
    cli: &Cli,
    output: Option<String>,
    all: bool,
    out_dir: String,
) -> Result<()> {
    let mut pal = open_client(cli).await?;
    let mut n = 0u32;
    loop {
        match pal.image_auto_transfer_info().await? {
            Some(db) => {
                let (data, start) = pal.image_auto_transfer(db).await?;
                let path = if let Some(p) = output.clone() {
                    p
                } else {
                    let stamp = start.date_stamp.trim().replace(['/', ':', ' ', '\0'], "_");
                    let name = if stamp.is_empty() {
                        format!("auto_{:04}_{:03}.jpg", db, n)
                    } else {
                        format!("auto_{:04}_{}.jpg", db, stamp)
                    };
                    save_image(&out_dir, &name, &data)?
                };
                fs::write(&path, &data).with_context(|| format!("write {path}"))?;
                println!(
                    "Saved auto image dbIndex={} {} bytes -> {} (date='{}'){}",
                    db,
                    data.len(),
                    path,
                    start.date_stamp.trim(),
                    start
                        .auto_meta
                        .as_ref()
                        .map(|m| format!("\n  metadata: {}", m.describe()))
                        .unwrap_or_default()
                );
                n += 1;
                if !all || output.is_some() {
                    break;
                }
            }
            None => {
                if n == 0 {
                    println!("No pending auto-transfer image.");
                }
                break;
            }
        }
        if n >= 500 {
            break;
        }
    }
    println!("Downloaded {} auto image(s)", n);
    Ok(())
}

async fn cmd_image_manual_transfer_all(
    cli: &Cli,
    media: String,
    image_type: String,
    out_dir: String,
) -> Result<()> {
    let media_id = parse_media(&media)?;
    let type_id = parse_image_type(&image_type)?;
    let mut pal = open_client(cli).await?;
    let count = pal.image_manual_transfer_info(media_id).await?;
    println!("Downloading {} photo(s) from media {}", count, media);
    for i in 0..count {
        match pal.image_manual_transfer(media_id, type_id, i).await {
            Ok((data, date)) => {
                let stamp = date.trim().replace(['/', ':', ' ', '\0'], "_");
                let fname = if stamp.is_empty() {
                    format!("instax_{}_{}.jpg", media_id, i)
                } else {
                    format!("instax_{}_{}_{}.jpg", media_id, i, stamp)
                };
                let path = save_image(&out_dir, &fname, &data)?;
                println!("[{}] saved {} ({} bytes)", i, path, data.len());
            }
            Err(e) => eprintln!("[{}] failed: {e}", i),
        }
    }
    Ok(())
}

async fn cmd_interval_record(
    cli: &Cli,
    kind: String,
    duration: Option<u64>,
    flash: Option<String>,
    format: Option<String>,
    exposure: Option<String>,
    shooting_time: Option<u8>,
    voice: Option<u8>,
    bgm: Option<u8>,
    download: bool,
    out_dir: String,
) -> Result<()> {
    let interval_type = parse_interval_kind(&kind)?;
    let mut pal = open_client(cli).await?;

    if let Some(v) = voice {
        pal.parameter_write(param::VOICE_SHUTTER_SOUND_TYPE, v)
            .await?;
    }
    if let Some(v) = bgm {
        pal.parameter_write(param::BGM_SOUND_TYPE, v).await?;
    }
    if let Some(v) = flash {
        pal.parameter_write(param::FLASH_SETTING, parse_flash(&v)?)
            .await?;
    }
    if let Some(v) = format {
        pal.parameter_write(param::TRANSFER_FORMAT, parse_format(&v)?)
            .await?;
    }
    if let Some(v) = exposure {
        pal.parameter_write(param::EXPOSURE_SETTING, parse_exposure(&v)?)
            .await?;
    }
    let time_param = if interval_type == 0 {
        param::LONG_INTERVAL_SHOOT_TIME
    } else {
        param::SHORT_INTERVAL_SHOOT_TIME
    };
    if let Some(v) = shooting_time {
        pal.parameter_write(time_param, v).await?;
    }

    pal.interval_start(interval_type).await?;
    println!(
        "Interval shooting started (type {}). Press Ctrl-C or wait for duration...",
        interval_type
    );

    let start = Instant::now();
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    loop {
        let st = pal.interval_status().await?;
        println!(
            "interval status={} type={} time_enum={} shot={} elapsed={}",
            match st.status {
                0 => "ACCEPTABLE",
                1 => "NOT_ACCEPTABLE",
                2 => "PROCESSING",
                _ => "?",
            },
            st.interval_type,
            st.interval_length,
            st.shot,
            st.elapsed_time
        );
        if let Some(d) = duration {
            if start.elapsed() >= Duration::from_secs(d) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        } else {
            tokio::select! {
                _ = &mut ctrl_c => break,
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }
    if interval_type != 255 {
        pal.interval_stop().await?;
        println!("Interval shooting stopped.");
    }

    if download {
        println!("Looking for pending auto-transfer images...");
        let mut n = 0u32;
        loop {
            match pal.image_auto_transfer_info().await? {
                Some(db) => match pal.image_auto_transfer(db).await {
                    Ok((data, start)) => {
                        let stamp = start.date_stamp.trim().replace(['/', ':', ' ', '\0'], "_");
                        let fname = if stamp.is_empty() {
                            format!("interval_{:03}.jpg", n)
                        } else {
                            format!("interval_{:03}_{}.jpg", n, stamp)
                        };
                        let path = save_image(&out_dir, &fname, &data)?;
                        println!("saved {} ({} bytes)", path, data.len());
                        n += 1;
                    }
                    Err(e) => {
                        eprintln!("auto download failed: {e}");
                        break;
                    }
                },
                None => break,
            }
            if n > 500 {
                break;
            }
        }
        println!("Downloaded {} pending image(s)", n);
    }
    Ok(())
}

async fn cmd_camera_info(cli: &Cli) -> Result<()> {
    let mut pal = open_client(cli).await?;
    let info = pal.info.clone();
    println!(
        "Manufacturer : {}",
        info.manufacturer.as_deref().unwrap_or("?")
    );
    println!("Model        : {}", info.model.as_deref().unwrap_or("?"));
    println!("Serial       : {}", info.serial.as_deref().unwrap_or("?"));
    println!(
        "HW revision  : {}",
        info.hw_revision.as_deref().unwrap_or("?")
    );
    println!(
        "FW revision  : {}",
        info.fw_revision.as_deref().unwrap_or("?")
    );
    println!(
        "SW revision  : {}",
        info.sw_revision.as_deref().unwrap_or("?")
    );
    println!("Transport    : {}", pal.link_kind().label());
    if let Some(fw) = pal.fw_program_number {
        println!("FW program   : {}", fw);
    }
    if let Some(v) = &pal.version_info {
        println!("Support ver  : {}", format_version_info(v).join(", "));
    }
    match pal.battery_info().await {
        Ok(b) => println!(
            "Battery      : {} ({}%), chargerType={} chargerState={}",
            b.level_name(),
            b.capacity,
            b.charger_type,
            b.charger_state
        ),
        Err(e) => println!("Battery      : error {e}"),
    }
    match pal.camera_status().await {
        Ok(s) => println!(
            "Camera       : status={} autoTransferCount={} battery={} capacity={} error=0x{:08X} chargerState={}",
            s.status_name(),
            s.auto_image_transfer_count,
            s.battery_level_info & 7,
            s.battery_capacity,
            s.camera_error,
            s.charger_state
        ),
        Err(e) => println!("Camera       : error {e}"),
    }
    match pal.camera_history().await {
        Ok(n) => println!("Total shots  : {}", n),
        Err(e) => println!("Total shots  : error {e}"),
    }
    match pal.media_info().await {
        Ok(m) => println!(
            "Media        : active={} valid={} usb={}",
            m.active_name(),
            m.valid_name(),
            m.usb_name()
        ),
        Err(e) => println!("Media        : error {e}"),
    }
    if let Ok(r) = pal.sw_information().await {
        match parse_sw_information(&r.payload) {
            Ok(sw) => println!(
                "SW info      : leverDetected={} flags=0x{:02X} payload={}",
                sw.lever_detected,
                sw.raw_flags,
                hex::encode(&r.payload)
            ),
            Err(e) => println!(
                "SW info      : unparsed ({e}) payload={}",
                hex::encode(&r.payload)
            ),
        }
    }
    if let Ok((ai, tf, flash)) = pal.additional_camera_info_full().await {
        println!(
            "Additional info: batteryType={} colorVariation={} printerCpu={} transferFormat={:?} flash={:?}",
            ai.battery_type,
            ai.color_variation,
            ai.printer_cpu_type.name(),
            tf,
            flash
        );
    }
    Ok(())
}

async fn cmd_raw(cli: &Cli, mode: u8, typ: u8, payload: String) -> Result<()> {
    let payload = parse_hex_payload(&payload)?;
    let mut pal = open_client(cli).await?;
    println!("TX: {}", hex::encode(encode_request(mode, typ, &payload)));
    let resp = pal.request((mode, typ), &payload).await?;
    println!("RX: {}", hex::encode(&resp.raw));
    println!(
        "result=0x{:02X} ({}), payload={}",
        resp.result,
        resp.result_name(),
        hex::encode(&resp.payload)
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.clone() {
        Commands::PwCamHelper { name, media_name } => {
            pwcam::run_helper(&name, &media_name)?;
        }
        Commands::Tui => {
            let pal = open_client(&cli).await?;
            tui::run(pal).await?;
        }
        Commands::Connect => {
            let cli_ref = &cli;
            daemon::run_daemon(|| async move {
                let conn = connect_real(cli_ref).await?;
                Ok(conn)
            })
            .await?;
        }
        Commands::Scan { all, duration } => {
            transport::scan_devices(cli.transport.link(), Duration::from_secs(duration), all)
                .await?;
        }
        Commands::Pair { force } => {
            let adapter = open_adapter_named(cli.adapter.as_deref()).await?;
            let (addr, _kind, _name) =
                transport::resolve_target(&adapter, cli.address.as_deref(), cli.transport.link())
                    .await?;
            transport::pair_device(&adapter, addr, force).await?;
        }
        Commands::DeviceInfo => {
            let mut pal = open_client(&cli).await?;
            let info = pal.info.clone();
            println!("{:#?}", info);
            if let Some(fw) = pal.fw_program_number {
                println!("FW program number: {fw}");
            }
            if let Some(v) = &pal.version_info {
                println!("Support/version info:");
                for line in format_version_info(v) {
                    println!("  {line}");
                }
            }
            if let Ok(b) = pal.battery_info().await {
                println!("Battery: {} ({}%)", b.level_name(), b.capacity);
            }
            if let Ok(c) = pal.camera_status().await {
                println!(
                    "Camera: {} autoTransferCount={}",
                    c.status_name(),
                    c.auto_image_transfer_count
                );
            }
            if let Ok(m) = pal.media_info().await {
                println!(
                    "Media: active={} valid={} usb={}",
                    m.active_name(),
                    m.valid_name(),
                    m.usb_name()
                );
            }
            if let Some(img) = &pal.image_support {
                println!(
                    "Image support: {}",
                    format_support_info(0, &Ok(img.clone()))
                );
            }
            if let Some(id) = &pal.identify {
                println!("Identify: {}", format_identify(id).join(", "));
            }
            if let Ok(sw) = pal.sw_information_parsed().await {
                println!(
                    "SW info: leverDetected={} flags=0x{:02X}",
                    sw.lever_detected, sw.raw_flags
                );
            }
        }
        Commands::CameraInfo => cmd_camera_info(&cli).await?,
        Commands::LiveView {
            v4l2,
            pipewire,
            pipewire_name,
            file,
            stdout,
            duration,
            flash,
            format,
            film,
            effect,
        } => {
            cmd_live_view(
                &cli,
                v4l2,
                pipewire,
                pipewire_name,
                file,
                stdout,
                duration,
                flash,
                format,
                film,
                effect,
            )
            .await?;
        }
        Commands::Capture { output } => cmd_capture(&cli, output).await?,
        Commands::ImageManualInfo { media } => cmd_image_manual_info(&cli, media).await?,
        Commands::ImageManualTransfer {
            index,
            media,
            image_type,
            output,
        } => cmd_image_manual_transfer(&cli, index, media, image_type, output).await?,
        Commands::ImageAutoTransfer {
            output,
            all,
            out_dir,
        } => cmd_image_auto_transfer(&cli, output, all, out_dir).await?,
        Commands::ImageManualTransferAll {
            media,
            image_type,
            out_dir,
        } => cmd_image_manual_transfer_all(&cli, media, image_type, out_dir).await?,
        Commands::IntervalRecord {
            kind,
            duration,
            flash,
            format,
            exposure,
            shooting_time,
            voice,
            bgm,
            download,
            out_dir,
        } => {
            cmd_interval_record(
                &cli,
                kind,
                duration,
                flash,
                format,
                exposure,
                shooting_time,
                voice,
                bgm,
                download,
                out_dir,
            )
            .await?;
        }
        Commands::ParameterRead { param, factory } => {
            let id = parse_param(&param)?;
            let mut pal = open_client(&cli).await?;
            let p = pal
                .parameter_read_mode(id, if factory { 1 } else { 0 })
                .await?;
            println!(
                "param {} ({}{}) = {}  dt=[{}, {}, {}, {}]",
                id,
                param_name(id),
                if factory { ", factory" } else { "" },
                param_value_label(&p),
                p.dt0,
                p.dt1,
                p.dt2,
                p.dt3
            );
        }
        Commands::ParameterReadAll => {
            let mut pal = open_client(&cli).await?;
            let all = pal.parameter_read_all().await;
            for (id, res) in all {
                match res {
                    Ok(p) => println!(
                        "{:>2} {:<36} = {}",
                        id,
                        param_name(id),
                        param_value_label(&p)
                    ),
                    Err(e) => println!("{:>2} {:<36} : {}", id, param_name(id), e),
                }
            }
        }
        Commands::ParameterWrite {
            param,
            value,
            dt1,
            dt2,
            dt3,
        } => {
            let id = parse_param(&param)?;
            let parsed_value = if value.eq_ignore_ascii_case("auto") {
                0
            } else if value.eq_ignore_ascii_case("on") {
                1
            } else if value.eq_ignore_ascii_case("off") {
                2
            } else {
                parse_u8_auto(&value).map_err(anyhow::Error::msg)?
            };
            let mut pal = open_client(&cli).await?;
            let p = pal
                .parameter_write_raw(
                    id,
                    [
                        parsed_value,
                        dt1.unwrap_or(0),
                        dt2.unwrap_or(0),
                        dt3.unwrap_or(0),
                    ],
                )
                .await?;
            println!(
                "param {} ({}) set, camera reports {} dt=[{}, {}, {}, {}]",
                id,
                param_name(id),
                param_value_label(&p),
                p.dt0,
                p.dt1,
                p.dt2,
                p.dt3
            );
        }
        Commands::SupportFunctionInfo => {
            let mut pal = open_client(&cli).await?;
            for (t, res) in pal.support_function_info_all().await {
                println!("{}", format_support_info(t, &res));
            }
        }
        Commands::CameraSettingsGet { kind } => {
            let mut pal = open_client(&cli).await?;
            let settings = pal.camera_settings_get(kind).await?;
            for line in format_camera_settings(&settings) {
                println!("{line}");
            }
        }
        Commands::IdentifyInformation { info_type } => {
            let mut pal = open_client(&cli).await?;
            let info = pal.identify_information(info_type).await?;
            for line in format_identify(&info) {
                println!("{line}");
            }
        }
        Commands::EffectsGetAll { default } => {
            let mut pal = open_client_fi054(&cli, "effects-get-all").await?;
            let e = pal.current_effects_get_all(default).await?;
            println!("effects: {:?}", e);
        }
        Commands::EffectsSet { dst, src } => {
            let mut pal = open_client_fi054(&cli, "effects-set").await?;
            pal.current_effects_set(dst, src).await?;
            println!("copied effect slot {} -> {}", src, dst);
        }
        Commands::EffectsSetAll { effects } => {
            let mut vals = Vec::new();
            for e in effects {
                vals.push(parse_u8_auto(&e).map_err(anyhow::Error::msg)?);
            }
            let mut pal = open_client_fi054(&cli, "effects-set-all").await?;
            pal.current_effects_set_all(&vals).await?;
            println!("set {} effect slots", vals.len());
        }
        Commands::EffectsSetRemoteCapture { effect } => {
            let mut pal = open_client_fi054(&cli, "effects-set-remote-capture").await?;
            pal.effects_set_remote_capture(effect).await?;
            println!("remote-capture effect set to {}", effect);
        }
        Commands::EffectsInformation => {
            let mut pal = open_client_fi054(&cli, "effects-information").await?;
            let r = pal.effects_information_get().await?;
            println!("effects info payload: {}", hex::encode(&r.payload));
        }
        Commands::SetDateTime => {
            let mut pal = open_client(&cli).await?;
            let stamp = pal.time_setting_set().await?;
            println!("camera clock set: {}", stamp);
        }
        Commands::SoundPlayStatus => {
            let mut pal = open_client(&cli).await?;
            let r = pal.sound_play_status().await?;
            match parse_sound_status(&r.payload) {
                Ok(st) => println!(
                    "sound status: {} (code {}), category: {} (code {}), number: {}, reserved: {} [payload={}]",
                    st.status_name(),
                    st.status,
                    st.category_name(),
                    st.category,
                    st.number,
                    st.reserved,
                    hex::encode(&r.payload)
                ),
                Err(e) => println!(
                    "sound status payload (unparsed: {e}): {}",
                    hex::encode(&r.payload)
                ),
            }
        }
        Commands::SoundPlayStop => {
            let mut pal = open_client(&cli).await?;
            pal.sound_play_stop().await?;
            println!("sound playback stopped");
        }
        Commands::SoundPlayStart {
            category,
            number,
            repeat,
        } => {
            if category == 1 && !(1..=5).contains(&number) {
                bail!(
                    "voice shutter sound number must be 1..=5 (slot 0 does not exist; camera returns PARAMETER_ERROR)"
                );
            }
            if category == 2 && !(1..=6).contains(&number) {
                bail!(
                    "BGM sound number must be 1..=6 (slot 0 does not exist; camera returns PARAMETER_ERROR)"
                );
            }
            let mut pal = open_client(&cli).await?;
            pal.sound_play_start(category, number, repeat).await?;
            println!(
                "playing sound category={} number={} repeat={}",
                category, number, repeat
            );
        }
        Commands::SoundRegister {
            file,
            category,
            number,
        } => {
            let data = fs::read(&file).with_context(|| format!("read sound file {file}"))?;
            let mut pal = open_client(&cli).await?;
            pal.sound_register(category, number, &data).await?;
            println!(
                "uploaded {} bytes to category={} number={}",
                data.len(),
                category,
                number
            );
        }
        Commands::SoundDownloadCancel => {
            let mut pal = open_client(&cli).await?;
            pal.sound_download_cancel().await?;
            println!("sound download cancelled");
        }
        Commands::CameraCommand { command, params } => {
            if params.len() > 8 {
                bail!("at most 8 parameters are allowed");
            }
            let mut p = [0u8; 8];
            for (i, s) in params.iter().enumerate() {
                p[i] = parse_u8_auto(s).map_err(anyhow::Error::msg)?;
            }
            let mut pal = open_client(&cli).await?;
            let r = pal.execute_camera_command(command, p).await?;
            println!(
                "camera command 0x{:02X} ok, response payload={}",
                command,
                hex::encode(&r.payload)
            );
        }
        Commands::LedPattern {
            mode,
            time_ms,
            repeat,
            colors,
        } => {
            let mode_id = parse_led_mode(&mode)?;
            let mut parsed = Vec::with_capacity(colors.len());
            for c in &colors {
                parsed.push(parse_led_color(c)?);
            }
            let mut pal = open_client(&cli).await?;
            let sent = pal
                .camera_led_pattern_setting(mode_id, time_ms, repeat, &parsed)
                .await?;
            println!(
                "LED pattern sent: mode={} ({}) colours={} time={}ms repeat={} payload={}",
                mode_id,
                match mode_id {
                    0 => "normal",
                    1 => "on-print",
                    2 => "on-print-complete",
                    _ => "pattern-switch",
                },
                parsed.len(),
                time_ms,
                repeat,
                hex::encode(&sent)
            );
        }
        Commands::Raw { mode, typ, payload } => cmd_raw(&cli, mode, typ, payload).await?,
        Commands::AdditionalCameraInfo => {
            let mut pal = open_client(&cli).await?;
            let r = pal.additional_camera_info().await?;
            let info = parse_additional_camera_info(&r.payload)?;
            let tf = pal
                .parameter_read(param::TRANSFER_FORMAT)
                .await
                .ok()
                .map(|p| p.value());
            let flash = pal
                .parameter_read(param::FLASH_SETTING)
                .await
                .ok()
                .map(|p| p.value());
            for line in format_additional_info(&info, tf, flash, &r.payload) {
                println!("{line}");
            }
        }
        Commands::SwInformation => {
            let mut pal = open_client(&cli).await?;
            let r = pal.sw_information().await?;
            match parse_sw_information(&r.payload) {
                Ok(sw) => {
                    for line in format_sw_info(&sw, &r.payload) {
                        println!("{line}");
                    }
                }
                Err(e) => println!("sw info unparsed ({e}) payload={}", hex::encode(&r.payload)),
            }
        }
        Commands::ImageAutoUploadInfo { kind } => {
            let mut pal = open_client(&cli).await?;
            let info = pal.image_auto_upload_get_image_info(kind).await?;
            println!(
                "kind: {} (requested {}), imageNumber: '{}'",
                info.kind, kind, info.image_number
            );
        }
        Commands::CameraLog { clear } => {
            let mut pal = open_client(&cli).await?;
            let log = pal.camera_log(clear).await?;
            for line in format_camera_log(&log) {
                println!("{line}");
            }
            if clear {
                println!("Camera logs cleared.");
            }
        }
        Commands::UsbEnable { status } => {
            let mut pal = open_client(&cli).await?;
            pal.usb_enable(status).await?;
            println!("USB status set to {}", status);
        }
        Commands::ShutDown => {
            let mut pal = open_client(&cli).await?;
            pal.shutdown().await?;
            println!("shutdown request sent");
        }
    }
    Ok(())
}
