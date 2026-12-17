//! Instax Pal frame/message layer.
//!
//! Frame layout (big-endian):
//! Request : "Ab" (41 62) | len(u16 BE, total incl. cs) | mode | type | payload | cs
//! Response: "aB" (61 42) | len(u16 BE, total incl. cs) | mode | type | result | payload | cs
//! checksum = (255 - (sum(before cs) & 0xff)) & 0xff ; total frame sum & 0xff == 0xff

#![allow(dead_code)]

use anyhow::{Result, bail};

pub const SIGNATURE: [u8; 2] = *b"Ab";

// ---- SID constants (mode, type) ----
pub mod sid {
    pub const SUPPORT_FUNCTION_AND_VERSION_INFO: (u8, u8) = (0x00, 0x00);
    pub const DEVICE_INFO_SERVICE: (u8, u8) = (0x00, 0x01);
    pub const SUPPORT_FUNCTION_INFO: (u8, u8) = (0x00, 0x02);
    pub const IDENTIFY_INFORMATION: (u8, u8) = (0x00, 0x10);

    pub const SHUT_DOWN: (u8, u8) = (0x01, 0x00);
    pub const RESET: (u8, u8) = (0x01, 0x01);
    pub const AUTO_SLEEP_SETTINGS: (u8, u8) = (0x01, 0x02);
    pub const BLE_CONNECT: (u8, u8) = (0x01, 0x03);
    pub const USB_ENABLE: (u8, u8) = (0x01, 0x05);

    pub const PRINT_IMAGE_DOWNLOAD_START: (u8, u8) = (0x10, 0x00);
    pub const PRINT_IMAGE_DOWNLOAD_DATA: (u8, u8) = (0x10, 0x01);
    pub const PRINT_IMAGE_DOWNLOAD_END: (u8, u8) = (0x10, 0x02);
    pub const PRINT_IMAGE_DOWNLOAD_CANCEL: (u8, u8) = (0x10, 0x03);
    pub const PRINT_IMAGE: (u8, u8) = (0x10, 0x80);
    pub const REJECT_FILM_COVER: (u8, u8) = (0x10, 0x81);

    pub const FW_DOWNLOAD_START: (u8, u8) = (0x20, 0x00);
    pub const FW_DOWNLOAD_DATA: (u8, u8) = (0x20, 0x01);
    pub const FW_DOWNLOAD_END: (u8, u8) = (0x20, 0x02);
    pub const FW_UPGRADE_EXIT: (u8, u8) = (0x20, 0x03);
    pub const FW_PROGRAM_INFO: (u8, u8) = (0x20, 0x10);
    pub const FW_DATA_BACKUP: (u8, u8) = (0x20, 0x80);
    pub const FW_UPDATE_REQUEST: (u8, u8) = (0x20, 0x81);

    pub const XYZ_AXIS_INFO: (u8, u8) = (0x30, 0x00);
    pub const LED_PATTERN_SETTINGS: (u8, u8) = (0x30, 0x01);
    pub const AXIS_ACTION_SETTINGS: (u8, u8) = (0x30, 0x02);
    pub const LED_PATTERN_SETTINGS_DOUBLE: (u8, u8) = (0x30, 0x03);
    pub const POWER_ONOFF_LED_SETTING: (u8, u8) = (0x30, 0x04);
    /// App `AR_LED_VIBRARTION_SETTING`; unsupported on FI026 firmware.
    pub const AR_LED_VIBRATION_SETTING: (u8, u8) = (0x30, 0x06);
    /// Extra printer-originals subtype implemented by FI026 firmware (`Printer_Originals` 0x05).
    pub const PRINTER_ORIGINALS_LEGACY_SETTING: (u8, u8) = (0x30, 0x05);
    pub const FUNCTION_BUTTON_SETTING: (u8, u8) = (0x30, 0x08);
    pub const ADDITIONAL_PRINTER_INFO: (u8, u8) = (0x30, 0x10);
    pub const PRINTER_HEAD_LIGHT_CORRECT_INFO: (u8, u8) = (0x30, 0x80);
    pub const PRINTER_HEAD_LIGHT_CORRECT_SETTINGS: (u8, u8) = (0x30, 0x81);

    pub const CAMERA_SETTINGS: (u8, u8) = (0x80, 0x00);
    pub const CAMERA_SETTINGS_GET: (u8, u8) = (0x80, 0x01);
    pub const ADDITIONAL_CAMERA_INFO: (u8, u8) = (0x80, 0x10);
    pub const PARAMETER_RW: (u8, u8) = (0x80, 0x11);
    pub const TIME_SETTING: (u8, u8) = (0x80, 0x12);
    pub const SW_INFORMATION: (u8, u8) = (0x80, 0x13);
    /// Undocumented FI026 RGB LED pattern command (`Camera_Setting` 0x14).
    /// Uses the app ColorSettingsRequest layout (normally sent to LED_PATTERN_SETTINGS 0x30 0x01).
    pub const CAMERA_LED_PATTERN_SETTING: (u8, u8) = (0x80, 0x14);

    pub const URL_UPLOAD_INFO: (u8, u8) = (0x81, 0x00);
    pub const URL_PICTURE_UPLOAD_START: (u8, u8) = (0x81, 0x01);
    pub const URL_PICTURE_UPLOAD: (u8, u8) = (0x81, 0x02);
    pub const URL_PICTURE_UPLOAD_END: (u8, u8) = (0x81, 0x03);
    pub const URL_AUDIO_UPLOAD_START: (u8, u8) = (0x81, 0x04);
    pub const URL_AUDIO_UPLOAD: (u8, u8) = (0x81, 0x05);
    pub const URL_AUDIO_UPLOAD_END: (u8, u8) = (0x81, 0x06);
    pub const URL_UPLOAD_ADDRESS: (u8, u8) = (0x81, 0x07);
    pub const URL_UPLOAD_DATA_COMPLETE: (u8, u8) = (0x81, 0x08);

    pub const LIVE_VIEW_START: (u8, u8) = (0x82, 0x00);
    pub const LIVE_VIEW_RECEIVE: (u8, u8) = (0x82, 0x01);
    pub const LIVE_VIEW_STOP: (u8, u8) = (0x82, 0x02);
    pub const LIVE_VIEW_TAKE_PICTURE: (u8, u8) = (0x82, 0x10);
    pub const POST_VIEW_UPLOAD_START: (u8, u8) = (0x82, 0x20);
    pub const POST_VIEW_UPLOAD: (u8, u8) = (0x82, 0x21);
    pub const POST_VIEW_UPLOAD_END: (u8, u8) = (0x82, 0x22);
    pub const POST_VIEW_PRINT: (u8, u8) = (0x82, 0x30);

    pub const FRAME_PICTURE_DOWNLOAD_START: (u8, u8) = (0x83, 0x00);
    pub const FRAME_PICTURE_DOWNLOAD: (u8, u8) = (0x83, 0x01);
    pub const FRAME_PICTURE_DOWNLOAD_END: (u8, u8) = (0x83, 0x02);
    pub const FRAME_PICTURE_NAME_SETTING: (u8, u8) = (0x83, 0x03);
    pub const FRAME_PICTURE_NAME_GET: (u8, u8) = (0x83, 0x04);

    pub const CAMERA_LOG_SUBTOTAL_START: (u8, u8) = (0x84, 0x00);
    pub const CAMERA_LOG_SUBTOTAL_DATA: (u8, u8) = (0x84, 0x01);
    pub const CAMERA_LOG_SUBTOTAL_CLEAR: (u8, u8) = (0x84, 0x02);
    pub const CAMERA_LOG_DATE_START: (u8, u8) = (0x84, 0x03);
    pub const CAMERA_LOG_DATE_DATA: (u8, u8) = (0x84, 0x04);
    pub const CAMERA_LOG_DATE_CLEAR: (u8, u8) = (0x84, 0x05);
    pub const CAMERA_LOG_FILTER_START: (u8, u8) = (0x84, 0x06);
    pub const CAMERA_LOG_FILTER_DATA: (u8, u8) = (0x84, 0x07);
    pub const CAMERA_LOG_FILTER_CLEAR: (u8, u8) = (0x84, 0x08);
    pub const CAMERA_LOG_RECORD_DATE_START: (u8, u8) = (0x84, 0x09);
    pub const CAMERA_LOG_RECORD_DATE_DATA: (u8, u8) = (0x84, 0x0a);
    pub const CAMERA_LOG_RECORD_DATE_CLEAR: (u8, u8) = (0x84, 0x0b);

    pub const CHECK_CAMERA_STATUS: (u8, u8) = (0x85, 0x00);
    pub const EXECUTE_CAMERA_COMMAND: (u8, u8) = (0x85, 0x01);

    pub const SOUND_PLAY_STATUS: (u8, u8) = (0x86, 0x00);
    pub const SOUND_DOWNLOAD_START: (u8, u8) = (0x86, 0x01);
    pub const SOUND_DOWNLOAD: (u8, u8) = (0x86, 0x02);
    pub const SOUND_DOWNLOAD_END: (u8, u8) = (0x86, 0x03);
    pub const SOUND_DOWNLOAD_CANCEL: (u8, u8) = (0x86, 0x04);
    pub const SOUND_PLAY_START: (u8, u8) = (0x86, 0x05);
    pub const SOUND_PLAY_STOP: (u8, u8) = (0x86, 0x06);

    pub const IMAGE_MANUAL_UPLOAD_INFO: (u8, u8) = (0x87, 0x00);
    pub const IMAGE_MANUAL_UPLOAD_START: (u8, u8) = (0x87, 0x01);
    pub const IMAGE_MANUAL_UPLOAD_DATA: (u8, u8) = (0x87, 0x02);
    pub const IMAGE_MANUAL_UPLOAD_END: (u8, u8) = (0x87, 0x03);
    pub const IMAGE_MANUAL_UPLOAD_CANCEL: (u8, u8) = (0x87, 0x04);

    pub const IMAGE_AUTO_UPLOAD_INFO: (u8, u8) = (0x88, 0x00);
    pub const IMAGE_AUTO_UPLOAD_START: (u8, u8) = (0x88, 0x01);
    pub const IMAGE_AUTO_UPLOAD_DATA: (u8, u8) = (0x88, 0x02);
    pub const IMAGE_AUTO_UPLOAD_END: (u8, u8) = (0x88, 0x03);
    pub const IMAGE_AUTO_UPLOAD_CANCEL: (u8, u8) = (0x88, 0x04);
    pub const IMAGE_AUTO_UPLOAD_COMPLETE: (u8, u8) = (0x88, 0x05);
    pub const IMAGE_AUTO_UPLOAD_GET_IMAGE_INFO: (u8, u8) = (0x88, 0x06);

    pub const INTERVEL_RECORD_STATUS: (u8, u8) = (0x89, 0x00);
    pub const INTERVEL_RECORD_START: (u8, u8) = (0x89, 0x01);
    pub const INTERVEL_RECORD_STOP: (u8, u8) = (0x89, 0x02);

    pub const CURRENT_EFFECTS_GET_ALL: (u8, u8) = (0x8d, 0x00);
    pub const CURRENT_EFFECTS_SET: (u8, u8) = (0x8d, 0x01);
    pub const CURRENT_EFFECTS_SET_ALL: (u8, u8) = (0x8d, 0x02);
    pub const EFFECTS_SET_REMOTE_CAPTURE: (u8, u8) = (0x8d, 0x07);
    pub const INFORMATION_GET: (u8, u8) = (0x8d, 0x80);
}

// ---- Parameter IDs (PARAMETER_RW type byte) ----
pub mod param {
    pub const AUTO_POWER_OFF: u8 = 0;
    pub const LED_AT_START_UP: u8 = 1;
    pub const AUTOMATIC_PICTURE_DELETION: u8 = 2;
    pub const VOLUME_SETTING: u8 = 3;
    pub const POWER_ON_SOUND_TYPE: u8 = 4;
    pub const VOICE_SHUTTER_SOUND_TYPE: u8 = 5;
    pub const BGM_SOUND_TYPE: u8 = 6;
    pub const DATE_PRINT_SETTING: u8 = 7;
    pub const DATE_PRINT_ORDER_SETTING: u8 = 8;
    pub const THREED_LUT_PRINT_SETTING: u8 = 9;
    pub const TRANSFER_FORMAT: u8 = 10;
    pub const FLASH_SETTING: u8 = 11;
    pub const EXPOSURE_SETTING: u8 = 12;
    pub const LONG_INTERVAL_SHOOT_TIME: u8 = 14;
    pub const SHORT_INTERVAL_SHOOT_TIME: u8 = 16;
    pub const VOICE_LANGUAGE_SETTINGS: u8 = 17;
    pub const DELETE_ORIGINAL_IMAGE_AFTER_TRANSFER: u8 = 18;
    pub const FILM_FORMAT: u8 = 28;
    pub const GIF_SHOT_NUMBER: u8 = 29;
    pub const STILL_GIF_SWITCH: u8 = 30;
}

#[derive(Debug, Clone)]
pub struct Response {
    pub mode: u8,
    pub typ: u8,
    pub result: u8,
    pub payload: Vec<u8>,
    pub raw: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        self.result == 0
    }
    pub fn result_name(&self) -> &'static str {
        result_name(self.result)
    }
    pub fn require_ok(&self, what: &str) -> Result<&Self> {
        if self.result != 0 {
            bail!(
                "{} failed: result=0x{:02X} ({}) payload={}",
                what,
                self.result,
                self.result_name(),
                hex::encode(&self.payload)
            );
        }
        Ok(self)
    }
}

pub fn result_name(code: u8) -> &'static str {
    match code {
        0x00 => "OK",
        0x01 => "PRINTER_BUSY",
        0x02 => "CAMERA_BUSY",
        0x7f => "PENDING_RESPONSE",
        0x80 => "SID_NOT_SUPPORTED",
        0x81 => "PARAMETER_ERROR",
        0x82 => "SEQUENCE_ERROR",
        0x83 => "OTHER_USED_ERROR",
        0x84 => "SECURITY_CODE_ERROR",
        0x85 => "TIME_OUT_ERROR",
        0x90 => "LOW_POWER_ERROR",
        0x91 => "BATTERY_NO_MOUNT_ERROR",
        0x92 => "BATTERY_OVERHEAT_ERROR",
        0x93 => "BATTERY_CHARGE_FAULT_ERROR",
        0xa0 => "FIRMWARE_NO_UPDATE_DATA_ERROR",
        0xa1 => "FIRMWARE_UPDATE_DATA_ERROR",
        0xa2 => "FIRMWARE_UPDATE_DATA_FAILURE_ERROR",
        0xa3 => "FIRMWARE_UPDATE_SDCARD_ERROR",
        0xb0 => "CAMERA_COVER_OPEN_ERROR",
        0xb1 => "CAMERA_NO_FILM_ERROR",
        0xb2 => "CAMERA_NO_PAPER_ERROR",
        0xb3 => "CAMERA_IMAGE_ERROR",
        0xb4 => "CAMERA_JAMMED_ERROR",
        0xb5 => "CAMERA_PRINT_FAULT_ERROR",
        0xc0 => "MEMORY_FULL_ERROR",
        0xc1 => "POST_VIEW_PRINT_ERROR",
        0xc2 => "NOW_PRINTING_ERROR",
        0xf0 => "SW_ABNORMALITY_ERROR",
        0xf1 => "HW_ABNORMALITY_ERROR",
        0xf2 => "MECHA_ABNORMALITY_ERROR",
        0xff => "EMPTY_RESPONSE",
        _ => "UNKNOWN",
    }
}

pub fn encode_request(mode: u8, typ: u8, payload: &[u8]) -> Vec<u8> {
    let len = 7 + payload.len();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&SIGNATURE);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    out.push(mode);
    out.push(typ);
    out.extend_from_slice(payload);
    let sum: u8 = out.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    let cs = 255u8.wrapping_sub(sum);
    out.push(cs);
    out
}

pub fn decode_response(raw: &[u8]) -> Result<Response> {
    // Edge case observed on FI026: unsupported selector values can produce a malformed
    // 7-byte frame with length field 0 and no result byte: "aB 00 00 mode type checksum".
    if raw.len() == 7 && raw[0..2] == [0x61, 0x42] && raw[2] == 0 && raw[3] == 0 {
        let sum = raw.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        if sum != 0xFF {
            bail!("bad checksum (sum=0x{:02X}, expected 0xFF)", sum);
        }
        return Ok(Response {
            mode: raw[4],
            typ: raw[5],
            result: 0xff,
            payload: Vec::new(),
            raw: raw.to_vec(),
        });
    }
    if raw.len() < 8 {
        bail!("response too short: {} bytes", raw.len());
    }
    // Requests use "Ab" (41 62); responses from the camera use "aB" (61 42).
    if !(raw[0..2] == SIGNATURE || raw[0..2] == [0x61, 0x42]) {
        bail!("bad signature: {:02X} {:02X}", raw[0], raw[1]);
    }
    let length = u16::from_be_bytes([raw[2], raw[3]]) as usize;
    if length != raw.len() {
        bail!("bad length: header says {} but got {}", length, raw.len());
    }
    let sum = raw.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    if sum != 0xFF {
        bail!("bad checksum (sum=0x{:02X}, expected 0xFF)", sum);
    }
    let mode = raw[4];
    let typ = raw[5];
    let result = raw[6];
    let payload = raw[7..raw.len() - 1].to_vec();
    Ok(Response {
        mode,
        typ,
        result,
        payload,
        raw: raw.to_vec(),
    })
}

pub fn u16_at(p: &[u8], off: usize) -> Result<u16> {
    if off + 2 > p.len() {
        bail!("payload too short for u16 at {}", off);
    }
    Ok(u16::from_be_bytes([p[off], p[off + 1]]))
}
pub fn i16_at(p: &[u8], off: usize) -> Result<i16> {
    Ok(u16_at(p, off)? as i16)
}
pub fn u32_at(p: &[u8], off: usize) -> Result<u32> {
    if off + 4 > p.len() {
        bail!("payload too short for u32 at {}", off);
    }
    Ok(u32::from_be_bytes([
        p[off],
        p[off + 1],
        p[off + 2],
        p[off + 3],
    ]))
}

// ---- Parsed response structs ----

#[derive(Debug, Default, Clone)]
pub struct DeviceInfo {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub hw_revision: Option<String>,
    pub fw_revision: Option<String>,
    pub sw_revision: Option<String>,
}

impl DeviceInfo {
    pub fn update_from_payload(&mut self, p: &[u8]) -> Result<u8> {
        if p.len() < 2 {
            bail!("device info payload too short: {}", hex::encode(p));
        }
        let info_type = p[0];
        let n = p[1] as usize;
        if p.len() < 2 + n {
            bail!("device info length {} exceeds payload", n);
        }
        let value = String::from_utf8_lossy(&p[2..2 + n]).to_string();
        match info_type {
            0 => self.manufacturer = Some(value),
            1 => self.model = Some(value),
            2 => self.serial = Some(value),
            3 => self.hw_revision = Some(value),
            4 => self.fw_revision = Some(value),
            5 => self.sw_revision = Some(value),
            _ => {}
        }
        Ok(info_type)
    }
}

#[derive(Debug, Clone, Default)]
pub struct BatteryInfo {
    pub level_info: u8,
    pub capacity: u8,
    pub charger_type: u8,
    pub charger_state: u8,
}
impl BatteryInfo {
    pub fn good(&self) -> bool {
        matches!(self.level_info & 7, 1 | 2 | 3)
    }
    pub fn level_name(&self) -> &'static str {
        match self.level_info & 7 {
            0 => "empty/unknown",
            1 => "low",
            2 => "medium",
            3 => "full",
            _ => "?",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CameraStatus {
    pub battery_level_info: u8,
    pub battery_capacity: u8,
    pub auto_image_transfer_count: u8,
    pub charger_state: u8,
    pub camera_error: u32,
    pub camera_status: u8,
}
impl CameraStatus {
    pub fn status_name(&self) -> &'static str {
        match self.camera_status {
            0 => "IDLE",
            1 => "PROCESSING",
            2 => "ERROR",
            _ => "UNKNOWN",
        }
    }
}

#[derive(Debug, Clone)]
pub enum SupportInfo {
    Battery(BatteryInfo),
    CameraStatus(CameraStatus),
    CameraHistory(u32),
    ImageSupport {
        width: u16,
        height: u16,
        pic_type: u8,
        pic_option: u8,
        pic_option2: Option<u8>,
        size: u32,
    },
    PrinterFunction {
        film_data: u8,
        status_data: u8,
        result_data: u8,
        print_wait_time: u8,
        error_data: u32,
    },
    PrinterHistory {
        total_print_num: u32,
        total_eject_fc_num: u32,
    },
    Other {
        type_id: u8,
        payload: Vec<u8>,
    },
}

pub fn parse_support_info(payload: &[u8]) -> Result<SupportInfo> {
    if payload.is_empty() {
        bail!("empty support info payload");
    }
    let t = payload[0];
    match t {
        1 => {
            if payload.len() < 5 {
                bail!("battery info payload too short");
            }
            Ok(SupportInfo::Battery(BatteryInfo {
                level_info: payload[1],
                capacity: payload[2],
                charger_type: payload[3],
                charger_state: payload[4],
            }))
        }
        4 => {
            if payload.len() < 10 {
                bail!("camera status payload too short: {}", payload.len());
            }
            Ok(SupportInfo::CameraStatus(CameraStatus {
                battery_level_info: payload[1],
                battery_capacity: payload[2],
                auto_image_transfer_count: payload[3],
                charger_state: payload[4],
                camera_error: u32_at(payload, 5)?,
                camera_status: payload[9],
            }))
        }
        5 => {
            if payload.len() < 5 {
                bail!("camera history payload too short");
            }
            Ok(SupportInfo::CameraHistory(u32_at(payload, 1)?))
        }
        0 => {
            if payload.len() < 11 {
                bail!("image support payload too short: {} bytes", payload.len());
            }
            Ok(SupportInfo::ImageSupport {
                width: u16_at(payload, 1)?,
                height: u16_at(payload, 3)?,
                pic_type: payload[5],
                pic_option: payload[6],
                size: u32_at(payload, 7)?,
                pic_option2: payload.get(11).copied(),
            })
        }
        2 => {
            if payload.len() < 9 {
                bail!("printer function payload too short");
            }
            Ok(SupportInfo::PrinterFunction {
                film_data: payload[1],
                status_data: payload[2],
                result_data: payload[3],
                print_wait_time: payload[4],
                error_data: u32_at(payload, 5)?,
            })
        }
        3 => {
            if payload.len() < 9 {
                bail!("print history payload too short");
            }
            Ok(SupportInfo::PrinterHistory {
                total_print_num: u32_at(payload, 1)?,
                total_eject_fc_num: u32_at(payload, 5)?,
            })
        }
        _ => Ok(SupportInfo::Other {
            type_id: t,
            payload: payload.to_vec(),
        }),
    }
}

#[derive(Debug, Clone)]
pub struct MediaInfo {
    pub type_id: u8,
    pub active_media: u8,
    pub valid_media: u8,
    pub usb_valid: u8,
}
impl MediaInfo {
    pub fn active_name(&self) -> &'static str {
        match self.active_media {
            0 => "SD",
            1 => "BUILT_IN",
            _ => "UNDEFINED",
        }
    }
    pub fn valid_name(&self) -> &'static str {
        match self.valid_media {
            3 => "SD_CARD",
            2 => "INTERNAL_STORAGE",
            _ => "UNDEFINED",
        }
    }
    pub fn usb_name(&self) -> &'static str {
        match self.usb_valid {
            1 => "ENABLED",
            0 => "DISABLED",
            _ => "UNKNOWN",
        }
    }
}
pub fn parse_media_info(payload: &[u8]) -> Result<MediaInfo> {
    if payload.len() < 4 {
        bail!("media info payload too short: {}", hex::encode(payload));
    }
    Ok(MediaInfo {
        type_id: payload[0],
        active_media: payload[1],
        valid_media: payload[2],
        usb_valid: payload[3],
    })
}

#[derive(Debug, Clone)]
pub struct ParamValue {
    pub type_id: u8,
    pub dt0: u8,
    pub dt1: u8,
    pub dt2: u8,
    pub dt3: u8,
}
impl ParamValue {
    pub fn value(&self) -> u8 {
        self.dt0
    }
}
pub fn parse_param_response(payload: &[u8]) -> Result<ParamValue> {
    if payload.len() < 5 {
        bail!("param response too short: {}", hex::encode(payload));
    }
    Ok(ParamValue {
        type_id: payload[0],
        dt0: payload[1],
        dt1: payload[2],
        dt2: payload[3],
        dt3: payload[4],
    })
}

/// Build the RGB LED pattern payload used by 0x80 0x14 on FI026.
///
/// Layout matches the Android app's `ColorSettingsRequest`:
/// `[patternMode, colorCount, time/10ms, repeat, BGR24 colour(s)...]`.
/// `colors_rgb` is provided as `(r, g, b)` triples and converted to the camera's BGR order.
pub fn build_led_pattern_payload(
    pattern_mode: u8,
    time_ms: u16,
    repeat: u8,
    colors_rgb: &[(u8, u8, u8)],
) -> Result<Vec<u8>> {
    if pattern_mode > 3 {
        bail!(
            "LED pattern mode must be 0..=3 (0 normal, 1 on-print, 2 on-print-complete, 3 pattern-switch)"
        );
    }
    if colors_rgb.len() > 100 {
        bail!(
            "at most 100 LED colours are supported (got {})",
            colors_rgb.len()
        );
    }
    if !(10..=1000).contains(&time_ms) {
        bail!("LED frame time must be 10..=1000 ms (got {})", time_ms);
    }
    let time10 = (time_ms / 10) as u8;
    let mut payload = Vec::with_capacity(4 + colors_rgb.len() * 3);
    payload.push(pattern_mode);
    payload.push(colors_rgb.len() as u8);
    payload.push(time10);
    payload.push(repeat);
    for &(r, g, b) in colors_rgb {
        // Android ColorSettingsRequest writes low, middle, high bytes => B, G, R.
        payload.push(b);
        payload.push(g);
        payload.push(r);
    }
    Ok(payload)
}

#[derive(Debug, Clone)]
pub struct LiveViewChunk {
    pub transfer_type: u8,
    pub frame_type: u8,
    pub data: Vec<u8>,
}
impl LiveViewChunk {
    pub fn is_frame_end(&self) -> bool {
        self.transfer_type == 1
    }
}
pub fn parse_live_view_chunk(payload: &[u8]) -> Result<LiveViewChunk> {
    if payload.len() < 4 {
        bail!("live view payload too short: {}", hex::encode(payload));
    }
    let transfer_type = payload[0];
    let frame_type = payload[1];
    let data_len = u16_at(payload, 2)? as usize;
    if payload.len() < 4 + data_len {
        bail!(
            "live view data truncated: declared {} got {}",
            data_len,
            payload.len() - 4
        );
    }
    Ok(LiveViewChunk {
        transfer_type,
        frame_type,
        data: payload[4..4 + data_len].to_vec(),
    })
}

#[derive(Debug, Clone)]
pub struct ImageStart {
    pub picture_size: u32,
    pub frame_size: u32,
    pub date_stamp: String,
    pub extra: Vec<u8>,
    /// Model-specific metadata present in auto-transfer start responses.
    pub auto_meta: Option<AutoTransferMeta>,
}
pub fn parse_image_start(payload: &[u8]) -> Result<ImageStart> {
    if payload.len() < 22 {
        bail!("image start payload too short: {}", hex::encode(payload));
    }
    let date = String::from_utf8_lossy(&payload[8..22]).to_string();
    Ok(ImageStart {
        picture_size: u32_at(payload, 0)?,
        frame_size: u32_at(payload, 4)?,
        date_stamp: date,
        extra: payload[22..].to_vec(),
        auto_meta: None,
    })
}

/// Model-specific extra fields appended to IMAGE_AUTO_UPLOAD_START responses.
/// Mirrors `AutoImageTransferStartResponseBo26` / `AutoImageTransferStartResponseBo54`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoTransferMeta {
    Bo26 {
        shooting_mode: u8,
        shooting_event_type: u8,
        group_shots: u8,
        image_group_id: i16,
    },
    Bo54 {
        reserved: u8,
        record_event: u8,
        total_shots: u8,
        image_group_id: i16,
        effects_no: u8,
        film_format: u8,
        shot_number: u8,
    },
}

impl AutoTransferMeta {
    pub fn shooting_mode_name(v: u8) -> &'static str {
        match v {
            0 => "NO_INTERVEL",
            1 => "INTERVEL",
            _ => "OTHER",
        }
    }
    pub fn shooting_event_type_name(v: u8) -> &'static str {
        match v {
            0 => "BUTTON",
            1 => "APP_REMOTE_SHUTTER",
            2 => "AUTO_TIME_INTERVEL",
            3 => "AUTO_FACE_DETECT",
            _ => "OTHER",
        }
    }
    pub fn record_event_name(v: u8) -> &'static str {
        match v {
            0 => "STILL",
            1 => "GIF",
            _ => "OTHER",
        }
    }
    pub fn film_format_name(v: u8) -> &'static str {
        match v {
            0 => "MINI",
            1 => "SQ",
            2 => "WIDE",
            _ => "NONE",
        }
    }
    pub fn describe(&self) -> String {
        match self {
            AutoTransferMeta::Bo26 {
                shooting_mode,
                shooting_event_type,
                group_shots,
                image_group_id,
            } => format!(
                "model=Bo26 shootingMode={}({}) shootingEventType={}({}) groupShots={} imageGroupId={}",
                Self::shooting_mode_name(*shooting_mode),
                shooting_mode,
                Self::shooting_event_type_name(*shooting_event_type),
                shooting_event_type,
                group_shots,
                image_group_id
            ),
            AutoTransferMeta::Bo54 {
                reserved,
                record_event,
                total_shots,
                image_group_id,
                effects_no,
                film_format,
                shot_number,
            } => format!(
                "model=Bo54 reserved=0x{:02X} recordEvent={}({}) totalShots={} imageGroupId={} effectsNo={} filmFormat={}({}) shotNumber={}",
                reserved,
                Self::record_event_name(*record_event),
                record_event,
                total_shots,
                image_group_id,
                effects_no,
                Self::film_format_name(*film_format),
                film_format,
                shot_number
            ),
        }
    }
}

/// Parse IMAGE_AUTO_UPLOAD_START response with model-specific trailing metadata.
pub fn parse_auto_image_start(payload: &[u8], is_bo54: bool) -> Result<ImageStart> {
    let mut start = parse_image_start(payload)?;
    let extra = &payload[22..];
    if is_bo54 {
        if extra.len() < 8 {
            bail!(
                "Bo54 auto-image start metadata too short: need 8 bytes, got {}",
                extra.len()
            );
        }
        let meta = AutoTransferMeta::Bo54 {
            reserved: extra[0],
            record_event: extra[1],
            total_shots: extra[2],
            image_group_id: i16::from_be_bytes([extra[3], extra[4]]),
            effects_no: extra[5],
            film_format: extra[6],
            shot_number: extra[7],
        };
        start.auto_meta = Some(meta);
    } else {
        if extra.len() < 5 {
            bail!(
                "Bo26 auto-image start metadata too short: need 5 bytes, got {}",
                extra.len()
            );
        }
        let meta = AutoTransferMeta::Bo26 {
            shooting_mode: extra[0],
            shooting_event_type: extra[1],
            group_shots: extra[2],
            image_group_id: i16::from_be_bytes([extra[3], extra[4]]),
        };
        start.auto_meta = Some(meta);
    }
    Ok(start)
}

#[derive(Debug, Clone)]
pub struct PostViewStart {
    pub picture_type: u8,
    pub picture_size: u32,
    pub frame_size: u32,
}
pub fn parse_post_view_start(payload: &[u8]) -> Result<PostViewStart> {
    if payload.len() < 9 {
        bail!(
            "post view start payload too short: {}",
            hex::encode(payload)
        );
    }
    Ok(PostViewStart {
        picture_type: payload[0],
        picture_size: u32_at(payload, 1)?,
        frame_size: u32_at(payload, 5)?,
    })
}

pub fn parse_image_data(payload: &[u8]) -> Result<(u32, &[u8])> {
    if payload.len() < 4 {
        bail!("image data payload too short: {}", hex::encode(payload));
    }
    Ok((u32_at(payload, 0)?, &payload[4..]))
}

#[derive(Debug, Clone)]
pub struct IntervalStatus {
    pub status: u8,
    pub interval_type: u8,
    pub interval_length: u8,
    pub shot: i16,
    pub elapsed_time: i16,
}
pub fn parse_interval_status(payload: &[u8]) -> Result<IntervalStatus> {
    if payload.len() < 8 {
        bail!(
            "interval status payload too short: {}",
            hex::encode(payload)
        );
    }
    Ok(IntervalStatus {
        status: payload[0],
        interval_type: payload[1],
        interval_length: payload[3],
        shot: i16_at(payload, 4)?,
        elapsed_time: i16_at(payload, 6)?,
    })
}

#[derive(Debug, Clone)]
pub struct SoundStatus {
    pub status: u8,
    pub category: u8,
    pub number: u8,
    pub reserved: u8,
}
impl SoundStatus {
    pub fn status_name(&self) -> &'static str {
        match self.status {
            0 => "ACCEPTABLE",
            1 => "NOT_ACCEPTABLE",
            2 => "PROCESSING",
            _ => "UNKNOWN",
        }
    }
    pub fn category_name(&self) -> &'static str {
        match self.category {
            0 => "STARTUP_SOUND",
            1 => "VOICE_SHUTTER",
            2 => "BACKGROUND_MUSIC",
            3 => "RECORD_UPPER_LIMIT_WARNING",
            255 => "OTHER",
            _ => "UNKNOWN",
        }
    }
}
pub fn parse_sound_status(payload: &[u8]) -> Result<SoundStatus> {
    if payload.len() < 4 {
        bail!("sound status payload too short: {}", hex::encode(payload));
    }
    Ok(SoundStatus {
        status: payload[0],
        category: payload[1],
        number: payload[2],
        reserved: payload[3],
    })
}

pub fn parse_effects_get_all(payload: &[u8]) -> Result<[u8; 6]> {
    if payload.len() < 6 {
        bail!("effects payload too short");
    }
    Ok([
        payload[0], payload[1], payload[2], payload[3], payload[4], payload[5],
    ])
}

// ---- Parameter value decoding (matches app enum parsers) ----

pub fn param_value_label(p: &ParamValue) -> String {
    let d = [p.dt0, p.dt1, p.dt2, p.dt3];
    match p.type_id {
        0 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "OFF",
                1 => "TWO_MINUTES",
                2 => "FIVE_MINUTES",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        1 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "GRADIENT",
                1 => "WARM",
                2 => "COLD",
                3 => "WHITE",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        2 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "INVALID",
                1 => "EFFECTIVENESS",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        3 => format!(
            "operation={} shutter={} startup={} reproduction={} (raw {:?})",
            sound_level_name(p.dt0),
            sound_level_name(p.dt1),
            sound_level_name(p.dt2),
            p.dt3,
            d
        ),
        4 => format!(
            "{} ({})",
            match p.dt0 {
                1 => "SOUND_1",
                2 => "SOUND_2",
                3 => "SOUND_3",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        5 => format!(
            "{} ({})",
            if p.dt0 == 0 {
                "OFF"
            } else if p.dt0 == 255 {
                "RANDOM"
            } else {
                "VOICE_SHUTTER"
            },
            p.dt0
        ),
        6 => format!(
            "{} ({})",
            if p.dt0 == 0 {
                "BGM_OFF".to_string()
            } else if p.dt0 <= 6 {
                format!("BGM_{}", p.dt0)
            } else {
                "UNKNOWN".into()
            },
            p.dt0
        ),
        7 => format!("{} ({})", if p.dt0 == 1 { "ON" } else { "OFF" }, p.dt0),
        8 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "YYYYMMDD",
                1 => "DDMMYYYY",
                2 => "MMDDYYYY",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        9 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "THREED_LUT_OFF",
                1 => "THREED_LUT_ON",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        10 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "MINI_VERTICAL",
                1 => "MINI_HORIZONTAL",
                2 => "SQUARE",
                3 => "WIDE",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        11 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "AUTO",
                1 => "ON",
                2 => "OFF",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        12 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "ZERO",
                1 => "+1/3",
                2 => "+2/3",
                3 => "+1",
                4 => "+1 1/3",
                5 => "+1 2/3",
                6 => "+2",
                129 => "-1/3",
                130 => "-2/3",
                131 => "-1",
                132 => "-1 1/3",
                133 => "-1 2/3",
                134 => "-2",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        14 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "MIN_15",
                1 => "MIN_30",
                2 => "MIN_45",
                3 => "MIN_60",
                255 => "OTHER",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        16 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "SEC_6",
                1 => "SEC_15",
                2 => "SEC_30",
                3 => "SEC_60",
                255 => "OTHER",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        17 => format!(
            "{} ({}) profile={}",
            match p.dt0 {
                0 => "ENGLISH",
                1 => "JAPANESE",
                2 => "FRENCH",
                3 => "GERMAN",
                4 => "SPANISH",
                5 => "PORTUGUESE",
                6 => "SIMPLIFIED_CHINESE",
                7 => "TRADITIONAL_CHINESE",
                8 => "KOREAN",
                _ => "UNKNOWN",
            },
            p.dt0,
            p.dt1
        ),
        18 => format!(
            "{} ({})",
            if p.dt0 == 1 {
                "ON"
            } else if p.dt0 == 0 {
                "OFF"
            } else {
                "UNKNOWN"
            },
            p.dt0
        ),
        28 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "MINI",
                1 => "SQ",
                2 => "WIDE",
                255 => "NONE",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        29 => format!("{}", p.dt0),
        30 => format!(
            "{} ({})",
            match p.dt0 {
                0 => "STILL_MODE",
                1 => "GIF_MODE",
                _ => "UNKNOWN",
            },
            p.dt0
        ),
        _ => format!("value={} dt={:?}", p.dt0, d),
    }
}

fn sound_level_name(v: u8) -> String {
    match v {
        1..=3 => format!("LEVEL_{v}({v})"),
        _ => format!("UNKNOWN({v})"),
    }
}

/// Read order used by the Android app's `ParameterReadCommandTask` for Bo26 / Bo54.
pub fn read_all_param_ids(is_bo54: bool) -> Vec<u8> {
    if is_bo54 {
        // Android app's Bo54 sequence (Pal 2 UI has a reduced parameter set).
        vec![
            param::AUTO_POWER_OFF,
            param::DATE_PRINT_SETTING,
            param::DATE_PRINT_ORDER_SETTING,
            param::FLASH_SETTING,
            param::EXPOSURE_SETTING,
            param::DELETE_ORIGINAL_IMAGE_AFTER_TRANSFER,
            param::FILM_FORMAT,
            param::GIF_SHOT_NUMBER,
            param::STILL_GIF_SWITCH,
        ]
    } else {
        vec![
            param::AUTO_POWER_OFF,
            param::LED_AT_START_UP,
            param::AUTOMATIC_PICTURE_DELETION,
            param::VOLUME_SETTING,
            param::POWER_ON_SOUND_TYPE,
            param::VOICE_SHUTTER_SOUND_TYPE,
            param::BGM_SOUND_TYPE,
            param::DATE_PRINT_SETTING,
            param::DATE_PRINT_ORDER_SETTING,
            param::THREED_LUT_PRINT_SETTING,
            param::TRANSFER_FORMAT,
            param::FLASH_SETTING,
            param::EXPOSURE_SETTING,
            param::LONG_INTERVAL_SHOOT_TIME,
            param::SHORT_INTERVAL_SHOOT_TIME,
            param::VOICE_LANGUAGE_SETTINGS,
            param::DELETE_ORIGINAL_IMAGE_AFTER_TRANSFER,
        ]
    }
}

// ---- Additional response parsers ----

#[derive(Debug, Clone, Default)]
pub struct SupportVersionInfo {
    pub support_function_info: u8,
    pub device_info_version: u8,
    pub support_img_info_version: u8,
    pub battery_info_version: u8,
    pub printer_func_info_version: u8,
    pub printer_history_info_version: u8,
    pub camera_func_info_version: u8,
    pub camera_history_info_version: u8,
}
pub fn parse_support_version(payload: &[u8]) -> Result<SupportVersionInfo> {
    if payload.len() < 8 {
        bail!("support/version payload too short: {} bytes", payload.len());
    }
    Ok(SupportVersionInfo {
        support_function_info: payload[0],
        device_info_version: payload[1],
        support_img_info_version: payload[2],
        battery_info_version: payload[3],
        printer_func_info_version: payload[4],
        printer_history_info_version: payload[5],
        camera_func_info_version: payload[6],
        camera_history_info_version: payload[7],
    })
}

pub fn parse_fw_program_number(payload: &[u8]) -> Result<i16> {
    if payload.len() < 2 {
        bail!("FW program info payload too short: {} bytes", payload.len());
    }
    Ok(i16::from_be_bytes([payload[0], payload[1]]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrinterCpuType {
    StMicro,
    Renesas,
    ICatchK33,
    Unknown,
}
impl PrinterCpuType {
    pub fn from_byte(b: u8) -> Self {
        match b {
            0 => Self::StMicro,
            1 => Self::Renesas,
            2 => Self::ICatchK33,
            _ => Self::Unknown,
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Self::StMicro => "ST_MICRO",
            Self::Renesas => "RENESAS",
            Self::ICatchK33 => "iCATCH_K33",
            Self::Unknown => "UNKNOWN",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AdditionalCameraInfo {
    pub reserved: u8,
    pub battery_type: u8,
    pub color_variation: u8,
    pub printer_cpu_type: PrinterCpuType,
    pub raw_cpu_byte: u8,
}
pub fn parse_additional_camera_info(payload: &[u8]) -> Result<AdditionalCameraInfo> {
    if payload.len() < 4 {
        bail!(
            "additional camera info payload too short: {}",
            hex::encode(payload)
        );
    }
    Ok(AdditionalCameraInfo {
        reserved: payload[0],
        battery_type: payload[1],
        color_variation: payload[2],
        printer_cpu_type: PrinterCpuType::from_byte(payload[3]),
        raw_cpu_byte: payload[3],
    })
}

#[derive(Debug, Clone)]
pub struct SwInformation {
    pub lever_detected: bool,
    pub raw_flags: u8,
    pub payload: Vec<u8>,
}
pub fn parse_sw_information(payload: &[u8]) -> Result<SwInformation> {
    if payload.len() < 4 {
        bail!("sw information payload too short: {}", hex::encode(payload));
    }
    Ok(SwInformation {
        lever_detected: payload[0] & 8 != 0,
        raw_flags: payload[0],
        payload: payload.to_vec(),
    })
}

#[derive(Debug, Clone)]
pub struct AutoImageInfo {
    pub kind: u8,
    pub image_number: String,
}
pub fn parse_auto_image_info(payload: &[u8]) -> Result<AutoImageInfo> {
    if payload.len() < 8 {
        bail!(
            "auto image info payload too short: {}",
            hex::encode(payload)
        );
    }
    Ok(AutoImageInfo {
        kind: payload[0],
        image_number: String::from_utf8_lossy(&payload[1..8]).to_string(),
    })
}

#[derive(Debug, Clone)]
pub struct IdentifyInfo {
    pub info_type: u8,
    pub value: String,
    pub raw_value: Vec<u8>,
}
pub fn parse_identify_information(payload: &[u8]) -> Result<IdentifyInfo> {
    if payload.len() < 2 {
        bail!(
            "identify information payload too short: {}",
            hex::encode(payload)
        );
    }
    let info_type = payload[0];
    let n = payload[1] as usize;
    if payload.len() < 2 + n {
        bail!("identify information length {} exceeds payload", n);
    }
    let raw_value = payload[2..2 + n].to_vec();
    Ok(IdentifyInfo {
        info_type,
        value: String::from_utf8_lossy(&raw_value).to_string(),
        raw_value,
    })
}
impl IdentifyInfo {
    pub fn type_name(&self) -> &'static str {
        match self.info_type {
            0 => "SERIAL_NO_OR_SSID",
            1 => "LIGHT_PEN_S_OR_N",
            2 => "BRIGHTNESS_DATA",
            3 => "BT_ADDRESS_OR_MAC_ADDRESS",
            _ => "UNKNOWN",
        }
    }
}

#[derive(Debug, Clone)]
pub enum CameraSettingsGet {
    FavoriteExperienceEvenOnce(bool),
    Favorites([u8; 6]),
    Media(MediaInfo),
    Other { type_id: u8, payload: Vec<u8> },
}
pub fn parse_camera_settings_get(payload: &[u8]) -> Result<CameraSettingsGet> {
    if payload.is_empty() {
        bail!("camera settings payload empty");
    }
    match payload[0] {
        0 => {
            if payload.len() < 2 {
                bail!("favorite-experience payload too short");
            }
            Ok(CameraSettingsGet::FavoriteExperienceEvenOnce(
                payload[1] != 0,
            ))
        }
        1 => {
            if payload.len() < 7 {
                bail!("favorite-settings payload too short");
            }
            Ok(CameraSettingsGet::Favorites([
                payload[1], payload[2], payload[3], payload[4], payload[5], payload[6],
            ]))
        }
        2 => Ok(CameraSettingsGet::Media(parse_media_info(payload)?)),
        t => Ok(CameraSettingsGet::Other {
            type_id: t,
            payload: payload.to_vec(),
        }),
    }
}

// ---- Camera device logs (0x84 xx) ----

#[derive(Debug, Clone, Default)]
pub struct SubTotalLog {
    pub card_version_up_times: u32,
    pub app_version_up_times: u32,
    // Bo54-only fields
    pub sd_card_record_times: u32,
    pub internal_media_record_times: u32,
    pub high_image_record_times: u32,
    pub low_image_record_times: u32,
    pub through_mode_record_times: u32,
    pub jacket_mode_record_times: u32,
    pub transfer_lever_operate_times: u32,
    pub print_lever_operate_times: u32,
}
pub fn parse_subtotal_log(data: &[u8], is_bo54: bool) -> Result<SubTotalLog> {
    let mut out = SubTotalLog::default();
    if is_bo54 {
        if data.len() < 20 {
            bail!("subtotal log (Bo54) too short: {} bytes", data.len());
        }
        let u = |o: usize| u16_at(data, o).unwrap_or(0) as u32;
        out.card_version_up_times = u(0);
        out.app_version_up_times = u(2);
        out.sd_card_record_times = u(4);
        out.internal_media_record_times = u(6);
        out.high_image_record_times = u(8);
        out.low_image_record_times = u(10);
        out.through_mode_record_times = u(12);
        out.jacket_mode_record_times = u(14);
        out.transfer_lever_operate_times = u(16);
        out.print_lever_operate_times = u(18);
    } else {
        if data.len() < 8 {
            bail!("subtotal log (Bo26) too short: {} bytes", data.len());
        }
        out.card_version_up_times = u32_at(data, 0)?;
        out.app_version_up_times = u32_at(data, 4)?;
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct DateLogRecording {
    pub date_stamp: String,
    // Bo26 fields (u32)
    pub manual_single_record_times: u32,
    pub manual_continuous_record_times: u32,
    pub mini_printer_button_record_times: u32,
    pub sq_printer_button_record_times: u32,
    pub wide_printer_button_record_times: u32,
    pub remote_record_times: u32,
    pub automatic_short_interval_record_times: u32,
    pub automatic_long_interval_record_times: u32,
    pub manual_continuous_execute_times: u32,
    pub automatic_short_interval_execute_times: u32,
    pub automatic_long_interval_execute_times: u32,
    // Bo54 fields
    pub remote_continuous_record_times: u32,
    pub remote_continuous_execute_times: u32,
}
pub fn parse_date_log_recording(data: &[u8], is_bo54: bool) -> Result<Vec<DateLogRecording>> {
    let rec_size = if is_bo54 { 20 } else { 52 };
    if data.len() % rec_size != 0 {
        // Android app simply ignores trailing partial record, keep same behavior.
    }
    let mut out = Vec::new();
    for chunk in data.chunks_exact(rec_size) {
        let mut r = DateLogRecording {
            date_stamp: String::from_utf8_lossy(&chunk[0..8])
                .trim_end_matches('\0')
                .to_string(),
            ..Default::default()
        };
        if is_bo54 {
            let u = |o: usize| u16_at(chunk, o).unwrap_or(0) as u32;
            r.manual_single_record_times = u(8);
            r.manual_continuous_record_times = u(10);
            r.manual_continuous_execute_times = u(12);
            r.remote_record_times = u(14);
            r.remote_continuous_record_times = u(16);
            r.remote_continuous_execute_times = u(18);
        } else {
            let u = |o: usize| u32_at(chunk, o).unwrap_or(0);
            r.manual_single_record_times = u(8);
            r.manual_continuous_record_times = u(12);
            r.mini_printer_button_record_times = u(16);
            r.sq_printer_button_record_times = u(20);
            r.wide_printer_button_record_times = u(24);
            r.remote_record_times = u(28);
            r.automatic_short_interval_record_times = u(32);
            r.automatic_long_interval_record_times = u(36);
            r.manual_continuous_execute_times = u(40);
            r.automatic_short_interval_execute_times = u(44);
            r.automatic_long_interval_execute_times = u(48);
        }
        out.push(r);
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct DateLogPrinting {
    pub date_stamp: String,
    // Bo26 fields
    pub print_attempt_times: u32,
    pub mini_print_ok_times: u32,
    pub sq_print_ok_times: u32,
    pub wide_print_ok_times: u32,
    pub threed_lut_print_ok_times: u32,
    // Bo54 field
    pub connected_printer_ok_times: u32,
}
pub fn parse_date_log_printing(data: &[u8], is_bo54: bool) -> Result<Vec<DateLogPrinting>> {
    let rec_size = if is_bo54 { 20 } else { 28 };
    let mut out = Vec::new();
    for chunk in data.chunks_exact(rec_size) {
        let mut r = DateLogPrinting {
            date_stamp: String::from_utf8_lossy(&chunk[0..8])
                .trim_end_matches('\0')
                .to_string(),
            ..Default::default()
        };
        if is_bo54 {
            let u = |o: usize| u16_at(chunk, o).unwrap_or(0) as u32;
            r.connected_printer_ok_times = u(8);
            r.print_attempt_times = u(10);
            r.mini_print_ok_times = u(12);
            r.sq_print_ok_times = u(14);
            r.wide_print_ok_times = u(16);
            r.threed_lut_print_ok_times = u(18);
        } else {
            let u = |o: usize| u32_at(chunk, o).unwrap_or(0);
            r.print_attempt_times = u(8);
            r.mini_print_ok_times = u(12);
            r.sq_print_ok_times = u(16);
            r.wide_print_ok_times = u(20);
            r.threed_lut_print_ok_times = u(24);
        }
        out.push(r);
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct CameraLog {
    pub subtotal: SubTotalLog,
    pub recordings: Vec<DateLogRecording>,
    pub printings: Vec<DateLogPrinting>,
    pub is_bo54: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_request_frames() {
        assert_eq!(
            hex::encode(encode_request(0x82, 0x10, &[0])),
            "41620008821000c2"
        );
        assert_eq!(
            hex::encode(encode_request(0x82, 0x00, &[0])),
            "41620008820000d2"
        );
        assert_eq!(
            hex::encode(encode_request(0x82, 0x01, &[])),
            "416200078201d2"
        );
        assert_eq!(
            hex::encode(encode_request(0x87, 0x00, &[0])),
            "41620008870000cd"
        );
        assert_eq!(
            hex::encode(encode_request(0x87, 0x01, &[0, 1, 0, 0, 0, 0])),
            "4162000d8701000100000000c6"
        );
        assert_eq!(
            hex::encode(encode_request(0x87, 0x03, &[])),
            "416200078703cb"
        );
        assert_eq!(
            hex::encode(encode_request(0x88, 0x02, &0u32.to_be_bytes())),
            "4162000b880200000000c7"
        );
    }

    #[test]
    fn build_led_pattern_payload_bgr() {
        let red = build_led_pattern_payload(0, 1000, 255, &[(255, 0, 0)]).unwrap();
        assert_eq!(hex::encode(&red), "000164ff0000ff");
        let cyan = build_led_pattern_payload(0, 1000, 255, &[(0, 255, 255)]).unwrap();
        assert_eq!(hex::encode(&cyan), "000164ffffff00");
        let rgb = build_led_pattern_payload(0, 100, 1, &[(0, 255, 0), (0, 0, 255)]).unwrap();
        assert_eq!(hex::encode(&rgb), "00020a0100ff00ff0000");
        assert!(build_led_pattern_payload(4, 1000, 1, &[(255, 0, 0)]).is_err());
        assert!(build_led_pattern_payload(0, 5, 1, &[(255, 0, 0)]).is_err());
        assert!(build_led_pattern_payload(0, 1010, 1, &[(255, 0, 0)]).is_err());
        assert!(build_led_pattern_payload(0, 1000, 1, &vec![(1, 2, 3); 101]).is_err());
    }

    #[test]
    fn decode_empty_length_zero_response() {
        // aB 00 00 80 01 db -> malformed 7-byte response from unsupported selector
        let raw = hex::decode("614200008001db").unwrap();
        let r = decode_response(&raw).unwrap();
        assert_eq!((r.mode, r.typ, r.result), (0x80, 0x01, 0xff));
        assert_eq!(r.result_name(), "EMPTY_RESPONSE");
        assert!(!r.ok());
        assert!(r.payload.is_empty());
    }

    #[test]
    fn decode_ok_response() {
        let raw = hex::decode("41620008821000c2").unwrap();
        let r = decode_response(&raw).unwrap();
        assert_eq!((r.mode, r.typ, r.result), (0x82, 0x10, 0));
        assert!(r.payload.is_empty());
    }

    #[test]
    fn parse_live_view_and_image_data() {
        let p = [0u8, 0, 0, 3, 0xaa, 0xbb, 0xcc];
        let c = parse_live_view_chunk(&p).unwrap();
        assert_eq!(c.transfer_type, 0);
        assert_eq!(c.data, vec![0xaa, 0xbb, 0xcc]);
        let p2 = [1u8, 0, 0, 0];
        assert!(parse_live_view_chunk(&p2).unwrap().is_frame_end());

        let p3 = [0u8, 0, 0, 7, 1, 2, 3];
        let (seq, data) = parse_image_data(&p3).unwrap();
        assert_eq!(seq, 7);
        assert_eq!(data, &[1, 2, 3]);
    }

    #[test]
    fn parse_new_response_payloads() {
        let v = parse_support_version(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]).unwrap();
        assert_eq!(v.camera_history_info_version, 8);
        assert_eq!(parse_fw_program_number(&[0x01, 0x02]).unwrap(), 0x0102);

        let a = parse_additional_camera_info(&[0x99, 2, 3, 1]).unwrap();
        assert_eq!(a.reserved, 0x99);
        assert_eq!(a.battery_type, 2);
        assert_eq!(a.color_variation, 3);
        assert_eq!(a.printer_cpu_type, PrinterCpuType::Renesas);

        let sw = parse_sw_information(&[0x08, 0, 0, 0]).unwrap();
        assert!(sw.lever_detected);
        assert!(
            !parse_sw_information(&[0x07, 0, 0, 0])
                .unwrap()
                .lever_detected
        );

        let ai = parse_auto_image_info(b"\x01ABCDEFG").unwrap();
        assert_eq!(ai.kind, 1);
        assert_eq!(ai.image_number, "ABCDEFG");

        let id = parse_identify_information(&[1, 4, b'A', b'B', b'C', b'D']).unwrap();
        assert_eq!(id.type_name(), "LIGHT_PEN_S_OR_N");
        assert_eq!(id.value, "ABCD");

        let cs = parse_camera_settings_get(&[0, 1]).unwrap();
        assert!(matches!(
            cs,
            CameraSettingsGet::FavoriteExperienceEvenOnce(true)
        ));
        let cs2 = parse_camera_settings_get(&[1, 2, 3, 4, 5, 6, 7]).unwrap();
        assert!(matches!(
            cs2,
            CameraSettingsGet::Favorites([2, 3, 4, 5, 6, 7])
        ));
    }

    #[test]
    fn parse_parameter_labels_and_read_order() {
        let p = ParamValue {
            type_id: param::FLASH_SETTING,
            dt0: 1,
            dt1: 0,
            dt2: 0,
            dt3: 0,
        };
        assert_eq!(param_value_label(&p), "ON (1)");
        let vol = ParamValue {
            type_id: param::VOLUME_SETTING,
            dt0: 1,
            dt1: 2,
            dt2: 3,
            dt3: 7,
        };
        assert!(param_value_label(&vol).contains("reproduction=7"));
        let ids = read_all_param_ids(false);
        assert_eq!(
            ids.last().copied(),
            Some(param::DELETE_ORIGINAL_IMAGE_AFTER_TRANSFER)
        );
        assert_eq!(ids.len(), 17);
        let ids54 = read_all_param_ids(true);
        assert_eq!(ids54, vec![0, 7, 8, 11, 12, 18, 28, 29, 30]);
    }

    #[test]
    fn parse_camera_logs() {
        let mut sub = Vec::new();
        sub.extend_from_slice(&11u32.to_be_bytes());
        sub.extend_from_slice(&22u32.to_be_bytes());
        let s = parse_subtotal_log(&sub, false).unwrap();
        assert_eq!((s.card_version_up_times, s.app_version_up_times), (11, 22));

        let mut rec = vec![0u8; 52];
        rec[..8].copy_from_slice(b"20260101");
        rec[8..12].copy_from_slice(&5u32.to_be_bytes());
        rec[48..52].copy_from_slice(&9u32.to_be_bytes());
        let recs = parse_date_log_recording(&rec, false).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].date_stamp, "20260101");
        assert_eq!(recs[0].manual_single_record_times, 5);
        assert_eq!(recs[0].automatic_long_interval_execute_times, 9);

        let mut pr = vec![0u8; 28];
        pr[..8].copy_from_slice(b"20260102");
        pr[8..12].copy_from_slice(&7u32.to_be_bytes());
        let prs = parse_date_log_printing(&pr, false).unwrap();
        assert_eq!(prs[0].print_attempt_times, 7);

        // Bo54 record sizes (20 bytes recording, 20 bytes printing)
        let rec54 = vec![0u8; 40];
        assert_eq!(parse_date_log_recording(&rec54, true).unwrap().len(), 2);
        assert_eq!(parse_date_log_printing(&rec54, true).unwrap().len(), 2);
    }

    #[test]
    fn parse_auto_image_start_model_metadata() {
        let mut base = Vec::new();
        base.extend_from_slice(&1234u32.to_be_bytes());
        base.extend_from_slice(&512u32.to_be_bytes());
        base.extend_from_slice(b"20260101120000");

        // Bo26 (Pal 1): 1+1+1+2 bytes
        let mut bo26 = base.clone();
        bo26.extend_from_slice(&[1, 1, 3, 0x12, 0x34]);
        let s = parse_auto_image_start(&bo26, false).unwrap();
        assert_eq!(
            s.auto_meta,
            Some(AutoTransferMeta::Bo26 {
                shooting_mode: 1,
                shooting_event_type: 1,
                group_shots: 3,
                image_group_id: 0x1234,
            })
        );
        let d = s.auto_meta.as_ref().unwrap().describe();
        assert!(d.contains("model=Bo26"));
        assert!(d.contains("shootingMode=INTERVEL(1)"));
        assert!(d.contains("shootingEventType=APP_REMOTE_SHUTTER(1)"));
        assert!(d.contains("groupShots=3"));
        assert!(d.contains("imageGroupId=4660"));

        // Bo54 (Pal 2): 1+1+1+2+1+1+1 bytes
        let mut bo54 = base.clone();
        bo54.extend_from_slice(&[0xaa, 1, 2, 0xff, 0xfe, 4, 2, 5]);
        let s = parse_auto_image_start(&bo54, true).unwrap();
        assert_eq!(
            s.auto_meta,
            Some(AutoTransferMeta::Bo54 {
                reserved: 0xaa,
                record_event: 1,
                total_shots: 2,
                image_group_id: -2,
                effects_no: 4,
                film_format: 2,
                shot_number: 5,
            })
        );
        let d = s.auto_meta.as_ref().unwrap().describe();
        assert!(d.contains("model=Bo54"));
        assert!(d.contains("recordEvent=GIF(1)"));
        assert!(d.contains("totalShots=2"));
        assert!(d.contains("imageGroupId=-2"));
        assert!(d.contains("effectsNo=4"));
        assert!(d.contains("filmFormat=WIDE(2)"));
        assert!(d.contains("shotNumber=5"));

        // Truncated model metadata is rejected.
        assert!(parse_auto_image_start(&base, false).is_err());
        assert!(parse_auto_image_start(&base, true).is_err());
        let mut short54 = base.clone();
        short54.extend_from_slice(&[0u8; 7]);
        assert!(parse_auto_image_start(&short54, true).is_err());
        // Manual start parser still has no model metadata.
        assert!(parse_image_start(&base).unwrap().auto_meta.is_none());
    }

    #[test]
    fn parse_manual_start() {
        let mut p = Vec::new();
        p.extend_from_slice(&1234u32.to_be_bytes());
        p.extend_from_slice(&512u32.to_be_bytes());
        p.extend_from_slice(b"20260101120000");
        let s = parse_image_start(&p).unwrap();
        assert_eq!(s.picture_size, 1234);
        assert_eq!(s.frame_size, 512);
        assert_eq!(s.date_stamp, "20260101120000");
    }
}
