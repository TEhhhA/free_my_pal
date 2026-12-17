//! High-level Instax Pal client implementing the protocol flows.

use crate::protocol::*;
use crate::transport::{Connection, LinkKind};
use anyhow::{Context, Result, bail};
use chrono::Local;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::time::sleep;

static QUIET: AtomicBool = AtomicBool::new(false);
static PROGRESS_CB: Mutex<Option<Box<dyn Fn(&str, u64) + Send>>> = Mutex::new(None);

/// Suppress direct console output from protocol operations (used by the TUI).
pub fn set_quiet(quiet: bool) {
    QUIET.store(quiet, Ordering::Relaxed);
}
pub fn is_quiet() -> bool {
    QUIET.load(Ordering::Relaxed)
}
/// Install a progress callback (label, percent) for TUI or other frontends.
pub fn set_progress_callback(cb: Option<Box<dyn Fn(&str, u64) + Send>>) {
    if let Ok(mut slot) = PROGRESS_CB.lock() {
        *slot = cb;
    }
}
fn log(msg: impl AsRef<str>) {
    if !is_quiet() {
        println!("{}", msg.as_ref());
    }
}
fn warn(msg: impl AsRef<str>) {
    if !is_quiet() {
        eprintln!("{}", msg.as_ref());
    }
}
fn report_progress(label: &str, done: u64, total: u64, last_pct: &mut u64) {
    let pct = if total == 0 { 100 } else { done * 100 / total };
    if pct >= *last_pct + 10 || pct == 100 {
        *last_pct = pct;
        if let Ok(slot) = PROGRESS_CB.lock() {
            if let Some(cb) = slot.as_ref() {
                cb(label, pct);
                return;
            }
        }
        if !is_quiet() {
            eprintln!("  {}%", pct);
        }
    }
}

pub const MODEL_PAL2: &str = "FI054";

pub struct InstaxPal {
    pub conn: Connection,
    pub info: DeviceInfo,
    pub version_info: Option<SupportVersionInfo>,
    pub fw_program_number: Option<i16>,
    pub image_support: Option<SupportInfo>,
    pub identify: Option<IdentifyInfo>,
}

impl InstaxPal {
    pub fn new(conn: Connection) -> Self {
        Self {
            conn,
            info: DeviceInfo::default(),
            version_info: None,
            fw_program_number: None,
            image_support: None,
            identify: None,
        }
    }

    pub fn link_kind(&self) -> LinkKind {
        self.conn.kind
    }
    pub fn model(&self) -> Option<&str> {
        self.info.model.as_deref()
    }
    pub fn is_bo54(&self) -> bool {
        match self.model() {
            Some(m) => m == MODEL_PAL2,
            None => self.conn.kind == LinkKind::Ble,
        }
    }

    pub async fn request(&mut self, sid: (u8, u8), payload: &[u8]) -> Result<Response> {
        let frame = encode_request(sid.0, sid.1, payload);
        self.conn.send_frame(&frame).await?;
        let raw = self.conn.recv_frame().await?;
        let resp = decode_response(&raw)?;
        Ok(resp)
    }

    pub async fn request_ok(
        &mut self,
        sid: (u8, u8),
        payload: &[u8],
        what: &str,
    ) -> Result<Response> {
        let resp = self.request(sid, payload).await?;
        if !resp.ok() {
            bail!(
                "{} failed: result=0x{:02X} ({}) payload={}",
                what,
                resp.result,
                resp.result_name(),
                hex::encode(&resp.payload)
            );
        }
        Ok(resp)
    }

    pub async fn request_busy_retry(
        &mut self,
        sid: (u8, u8),
        payload: &[u8],
        what: &str,
        retries: u32,
        delay_ms: u64,
    ) -> Result<Response> {
        let mut last = None;
        for attempt in 0..=retries {
            let resp = self.request(sid, payload).await?;
            if resp.result == 0x02 && attempt < retries {
                last = Some(resp);
                sleep(Duration::from_millis(delay_ms)).await;
                continue;
            }
            resp.require_ok(what)?;
            return Ok(resp);
        }
        let resp = last.unwrap();
        resp.require_ok(what)?;
        unreachable!()
    }

    pub async fn init(&mut self) -> Result<DeviceInfo> {
        // Version / support info handshake
        let version = self
            .request_ok(
                sid::SUPPORT_FUNCTION_AND_VERSION_INFO,
                &[],
                "version handshake",
            )
            .await?;
        self.version_info = parse_support_version(&version.payload).ok();
        // Device info: manufacturer, model, serial, hw, fw, sw
        for t in 0u8..=5u8 {
            let resp = self
                .request_ok(sid::DEVICE_INFO_SERVICE, &[t], "device info query")
                .await?;
            self.info.update_from_payload(&resp.payload)?;
        }
        // Image support info (SUPPORT_FUNCTION_INFO type 0), as in InstaxInfoTask.
        match self
            .request_ok(sid::SUPPORT_FUNCTION_INFO, &[0], "image support info")
            .await
        {
            Ok(r) => self.image_support = parse_support_info(&r.payload).ok(),
            Err(e) => warn(format!("warning: IMAGE_SUPPORT_INFO failed: {e}")),
        }
        // FW program info (both Pal and Pal 2 support it)
        match self.request(sid::FW_PROGRAM_INFO, &[]).await {
            Ok(r) if r.ok() => {
                self.fw_program_number = parse_fw_program_number(&r.payload).ok();
            }
            Ok(r) => warn(format!(
                "warning: FW_PROGRAM_INFO returned 0x{:02X} ({})",
                r.result,
                r.result_name()
            )),
            Err(e) => warn(format!("warning: FW_PROGRAM_INFO failed: {e}")),
        }
        // Identify information (printer head type on models with a printer; still queried by the app).
        match self.request(sid::IDENTIFY_INFORMATION, &[1]).await {
            Ok(r) if r.ok() => self.identify = parse_identify_information(&r.payload).ok(),
            _ => {}
        }
        Ok(self.info.clone())
    }

    pub async fn battery_info(&mut self) -> Result<BatteryInfo> {
        let resp = self
            .request_ok(sid::SUPPORT_FUNCTION_INFO, &[1], "battery info")
            .await?;
        match parse_support_info(&resp.payload)? {
            SupportInfo::Battery(b) => Ok(b),
            other => bail!("unexpected battery response: {other:?}"),
        }
    }

    pub async fn camera_status(&mut self) -> Result<CameraStatus> {
        let resp = self
            .request_ok(sid::SUPPORT_FUNCTION_INFO, &[4], "camera status")
            .await?;
        match parse_support_info(&resp.payload)? {
            SupportInfo::CameraStatus(s) => Ok(s),
            other => bail!("unexpected camera status response: {other:?}"),
        }
    }

    pub async fn camera_history(&mut self) -> Result<u32> {
        let resp = self
            .request_ok(sid::SUPPORT_FUNCTION_INFO, &[5], "camera history")
            .await?;
        match parse_support_info(&resp.payload)? {
            SupportInfo::CameraHistory(n) => Ok(n),
            other => bail!("unexpected camera history response: {other:?}"),
        }
    }

    pub async fn media_info(&mut self) -> Result<MediaInfo> {
        let resp = self
            .request_ok(sid::CAMERA_SETTINGS_GET, &[2], "media info")
            .await?;
        parse_media_info(&resp.payload)
    }

    pub async fn time_setting_set(&mut self) -> Result<String> {
        let now = Local::now();
        let stamp = now.format("%Y%m%d%H%M%S").to_string();
        let mut payload = vec![2u8];
        payload.extend_from_slice(stamp.as_bytes());
        let resp = self
            .request_ok(sid::TIME_SETTING, &payload, "set date/time")
            .await?;
        if resp.payload.len() >= 14 {
            Ok(String::from_utf8_lossy(&resp.payload[..14]).to_string())
        } else {
            Ok(stamp)
        }
    }

    // ---- PARAMETER_RW ----
    pub async fn parameter_read(&mut self, type_id: u8) -> Result<ParamValue> {
        self.parameter_read_mode(type_id, 0).await
    }

    /// mode 0 = GET_CURRENT_SETTING, 1 = GET_FACTORY_SETTING.
    pub async fn parameter_read_mode(&mut self, type_id: u8, mode: u8) -> Result<ParamValue> {
        let resp = self
            .request_ok(
                sid::PARAMETER_RW,
                &[type_id, mode, 0, 0, 0, 0],
                "get parameter",
            )
            .await?;
        parse_param_response(&resp.payload)
    }

    pub async fn parameter_write(&mut self, type_id: u8, value: u8) -> Result<ParamValue> {
        self.parameter_write_raw(type_id, [value, 0, 0, 0]).await
    }

    /// Write all four data bytes (some parameters such as VOLUME_SETTING and
    /// VOICE_LANGUAGE_SETTINGS use dt0..dt3).
    pub async fn parameter_write_raw(&mut self, type_id: u8, dt: [u8; 4]) -> Result<ParamValue> {
        let resp = self
            .request_ok(
                sid::PARAMETER_RW,
                &[type_id, 2, dt[0], dt[1], dt[2], dt[3]],
                "set parameter",
            )
            .await?;
        parse_param_response(&resp.payload)
    }

    /// App `executeReadParamCommand`: sequentially read all parameters in the model's order.
    /// Individual unsupported parameters are returned as errors, not aborted.
    pub async fn parameter_read_all(&mut self) -> Vec<(u8, Result<ParamValue>)> {
        let ids = read_all_param_ids(self.is_bo54());
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let r = self.parameter_read(id).await;
            out.push((id, r));
        }
        out
    }

    // ---- Effects ----
    pub async fn current_effects_get_all(&mut self, default: bool) -> Result<[u8; 6]> {
        let resp = self
            .request_ok(
                sid::CURRENT_EFFECTS_GET_ALL,
                &[if default { 1 } else { 0 }],
                "get effects",
            )
            .await?;
        parse_effects_get_all(&resp.payload)
    }

    pub async fn current_effects_set(&mut self, dst: u8, src: u8) -> Result<()> {
        self.request_ok(sid::CURRENT_EFFECTS_SET, &[dst, src], "set current effect")
            .await?;
        Ok(())
    }

    pub async fn current_effects_set_all(&mut self, effects: &[u8]) -> Result<()> {
        self.request_ok(
            sid::CURRENT_EFFECTS_SET_ALL,
            effects,
            "set all current effects",
        )
        .await?;
        Ok(())
    }

    pub async fn effects_information_get(&mut self) -> Result<Response> {
        self.request_ok(sid::INFORMATION_GET, &[], "get effects information")
            .await
    }

    pub async fn effects_set_remote_capture(&mut self, effect: u8) -> Result<()> {
        self.request_ok(
            sid::EFFECTS_SET_REMOTE_CAPTURE,
            &[effect],
            "set remote-capture effect",
        )
        .await?;
        Ok(())
    }

    /// Undocumented FI026 RGB LED pattern command (0x80 0x14).
    /// Accepts RGB triples and sends the app's ColorSettingsRequest layout in BGR order.
    pub async fn camera_led_pattern_setting(
        &mut self,
        pattern_mode: u8,
        time_ms: u16,
        repeat: u8,
        colors_rgb: &[(u8, u8, u8)],
    ) -> Result<Vec<u8>> {
        let payload = build_led_pattern_payload(pattern_mode, time_ms, repeat, colors_rgb)?;
        self.request_ok(sid::CAMERA_LED_PATTERN_SETTING, &payload, "set LED pattern")
            .await?;
        Ok(payload)
    }

    // ---- Camera commands ----
    pub async fn execute_camera_command(
        &mut self,
        command_type: u8,
        params: [u8; 8],
    ) -> Result<Response> {
        let mut payload = Vec::with_capacity(9);
        payload.push(command_type);
        payload.extend_from_slice(&params);
        self.request_ok(
            sid::EXECUTE_CAMERA_COMMAND,
            &payload,
            "execute camera command",
        )
        .await
    }

    pub async fn additional_camera_info(&mut self) -> Result<Response> {
        self.request_ok(sid::ADDITIONAL_CAMERA_INFO, &[0], "additional camera info")
            .await
    }

    /// App `getAdditionalCameraInfo` task: color/battery/cpu info plus current
    /// transfer format and flash setting.
    pub async fn additional_camera_info_full(
        &mut self,
    ) -> Result<(AdditionalCameraInfo, Option<u8>, Option<u8>)> {
        let resp = self.additional_camera_info().await?;
        let info = parse_additional_camera_info(&resp.payload)?;
        let transfer_format = self
            .parameter_read(param::TRANSFER_FORMAT)
            .await
            .ok()
            .map(|p| p.value());
        let flash = self
            .parameter_read(param::FLASH_SETTING)
            .await
            .ok()
            .map(|p| p.value());
        Ok((info, transfer_format, flash))
    }

    pub async fn sw_information(&mut self) -> Result<Response> {
        self.request_ok(sid::SW_INFORMATION, &[], "sw information")
            .await
    }

    pub async fn sw_information_parsed(&mut self) -> Result<SwInformation> {
        let r = self.sw_information().await?;
        parse_sw_information(&r.payload)
    }

    /// Bo54 USB transfer enable/disable (SID 0x01 0x05).
    pub async fn usb_enable(&mut self, status: u8) -> Result<()> {
        self.request_ok(sid::USB_ENABLE, &[status], "set USB status")
            .await?;
        Ok(())
    }

    pub async fn identify_information(&mut self, info_type: u8) -> Result<IdentifyInfo> {
        let r = self
            .request_ok(
                sid::IDENTIFY_INFORMATION,
                &[info_type],
                "identify information",
            )
            .await?;
        parse_identify_information(&r.payload)
    }

    pub async fn camera_settings_get(&mut self, kind: u8) -> Result<CameraSettingsGet> {
        let r = self
            .request_ok(sid::CAMERA_SETTINGS_GET, &[kind], "camera settings get")
            .await?;
        parse_camera_settings_get(&r.payload)
    }

    /// Read all support-function info types (0..=5) for inspection.
    pub async fn support_function_info_all(&mut self) -> Vec<(u8, Result<SupportInfo>)> {
        let mut out = Vec::new();
        for t in 0u8..=5 {
            match self
                .request_ok(sid::SUPPORT_FUNCTION_INFO, &[t], "support info")
                .await
            {
                Ok(resp) => {
                    let parsed = parse_support_info(&resp.payload);
                    let actual = resp.payload.first().copied().unwrap_or(t);
                    out.push((actual, parsed));
                }
                Err(e) => out.push((t, Err(e))),
            }
        }
        out
    }

    // ---- Live view ----
    pub async fn live_view_start(&mut self) -> Result<()> {
        // Match app behavior: check battery first (warn only).
        match self.battery_info().await {
            Ok(b) if !b.good() => warn(format!(
                "warning: battery level is {} ({}%)",
                b.level_name(),
                b.capacity
            )),
            Ok(b) => log(format!(
                "Battery: {} ({}%), charging={} state={}",
                b.level_name(),
                b.capacity,
                b.charger_type,
                b.charger_state
            )),
            Err(e) => warn(format!("warning: battery check failed: {e}")),
        }
        self.request_busy_retry(sid::LIVE_VIEW_START, &[0], "live view start", 30, 500)
            .await?;
        Ok(())
    }

    pub async fn live_view_next_chunk(&mut self) -> Result<Option<LiveViewChunk>> {
        let resp = self.request(sid::LIVE_VIEW_RECEIVE, &[]).await?;
        if resp.result == 0x02 {
            return Ok(None); // CAMERA_BUSY
        }
        if !resp.ok() {
            bail!(
                "live view receive failed: 0x{:02X} ({})",
                resp.result,
                resp.result_name()
            );
        }
        Ok(Some(parse_live_view_chunk(&resp.payload)?))
    }

    pub async fn live_view_stop(&mut self) -> Result<()> {
        self.request_ok(sid::LIVE_VIEW_STOP, &[0], "live view stop")
            .await?;
        Ok(())
    }

    /// Send the remote shutter command during live view. Returns Ok(false) if camera is busy.
    pub async fn take_picture(&mut self) -> Result<bool> {
        let resp = self.request(sid::LIVE_VIEW_TAKE_PICTURE, &[0]).await?;
        if resp.result == 0x02 {
            return Ok(false);
        }
        resp.require_ok("take picture")?;
        Ok(true)
    }

    // ---- Image transfer basics ----
    async fn download_chunks<F>(
        &mut self,
        data_sid: (u8, u8),
        start: &ImageStart,
        what: &str,
        mut on_progress: F,
    ) -> Result<Vec<u8>>
    where
        F: FnMut(u64, u64),
    {
        if start.frame_size == 0 {
            bail!("{what}: camera reported frameSize=0");
        }
        let mut seq: u32 = 0;
        let mut out = Vec::with_capacity(start.picture_size as usize);
        while (seq as u64) * (start.frame_size as u64) < start.picture_size as u64 {
            let resp = self.request_ok(data_sid, &seq.to_be_bytes(), what).await?;
            let (_resp_seq, chunk) = parse_image_data(&resp.payload)?;
            out.extend_from_slice(chunk);
            seq = seq.checked_add(1).context("sequence overflow")?;
            let done = (seq as u64 * start.frame_size as u64).min(start.picture_size as u64);
            on_progress(done, start.picture_size as u64);
            if seq > 100_000 {
                bail!("{what}: too many chunks");
            }
        }
        Ok(out)
    }

    pub async fn image_manual_transfer_info(&mut self, media: u8) -> Result<u32> {
        let resp = self
            .request_ok(sid::IMAGE_MANUAL_UPLOAD_INFO, &[media], "manual image info")
            .await?;
        u32_at(&resp.payload, 0)
    }

    pub async fn image_manual_transfer(
        &mut self,
        media: u8,
        image_type: u8,
        file_index: u32,
    ) -> Result<(Vec<u8>, String)> {
        let mut start_payload = vec![media, image_type];
        start_payload.extend_from_slice(&file_index.to_be_bytes());
        let resp = self
            .request_ok(
                sid::IMAGE_MANUAL_UPLOAD_START,
                &start_payload,
                "manual download start",
            )
            .await?;
        let start = parse_image_start(&resp.payload)?;
        log(format!(
            "Downloading image index {} ({} bytes, {} byte chunks, date {})...",
            file_index, start.picture_size, start.frame_size, start.date_stamp
        ));
        let mut last_pct = 0u64;
        let data = self
            .download_chunks(
                sid::IMAGE_MANUAL_UPLOAD_DATA,
                &start,
                "manual download data",
                |done, total| {
                    report_progress("Manual download", done, total, &mut last_pct);
                },
            )
            .await?;
        self.request_ok(sid::IMAGE_MANUAL_UPLOAD_END, &[], "manual download end")
            .await?;
        Ok((data, start.date_stamp))
    }

    pub async fn image_auto_upload_get_image_info(&mut self, kind: u8) -> Result<AutoImageInfo> {
        let resp = self
            .request_ok(
                sid::IMAGE_AUTO_UPLOAD_GET_IMAGE_INFO,
                &[kind],
                "auto upload image info",
            )
            .await?;
        parse_auto_image_info(&resp.payload)
    }

    pub async fn image_auto_transfer_info(&mut self) -> Result<Option<u32>> {
        // Try auto upload info directly; camera returns CAMERA_BUSY / error if none.
        let resp = self.request(sid::IMAGE_AUTO_UPLOAD_INFO, &[]).await?;
        if !resp.ok() {
            return Ok(None);
        }
        if resp.payload.len() < 4 {
            bail!("auto image info payload too short");
        }
        Ok(Some(u32_at(&resp.payload, 0)?))
    }

    pub async fn image_auto_transfer(&mut self, db_index: u32) -> Result<(Vec<u8>, ImageStart)> {
        log(format!(
            "Starting auto image download for dbIndex {}...",
            db_index
        ));
        let resp = self
            .request_ok(
                sid::IMAGE_AUTO_UPLOAD_START,
                &db_index.to_be_bytes(),
                "auto download start",
            )
            .await?;
        let start = parse_auto_image_start(&resp.payload, self.is_bo54())?;
        log(format!(
            "Captured image: {} bytes, {} byte chunks, date {}, metadata {} [raw {}]",
            start.picture_size,
            start.frame_size,
            start.date_stamp,
            start
                .auto_meta
                .as_ref()
                .map(|m| m.describe())
                .unwrap_or_else(|| "none".into()),
            hex::encode(&start.extra)
        ));
        let mut last_pct = 0u64;
        let data = self
            .download_chunks(
                sid::IMAGE_AUTO_UPLOAD_DATA,
                &start,
                "auto download data",
                |done, total| {
                    report_progress("Auto download", done, total, &mut last_pct);
                },
            )
            .await?;
        self.request_ok(sid::IMAGE_AUTO_UPLOAD_END, &[], "auto download end")
            .await?;
        self.request_ok(
            sid::IMAGE_AUTO_UPLOAD_COMPLETE,
            &db_index.to_be_bytes(),
            "auto download complete",
        )
        .await?;
        Ok((data, start))
    }

    pub async fn image_auto_transfer_pending(&mut self) -> Result<Option<(Vec<u8>, ImageStart)>> {
        let Some(db) = self.image_auto_transfer_info().await? else {
            return Ok(None);
        };
        Ok(Some(self.image_auto_transfer(db).await?))
    }

    pub async fn post_view_download(&mut self) -> Result<(Vec<u8>, PostViewStart)> {
        let resp = self
            .request_ok(sid::POST_VIEW_UPLOAD_START, &[], "post-view start")
            .await?;
        let start = parse_post_view_start(&resp.payload)?;
        if start.frame_size == 0 {
            bail!("post-view frameSize=0");
        }
        log(format!(
            "Post-view image: type={} {} bytes, {} byte chunks",
            start.picture_type, start.picture_size, start.frame_size
        ));
        let image_start = ImageStart {
            picture_size: start.picture_size,
            frame_size: start.frame_size,
            date_stamp: String::new(),
            extra: Vec::new(),
            auto_meta: None,
        };
        let mut last_pct = 0u64;
        let data = self
            .download_chunks(
                sid::POST_VIEW_UPLOAD,
                &image_start,
                "post-view data",
                |done, total| {
                    report_progress("Post-view download", done, total, &mut last_pct);
                },
            )
            .await?;
        self.request_ok(sid::POST_VIEW_UPLOAD_END, &[], "post-view end")
            .await?;
        Ok((data, start))
    }

    /// Capture one photo while live view is running and download it using the model's flow.
    pub async fn capture_photo(&mut self) -> Result<(Vec<u8>, String)> {
        // Wait for camera to accept shutter.
        for attempt in 0..30 {
            if self.take_picture().await? {
                break;
            }
            if attempt == 29 {
                bail!("camera remained busy for take-picture");
            }
            sleep(Duration::from_millis(300)).await;
        }

        if self.is_bo54() {
            // Pal 2: post-view upload path
            match self.post_view_download().await {
                Ok((data, _)) => return Ok((data, String::new())),
                Err(e) => {
                    warn(format!(
                        "post-view download failed ({e}); trying auto transfer fallback..."
                    ));
                }
            }
        }

        // BO26 / fallback: wait briefly, then poll camera status until autoImageTransferCount != 0
        sleep(Duration::from_millis(500)).await;
        for attempt in 0..40 {
            let _ = self.battery_info().await;
            let status = self.camera_status().await?;
            if status.auto_image_transfer_count != 0 {
                // IMAGE_AUTO_UPLOAD_INFO can return CAMERA_BUSY while the camera is still
                // processing the shot; retry until it returns a dbIndex.
                for retry in 0..25 {
                    let resp = self.request(sid::IMAGE_AUTO_UPLOAD_INFO, &[]).await?;
                    if resp.ok() && resp.payload.len() >= 4 {
                        let db = u32_at(&resp.payload, 0)?;
                        let (data, start) = self.image_auto_transfer(db).await?;
                        return Ok((data, start.date_stamp));
                    }
                    if retry == 24 {
                        bail!(
                            "auto image info failed after retries: 0x{:02X} ({}) payload={}",
                            resp.result,
                            resp.result_name(),
                            hex::encode(&resp.payload)
                        );
                    }
                    sleep(Duration::from_millis(400)).await;
                }
            }
            if attempt == 39 {
                bail!("timed out waiting for captured image (autoImageTransferCount stayed 0)");
            }
            sleep(Duration::from_millis(500)).await;
        }
        unreachable!()
    }

    // ---- Interval shooting ----
    pub async fn interval_start(&mut self, interval_type: u8) -> Result<()> {
        self.request_ok(
            sid::INTERVEL_RECORD_START,
            &[interval_type, 0, 0, 0],
            "interval start",
        )
        .await?;
        Ok(())
    }
    pub async fn interval_stop(&mut self) -> Result<()> {
        self.request_ok(sid::INTERVEL_RECORD_STOP, &[], "interval stop")
            .await?;
        Ok(())
    }
    pub async fn interval_status(&mut self) -> Result<IntervalStatus> {
        let resp = self
            .request_ok(sid::INTERVEL_RECORD_STATUS, &[], "interval status")
            .await?;
        parse_interval_status(&resp.payload)
    }

    // ---- Sound / shutter voices ----
    pub async fn sound_play_status(&mut self) -> Result<Response> {
        self.request_ok(sid::SOUND_PLAY_STATUS, &[], "sound play status")
            .await
    }

    pub async fn sound_play_stop(&mut self) -> Result<()> {
        self.request_ok(sid::SOUND_PLAY_STOP, &[], "sound play stop")
            .await?;
        Ok(())
    }

    pub async fn sound_play_start(&mut self, category: u8, number: u8, repeat: u8) -> Result<()> {
        self.request_ok(
            sid::SOUND_PLAY_START,
            &[category, number, repeat, 0],
            "sound play start",
        )
        .await?;
        Ok(())
    }

    pub async fn sound_register(&mut self, category: u8, number: u8, data: &[u8]) -> Result<()> {
        // Stop playback first, then wait until sound status is ACCEPTABLE.
        let _ = self.sound_play_stop().await;
        for _ in 0..5 {
            if let Ok(r) = self.sound_play_status().await {
                if r.payload.first().copied().unwrap_or(0) == 0 {
                    break;
                }
            }
            sleep(Duration::from_millis(300)).await;
        }
        let mut start = vec![category, number, 0, 0, 0];
        start.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let r = self
            .request_ok(sid::SOUND_DOWNLOAD_START, &start, "sound download start")
            .await?;
        let frame_size = u32_at(&r.payload, 0)? as usize;
        if frame_size == 0 {
            bail!("sound download start returned frameSize=0");
        }
        log(format!(
            "Uploading sound: {} bytes in {}-byte chunks...",
            data.len(),
            frame_size
        ));
        // App behavior (SoundRegisterTask): send zero-padded full frameSize chunks; for
        // fileSize 0 no data chunk is sent and the transfer goes straight to END.
        let mut seq = 0u32;
        for chunk in data.chunks(frame_size) {
            let mut padded = chunk.to_vec();
            if padded.len() < frame_size {
                padded.resize(frame_size, 0);
            }
            let mut p = seq.to_be_bytes().to_vec();
            p.extend_from_slice(&padded);
            self.request_ok(sid::SOUND_DOWNLOAD, &p, "sound download data")
                .await?;
            seq += 1;
        }
        self.request_ok(sid::SOUND_DOWNLOAD_END, &[], "sound download end")
            .await?;
        Ok(())
    }

    pub async fn sound_download_cancel(&mut self) -> Result<()> {
        self.request_ok(sid::SOUND_DOWNLOAD_CANCEL, &[], "sound download cancel")
            .await?;
        Ok(())
    }

    // ---- Camera device logs (SID 0x84 xx) ----
    async fn camera_log_blob(
        &mut self,
        start_sid: (u8, u8),
        data_sid: (u8, u8),
        start_payload: &[u8],
        what: &str,
    ) -> Result<(u8, Vec<u8>)> {
        let start = self.request_ok(start_sid, start_payload, what).await?;
        if start.payload.len() < 13 {
            bail!(
                "{} start payload too short: {}",
                what,
                hex::encode(&start.payload)
            );
        }
        let log_type = start.payload[0];
        let data_size = u32_at(&start.payload, 1)? as usize;
        let frame_size = u32_at(&start.payload, 5)? as usize;
        let _num = u32_at(&start.payload, 9)?;
        if frame_size == 0 && data_size > 0 {
            bail!("{} returned frameSize=0", what);
        }
        let mut data = Vec::new();
        let mut seq = 0u32;
        while (seq as usize) * frame_size < data_size {
            let mut p = vec![log_type];
            p.extend_from_slice(&seq.to_be_bytes());
            let r = self.request_ok(data_sid, &p, what).await?;
            if r.payload.len() < 5 {
                bail!("{} data payload too short", what);
            }
            data.extend_from_slice(&r.payload[5..]);
            seq += 1;
            if seq > 100_000 {
                bail!("{} too many chunks", what);
            }
        }
        Ok((log_type, data))
    }

    async fn clear_log(&mut self, sid_val: (u8, u8), payload: &[u8], what: &str) -> Result<()> {
        self.request_ok(sid_val, payload, what).await?;
        Ok(())
    }

    /// App `startDeviceLog`: read subtotal counters plus per-date recording/printing logs.
    /// When `clear` is true, also clear each log on the camera afterwards (as the app does).
    pub async fn camera_log(&mut self, clear: bool) -> Result<CameraLog> {
        let is_bo54 = self.is_bo54();

        // 1. Subtotal log.
        let start = self
            .request_ok(
                sid::CAMERA_LOG_SUBTOTAL_START,
                &[],
                "camera subtotal log start",
            )
            .await?;
        if start.payload.len() < 12 {
            bail!(
                "camera subtotal start payload too short: {}",
                hex::encode(&start.payload)
            );
        }
        let data_size = u32_at(&start.payload, 0)? as usize;
        let frame_size = u32_at(&start.payload, 4)? as usize;
        if frame_size == 0 && data_size > 0 {
            bail!("camera subtotal start returned frameSize=0");
        }
        let mut subtotal_raw = Vec::new();
        let mut seq = 0u32;
        while (seq as usize) * frame_size < data_size {
            let r = self
                .request_ok(
                    sid::CAMERA_LOG_SUBTOTAL_DATA,
                    &seq.to_be_bytes(),
                    "camera subtotal log data",
                )
                .await?;
            if r.payload.len() < 4 {
                bail!("camera subtotal data payload too short");
            }
            subtotal_raw.extend_from_slice(&r.payload[4..]);
            seq += 1;
            if seq > 100_000 {
                bail!("camera subtotal log too many chunks");
            }
        }
        if clear {
            self.clear_log(
                sid::CAMERA_LOG_SUBTOTAL_CLEAR,
                &[],
                "camera subtotal log clear",
            )
            .await?;
        }
        let subtotal = parse_subtotal_log(&subtotal_raw, is_bo54)?;

        // 2. Shooting date log (CameraLogDateType::SHOOTING_DATE = 0).
        let (shoot_type, shoot_raw) = self
            .camera_log_blob(
                sid::CAMERA_LOG_RECORD_DATE_START,
                sid::CAMERA_LOG_RECORD_DATE_DATA,
                &[0],
                "camera shooting date log",
            )
            .await?;
        if clear {
            self.clear_log(
                sid::CAMERA_LOG_RECORD_DATE_CLEAR,
                &[shoot_type],
                "camera shooting date log clear",
            )
            .await?;
        }
        let recordings = parse_date_log_recording(&shoot_raw, is_bo54)?;

        // 3. Print date log (CameraLogDateType::PRINT_DATE = 2).
        let (print_type, print_raw) = self
            .camera_log_blob(
                sid::CAMERA_LOG_RECORD_DATE_START,
                sid::CAMERA_LOG_RECORD_DATE_DATA,
                &[2],
                "camera print date log",
            )
            .await?;
        if clear {
            self.clear_log(
                sid::CAMERA_LOG_RECORD_DATE_CLEAR,
                &[print_type],
                "camera print date log clear",
            )
            .await?;
        }
        let printings = parse_date_log_printing(&print_raw, is_bo54)?;

        Ok(CameraLog {
            subtotal,
            recordings,
            printings,
            is_bo54,
        })
    }

    // ---- URL upload? Just raw helper is sufficient; add generic sound/camera settings via raw.
    pub async fn shutdown(&mut self) -> Result<()> {
        let _ = self.request(sid::SHUT_DOWN, &[]).await;
        Ok(())
    }
}
