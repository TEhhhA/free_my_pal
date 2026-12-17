//! Interactive bluetui-style TUI: live preview, capture, gallery, status and controls.

use crate::device::{self, InstaxPal, MODEL_PAL2};
use crate::protocol::{
    BatteryInfo, CameraStatus, MediaInfo, encode_request, param, param_value_label,
    parse_additional_camera_info, parse_sound_status, parse_sw_information,
};
use crate::video::{RgbFrame, decode_jpeg_to_rgb};
use anyhow::{Context, Result};
use chrono::Local;
use crossterm::event::{Event as CEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Clone)]
struct StatusSnapshot {
    battery: Option<BatteryInfo>,
    camera: Option<CameraStatus>,
    total_shots: Option<u32>,
    media: Option<MediaInfo>,
    flash: Option<u8>,
}

impl Default for StatusSnapshot {
    fn default() -> Self {
        Self {
            battery: None,
            camera: None,
            total_shots: None,
            media: None,
            flash: None,
        }
    }
}

enum WorkerCommand {
    StartLive,
    StopLive,
    Capture,
    ImageAutoTransfer,
    Refresh,
    CycleFlash,
    ImageManualInfo(u8),
    ImageManualTransfer {
        media: u8,
        image_type: u8,
        index: u32,
    },
    ImageManualTransferAll {
        media: u8,
        image_type: u8,
    },
    SoundPlayStatus,
    SoundPlayStart {
        category: u8,
        number: u8,
        repeat: u8,
    },
    SoundPlayStop,
    SoundRegister {
        file: String,
        category: u8,
        number: u8,
    },
    SoundDownloadCancel,
    ParameterRead {
        id: u8,
        factory: bool,
    },
    ParameterReadAll,
    ParameterWrite {
        id: u8,
        dt: [u8; 4],
    },
    SetDateTime,
    SupportFunctionInfo,
    ImageAutoUploadInfo(u8),
    CameraLog {
        clear: bool,
    },
    UsbEnable(u8),
    DeviceInfo,
    CameraSettingsGet(u8),
    IdentifyInformation(u8),
    IntervalStart {
        kind: u8,
        shooting_time: Option<u8>,
        flash: Option<u8>,
        format: Option<u8>,
        exposure: Option<u8>,
        voice: Option<u8>,
        bgm: Option<u8>,
    },
    IntervalStop,
    IntervalStatus,
    EffectsGetAll {
        default: bool,
    },
    EffectsSet {
        dst: u8,
        src: u8,
    },
    EffectsSetAll(Vec<u8>),
    EffectsSetRemoteCapture(u8),
    EffectsInformation,
    CameraCommand {
        command: u8,
        params: [u8; 8],
    },
    LedPattern {
        mode: u8,
        time_ms: u16,
        repeat: u8,
        colors: Vec<(u8, u8, u8)>,
    },
    Raw {
        mode: u8,
        typ: u8,
        payload: Vec<u8>,
    },
    AdditionalCameraInfo,
    SwInformation,
    ShutDown,
    Quit,
}

enum WorkerEvent {
    Status(StatusSnapshot),
    LiveState(bool),
    Frame(RgbFrame),
    Log(String),
    Error(String),
    Image {
        title: String,
        subtitle: String,
        rgb: RgbFrame,
    },
    Text {
        title: String,
        lines: Vec<String>,
    },
    Progress {
        label: String,
        pct: u64,
    },
    ImageManualInfo {
        media: u8,
        count: u32,
    },
    Stopped,
}

struct ImageModal {
    title: String,
    subtitle: String,
    rgb: RgbFrame,
}

struct GalleryState {
    media: u8,
    image_type: u8,
    count: Option<u32>,
    index: u32,
    loading: bool,
}

struct TextModal {
    title: String,
    lines: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuItem {
    Capture,
    ImageAutoTransfer,
    Gallery,
    Refresh,
    ToggleLive,
    CycleFlash,
    SoundPlayStatus,
    SoundPlayStart,
    SoundPlayStop,
    SoundRegister,
    SoundDownloadCancel,
    ParameterRead,
    ParameterReadAll,
    ParameterWrite,
    SetDateTime,
    SupportFunctionInfo,
    IntervalShort,
    IntervalLong,
    IntervalStop,
    IntervalStatus,
    EffectsGet,
    EffectsGetDefault,
    EffectsSet,
    EffectsSetAll,
    EffectsSetRemoteCapture,
    EffectsInformation,
    CameraCommand,
    LedPattern,
    Raw,
    AdditionalCameraInfo,
    SwInformation,
    ImageAutoUploadInfo,
    CameraLog,
    UsbEnable,
    DeviceInfo,
    CameraSettingsGet,
    IdentifyInformation,
    ShutDown,
}

const MENU_ITEMS: &[(MenuItem, &str)] = &[
    (MenuItem::Capture, "Capture photo"),
    (MenuItem::ImageAutoTransfer, "Image: auto-transfer"),
    (MenuItem::Gallery, "Gallery browser"),
    (MenuItem::Refresh, "Refresh status"),
    (MenuItem::ToggleLive, "Toggle live view"),
    (MenuItem::CycleFlash, "Cycle flash (AUTO/ON/OFF)"),
    (MenuItem::LedPattern, "LED: set RGB pattern..."),
    (MenuItem::SoundPlayStatus, "Sound: play status"),
    (MenuItem::SoundPlayStart, "Sound: play start..."),
    (MenuItem::SoundPlayStop, "Sound: play stop"),
    (MenuItem::SoundRegister, "Sound: register file..."),
    (MenuItem::SoundDownloadCancel, "Sound: download cancel"),
    (MenuItem::ParameterRead, "Parameter: read..."),
    (MenuItem::ParameterReadAll, "Parameter: read all values"),
    (MenuItem::ParameterWrite, "Parameter: write..."),
    (MenuItem::SetDateTime, "Set date/time to now"),
    (MenuItem::SupportFunctionInfo, "Support function info"),
    (MenuItem::ImageAutoUploadInfo, "Image auto-upload info..."),
    (MenuItem::CameraLog, "Camera log..."),
    (MenuItem::UsbEnable, "USB enable..."),
    (MenuItem::DeviceInfo, "Device & version information"),
    (MenuItem::CameraSettingsGet, "Camera settings get..."),
    (MenuItem::IdentifyInformation, "Identify information..."),
    (MenuItem::IntervalShort, "Interval record: start short..."),
    (MenuItem::IntervalLong, "Interval record: start long..."),
    (MenuItem::IntervalStop, "Interval record: stop"),
    (MenuItem::IntervalStatus, "Interval record: status"),
    (MenuItem::EffectsGet, "Effects: get current"),
    (MenuItem::EffectsGetDefault, "Effects: get defaults"),
    (MenuItem::EffectsSet, "Effects: copy slot... (dst src)"),
    (MenuItem::EffectsSetAll, "Effects: set all..."),
    (
        MenuItem::EffectsSetRemoteCapture,
        "Effects: set remote-capture effect...",
    ),
    (MenuItem::EffectsInformation, "Effects: information"),
    (MenuItem::CameraCommand, "Camera command..."),
    (MenuItem::Raw, "Raw SID request..."),
    (MenuItem::AdditionalCameraInfo, "Additional camera info"),
    (MenuItem::SwInformation, "Software information"),
    (MenuItem::ShutDown, "Shut down camera..."),
];

struct MenuState {
    selected: usize,
}

#[derive(Clone)]
enum FormKind {
    SoundPlayStart,
    SoundRegister,
    ParameterRead,
    ParameterWrite,
    ImageAutoUploadInfo,
    CameraLog,
    UsbEnable,
    CameraSettingsGet,
    IdentifyInformation,
    EffectsSet,
    EffectsSetAll,
    EffectsSetRemoteCapture,
    CameraCommand,
    LedPattern,
    Raw,
    IntervalStart(u8),
    ShutDown,
}

#[derive(Clone)]
struct FormField {
    label: String,
    value: String,
    hint: String,
}

#[derive(Clone)]
struct FormState {
    title: String,
    kind: FormKind,
    fields: Vec<FormField>,
    focus: usize,
}

struct UiState {
    model: String,
    serial: String,
    link: String,
    status: StatusSnapshot,
    live: bool,
    latest: Option<RgbFrame>,
    frames: u64,
    logs: VecDeque<String>,
    modal: Option<ImageModal>,
    text_modal: Option<TextModal>,
    gallery: Option<GalleryState>,
    menu: Option<MenuState>,
    form: Option<FormState>,
    progress: Option<(String, u64)>,
    quit: bool,
}

impl UiState {
    fn new(pal: &InstaxPal) -> Self {
        Self {
            model: pal.info.model.clone().unwrap_or_else(|| "?".into()),
            serial: pal.info.serial.clone().unwrap_or_else(|| "?".into()),
            link: pal.link_kind().label().to_string(),
            status: StatusSnapshot::default(),
            live: false,
            latest: None,
            frames: 0,
            logs: VecDeque::new(),
            modal: None,
            text_modal: None,
            gallery: None,
            menu: None,
            form: None,
            progress: None,
            quit: false,
        }
    }

    fn log(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.logs.push_back(msg);
        while self.logs.len() > 100 {
            self.logs.pop_front();
        }
    }
}

fn media_name(m: u8) -> &'static str {
    match m {
        0 => "SD",
        1 => "Internal",
        _ => "Current",
    }
}

fn flash_name(v: u8) -> &'static str {
    match v {
        0 => "AUTO",
        1 => "ON",
        2 => "OFF",
        _ => "?",
    }
}

fn save_photo(prefix: &str, date_stamp: &str, data: &[u8]) -> Result<String> {
    let dir = PathBuf::from("instax_photos");
    std::fs::create_dir_all(&dir).ok();
    let now = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let stamp = date_stamp.trim().replace(['/', ':', ' ', '\0'], "_");
    let name = if stamp.is_empty() {
        format!("{}_{}.jpg", prefix, now)
    } else {
        format!("{}_{}_{}.jpg", prefix, now, stamp)
    };
    let path = dir.join(name);
    std::fs::write(&path, data)?;
    Ok(path.display().to_string())
}

async fn camera_info_snapshot(pal: &mut InstaxPal) -> StatusSnapshot {
    let battery = pal.battery_info().await.ok();
    let camera = pal.camera_status().await.ok();
    let total_shots = pal.camera_history().await.ok();
    let media = pal.media_info().await.ok();
    let flash = pal
        .parameter_read(param::FLASH_SETTING)
        .await
        .ok()
        .map(|p| p.value());
    StatusSnapshot {
        battery,
        camera,
        total_shots,
        media,
        flash,
    }
}

async fn refresh_camera_info(pal: &mut InstaxPal, tx: &mpsc::UnboundedSender<WorkerEvent>) {
    let snap = camera_info_snapshot(pal).await;
    let _ = tx.send(WorkerEvent::Status(snap));
}

async fn run_capture(pal: &mut InstaxPal, tx: &mpsc::UnboundedSender<WorkerEvent>) -> Result<()> {
    let _ = tx.send(WorkerEvent::Log("Taking picture...".into()));
    let (data, date) = pal.capture_photo().await?;
    let (w, h, rgb) = decode_jpeg_to_rgb(&data)?;
    let path = save_photo("capture", &date, &data)?;
    let _ = tx.send(WorkerEvent::Log(format!("Saved {} ({}x{})", path, w, h)));
    let _ = tx.send(WorkerEvent::Image {
        title: "Captured photo".into(),
        subtitle: format!("{}  {}x{}  {} bytes", path, w, h, data.len()),
        rgb: RgbFrame {
            width: w,
            height: h,
            rgb,
        },
    });
    refresh_camera_info(pal, tx).await;
    Ok(())
}

async fn run_image_auto_transfer(
    pal: &mut InstaxPal,
    tx: &mpsc::UnboundedSender<WorkerEvent>,
) -> Result<()> {
    let _ = tx.send(WorkerEvent::Log(
        "Checking pending auto-transfer image...".into(),
    ));
    match pal.image_auto_transfer_pending().await? {
        Some((data, start)) => {
            let (w, h, rgb) = decode_jpeg_to_rgb(&data)?;
            let path = save_photo("auto", &start.date_stamp, &data)?;
            let meta = start
                .auto_meta
                .as_ref()
                .map(|m| m.describe())
                .unwrap_or_else(|| "none".into());
            let _ = tx.send(WorkerEvent::Log(format!(
                "Saved auto image {} ({})",
                path, meta
            )));
            let _ = tx.send(WorkerEvent::Image {
                title: "Auto-transfer image".into(),
                subtitle: format!("{}  {}x{}  {} bytes", path, w, h, data.len()),
                rgb: RgbFrame {
                    width: w,
                    height: h,
                    rgb,
                },
            });
            refresh_camera_info(pal, tx).await;
        }
        None => {
            let _ = tx.send(WorkerEvent::Log("No pending auto-transfer image.".into()));
        }
    }
    Ok(())
}

async fn run_image_manual_transfer(
    pal: &mut InstaxPal,
    media: u8,
    image_type: u8,
    index: u32,
    tx: &mpsc::UnboundedSender<WorkerEvent>,
) -> Result<()> {
    let _ = tx.send(WorkerEvent::Log(format!(
        "Fetching {} #{}...",
        media_name(media),
        index
    )));
    let (data, date) = pal.image_manual_transfer(media, image_type, index).await?;
    let (w, h, rgb) = decode_jpeg_to_rgb(&data)?;
    let path = save_photo(
        &format!("{}_{}", media_name(media).to_lowercase(), index),
        &date,
        &data,
    )?;
    let _ = tx.send(WorkerEvent::Log(format!("Saved {}", path)));
    let _ = tx.send(WorkerEvent::Image {
        title: format!("{} photo #{}", media_name(media), index),
        subtitle: format!("{}  {}x{}  {} bytes", path, w, h, data.len()),
        rgb: RgbFrame {
            width: w,
            height: h,
            rgb,
        },
    });
    Ok(())
}

fn image_type_name(t: u8) -> &'static str {
    match t {
        0 => "thumb",
        1 => "main",
        2 => "medium",
        _ => "?",
    }
}

async fn run_image_manual_transfer_all(
    pal: &mut InstaxPal,
    media: u8,
    image_type: u8,
    tx: &mpsc::UnboundedSender<WorkerEvent>,
) -> Result<()> {
    let count = pal.image_manual_transfer_info(media).await?;
    let _ = tx.send(WorkerEvent::Log(format!(
        "Downloading all {} {} photo(s) from {}...",
        count,
        image_type_name(image_type),
        media_name(media)
    )));
    if count == 0 {
        return Ok(());
    }
    let mut last: Option<(String, String, RgbFrame)> = None;
    for i in 0..count {
        let (data, date) = pal.image_manual_transfer(media, image_type, i).await?;
        let (w, h, rgb) = decode_jpeg_to_rgb(&data)?;
        let path = save_photo(
            &format!("{}_{}", media_name(media).to_lowercase(), i),
            &date,
            &data,
        )?;
        let _ = tx.send(WorkerEvent::Log(format!(
            "[{}/{}] saved {}",
            i + 1,
            count,
            path
        )));
        last = Some((
            path,
            format!("{}x{} {} bytes", w, h, data.len()),
            RgbFrame {
                width: w,
                height: h,
                rgb,
            },
        ));
    }
    if let Some((path, meta, rgb)) = last {
        let _ = tx.send(WorkerEvent::Image {
            title: format!("Fetched all {} photos", count),
            subtitle: format!("last: {}  {}", path, meta),
            rgb,
        });
    }
    Ok(())
}

async fn set_interval_params(
    pal: &mut InstaxPal,
    kind: u8,
    shooting_time: Option<u8>,
    flash: Option<u8>,
    format: Option<u8>,
    exposure: Option<u8>,
    voice: Option<u8>,
    bgm: Option<u8>,
) -> Result<()> {
    if let Some(v) = voice {
        pal.parameter_write(param::VOICE_SHUTTER_SOUND_TYPE, v)
            .await?;
    }
    if let Some(v) = bgm {
        pal.parameter_write(param::BGM_SOUND_TYPE, v).await?;
    }
    if let Some(v) = flash {
        pal.parameter_write(param::FLASH_SETTING, v).await?;
    }
    if let Some(v) = format {
        pal.parameter_write(param::TRANSFER_FORMAT, v).await?;
    }
    if let Some(v) = exposure {
        pal.parameter_write(param::EXPOSURE_SETTING, v).await?;
    }
    if let Some(v) = shooting_time {
        let id = if kind == 0 {
            param::LONG_INTERVAL_SHOOT_TIME
        } else {
            param::SHORT_INTERVAL_SHOOT_TIME
        };
        pal.parameter_write(id, v).await?;
    }
    Ok(())
}

async fn handle_command(
    cmd: WorkerCommand,
    pal: &mut InstaxPal,
    tx: &mpsc::UnboundedSender<WorkerEvent>,
    live: &mut bool,
    frame_buf: &mut Vec<u8>,
) -> Result<bool> {
    match cmd {
        WorkerCommand::StartLive => {
            if !*live {
                let _ = tx.send(WorkerEvent::Log("Starting live view...".into()));
                match pal.live_view_start().await {
                    Ok(()) => {
                        *live = true;
                        frame_buf.clear();
                        let _ = tx.send(WorkerEvent::LiveState(true));
                        let _ = tx.send(WorkerEvent::Log("Live view running.".into()));
                    }
                    Err(e) => {
                        let _ =
                            tx.send(WorkerEvent::Error(format!("Live view start failed: {e:#}")));
                    }
                }
            }
        }
        WorkerCommand::StopLive => {
            if *live {
                let _ = pal.live_view_stop().await;
                *live = false;
                let _ = tx.send(WorkerEvent::LiveState(false));
                let _ = tx.send(WorkerEvent::Log("Live view stopped.".into()));
            }
        }
        WorkerCommand::Capture => {
            if !*live {
                match pal.live_view_start().await {
                    Ok(()) => {
                        *live = true;
                        let _ = tx.send(WorkerEvent::LiveState(true));
                    }
                    Err(e) => {
                        let _ =
                            tx.send(WorkerEvent::Error(format!("Live view start failed: {e:#}")));
                        return Ok(false);
                    }
                }
            }
            if let Err(e) = run_capture(pal, tx).await {
                let _ = tx.send(WorkerEvent::Error(format!("Capture failed: {e:#}")));
            }
            frame_buf.clear();
        }
        WorkerCommand::ImageAutoTransfer => {
            if let Err(e) = run_image_auto_transfer(pal, tx).await {
                let _ = tx.send(WorkerEvent::Error(format!("Auto fetch failed: {e:#}")));
            }
        }
        WorkerCommand::Refresh => {
            refresh_camera_info(pal, tx).await;
            let _ = tx.send(WorkerEvent::Log("Status refreshed.".into()));
        }
        WorkerCommand::CycleFlash => match pal.parameter_read(param::FLASH_SETTING).await {
            Ok(p) => {
                let next = (p.value() + 1) % 3;
                match pal.parameter_write(param::FLASH_SETTING, next).await {
                    Ok(_) => {
                        let _ = tx.send(WorkerEvent::Log(format!(
                            "Flash set to {}",
                            flash_name(next)
                        )));
                        refresh_camera_info(pal, tx).await;
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::Error(format!("Setting flash failed: {e:#}")));
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Reading flash failed: {e:#}")));
            }
        },
        WorkerCommand::ImageManualInfo(media) => {
            match pal.image_manual_transfer_info(media).await {
                Ok(count) => {
                    let _ = tx.send(WorkerEvent::ImageManualInfo { media, count });
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("Gallery count failed: {e:#}")));
                }
            }
        }
        WorkerCommand::ImageManualTransfer {
            media,
            image_type,
            index,
        } => {
            if let Err(e) = run_image_manual_transfer(pal, media, image_type, index, tx).await {
                let _ = tx.send(WorkerEvent::Error(format!("Gallery fetch failed: {e:#}")));
            }
        }
        WorkerCommand::ImageManualTransferAll { media, image_type } => {
            if let Err(e) = run_image_manual_transfer_all(pal, media, image_type, tx).await {
                let _ = tx.send(WorkerEvent::Error(format!("Fetch all failed: {e:#}")));
            }
        }
        WorkerCommand::SoundPlayStatus => match pal.sound_play_status().await {
            Ok(r) => match parse_sound_status(&r.payload) {
                Ok(st) => {
                    let lines = vec![
                        format!("status: {} (code {})", st.status_name(), st.status),
                        format!("category: {} (code {})", st.category_name(), st.category),
                        format!("number: {}", st.number),
                        format!("reserved: {}", st.reserved),
                        format!("raw payload: {}", hex::encode(&r.payload)),
                    ];
                    let _ = tx.send(WorkerEvent::Text {
                        title: "Sound status".into(),
                        lines,
                    });
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Text {
                        title: "Sound status".into(),
                        lines: vec![format!("unparsed ({e}): {}", hex::encode(&r.payload))],
                    });
                }
            },
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Sound status failed: {e:#}")));
            }
        },
        WorkerCommand::SoundPlayStart {
            category,
            number,
            repeat,
        } => match pal.sound_play_start(category, number, repeat).await {
            Ok(()) => {
                let _ = tx.send(WorkerEvent::Log(format!(
                    "Playing sound category={} number={} repeat={}",
                    category, number, repeat
                )));
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Sound play failed: {e:#}")));
            }
        },
        WorkerCommand::SoundPlayStop => match pal.sound_play_stop().await {
            Ok(()) => {
                let _ = tx.send(WorkerEvent::Log("Sound playback stopped.".into()));
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Sound stop failed: {e:#}")));
            }
        },
        WorkerCommand::SoundRegister {
            file,
            category,
            number,
        } => match std::fs::read(&file).with_context(|| format!("read sound file {file}")) {
            Ok(data) => match pal.sound_register(category, number, &data).await {
                Ok(()) => {
                    let _ = tx.send(WorkerEvent::Log(format!(
                        "Uploaded {} bytes to category={} number={}",
                        data.len(),
                        category,
                        number
                    )));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("Sound upload failed: {e:#}")));
                }
            },
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("{e:#}")));
            }
        },
        WorkerCommand::SoundDownloadCancel => match pal.sound_download_cancel().await {
            Ok(()) => {
                let _ = tx.send(WorkerEvent::Log("Sound download cancelled.".into()));
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Sound cancel failed: {e:#}")));
            }
        },
        WorkerCommand::ParameterRead { id, factory } => {
            match pal
                .parameter_read_mode(id, if factory { 1 } else { 0 })
                .await
            {
                Ok(p) => {
                    let lines = vec![
                        format!(
                            "param {} ({}{})",
                            id,
                            crate::param_name(id),
                            if factory { ", factory" } else { "" }
                        ),
                        format!("value: {}", param_value_label(&p)),
                        format!("raw dt: {:?}", [p.dt0, p.dt1, p.dt2, p.dt3]),
                    ];
                    let _ = tx.send(WorkerEvent::Text {
                        title: format!("Parameter {}", id),
                        lines,
                    });
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("Get parameter failed: {e:#}")));
                }
            }
        }
        WorkerCommand::ParameterReadAll => {
            let all = pal.parameter_read_all().await;
            let mut lines = Vec::new();
            for (id, res) in all {
                match res {
                    Ok(p) => lines.push(format!(
                        "{:>2} {:<36} = {}",
                        id,
                        crate::param_name(id),
                        param_value_label(&p)
                    )),
                    Err(e) => {
                        lines.push(format!("{:>2} {:<36} : {}", id, crate::param_name(id), e))
                    }
                }
            }
            let _ = tx.send(WorkerEvent::Text {
                title: "All parameters".into(),
                lines,
            });
        }
        WorkerCommand::ParameterWrite { id, dt } => match pal.parameter_write_raw(id, dt).await {
            Ok(p) => {
                let _ = tx.send(WorkerEvent::Log(format!(
                    "Set param {} ({}) -> {} dt={:?}",
                    id,
                    crate::param_name(id),
                    param_value_label(&p),
                    [p.dt0, p.dt1, p.dt2, p.dt3]
                )));
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Set parameter failed: {e:#}")));
            }
        },
        WorkerCommand::SupportFunctionInfo => {
            let all = pal.support_function_info_all().await;
            let lines = all
                .into_iter()
                .map(|(t, res)| crate::format_support_info(t, &res))
                .collect();
            let _ = tx.send(WorkerEvent::Text {
                title: "Support info".into(),
                lines,
            });
        }
        WorkerCommand::ImageAutoUploadInfo(kind) => {
            match pal.image_auto_upload_get_image_info(kind).await {
                Ok(info) => {
                    let lines = vec![
                        format!("kind: {} (requested {})", info.kind, kind),
                        format!("imageNumber: '{}'", info.image_number),
                    ];
                    let _ = tx.send(WorkerEvent::Text {
                        title: "Image auto-upload info".into(),
                        lines,
                    });
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("Auto image info failed: {e:#}")));
                }
            }
        }
        WorkerCommand::CameraLog { clear } => match pal.camera_log(clear).await {
            Ok(log) => {
                let mut lines = crate::format_camera_log(&log);
                if clear {
                    lines.push("Camera logs cleared.".into());
                }
                let _ = tx.send(WorkerEvent::Text {
                    title: "Camera log".into(),
                    lines,
                });
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Camera logs failed: {e:#}")));
            }
        },
        WorkerCommand::UsbEnable(status) => match pal.usb_enable(status).await {
            Ok(()) => {
                let _ = tx.send(WorkerEvent::Log(format!("USB status set to {}", status)));
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("USB status failed: {e:#}")));
            }
        },
        WorkerCommand::CameraSettingsGet(kind) => match pal.camera_settings_get(kind).await {
            Ok(settings) => {
                let lines = crate::format_camera_settings(&settings);
                let _ = tx.send(WorkerEvent::Text {
                    title: "Camera settings".into(),
                    lines,
                });
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Camera settings failed: {e:#}")));
            }
        },
        WorkerCommand::IdentifyInformation(kind) => match pal.identify_information(kind).await {
            Ok(info) => {
                let lines = crate::format_identify(&info);
                let _ = tx.send(WorkerEvent::Text {
                    title: "Identify information".into(),
                    lines,
                });
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Identify failed: {e:#}")));
            }
        },
        WorkerCommand::DeviceInfo => {
            let mut lines = vec![
                format!(
                    "manufacturer: {}",
                    pal.info.manufacturer.as_deref().unwrap_or("?")
                ),
                format!("model: {}", pal.info.model.as_deref().unwrap_or("?")),
                format!("serial: {}", pal.info.serial.as_deref().unwrap_or("?")),
                format!(
                    "hw revision: {}",
                    pal.info.hw_revision.as_deref().unwrap_or("?")
                ),
                format!(
                    "fw revision: {}",
                    pal.info.fw_revision.as_deref().unwrap_or("?")
                ),
                format!(
                    "sw revision: {}",
                    pal.info.sw_revision.as_deref().unwrap_or("?")
                ),
                format!("transport: {}", pal.link_kind().label()),
            ];
            if let Some(fw) = pal.fw_program_number {
                lines.push(format!("fw program number: {}", fw));
            }
            if let Some(v) = &pal.version_info {
                lines.push("support/version info:".into());
                for l in crate::format_version_info(v) {
                    lines.push(format!("  {}", l));
                }
            }
            if let Some(img) = &pal.image_support {
                lines.push(format!(
                    "image support: {}",
                    crate::format_support_info(0, &Ok(img.clone()))
                ));
            }
            if let Some(id) = &pal.identify {
                lines.push(format!(
                    "identify: {}",
                    crate::format_identify(id).join(", ")
                ));
            }
            match pal.sw_information_parsed().await {
                Ok(sw) => {
                    lines.push(format!(
                        "lever detected: {}",
                        if sw.lever_detected { "YES" } else { "NO" }
                    ));
                    lines.push(format!("sw flags: 0x{:02X}", sw.raw_flags));
                }
                Err(e) => lines.push(format!("sw information: error {e}")),
            }
            let _ = tx.send(WorkerEvent::Text {
                title: "Device information".into(),
                lines,
            });
        }
        WorkerCommand::SetDateTime => match pal.time_setting_set().await {
            Ok(stamp) => {
                let _ = tx.send(WorkerEvent::Log(format!("Camera clock set: {}", stamp)));
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Set time failed: {e:#}")));
            }
        },
        WorkerCommand::IntervalStart {
            kind,
            shooting_time,
            flash,
            format,
            exposure,
            voice,
            bgm,
        } => {
            if let Err(e) = set_interval_params(
                pal,
                kind,
                shooting_time,
                flash,
                format,
                exposure,
                voice,
                bgm,
            )
            .await
            {
                let _ = tx.send(WorkerEvent::Error(format!(
                    "Setting interval params failed: {e:#}"
                )));
            } else {
                match pal.interval_start(kind).await {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::Log(format!(
                            "Interval shooting started (type {})",
                            kind
                        )));
                    }
                    Err(e) => {
                        let _ =
                            tx.send(WorkerEvent::Error(format!("Interval start failed: {e:#}")));
                    }
                }
            }
        }
        WorkerCommand::IntervalStop => match pal.interval_stop().await {
            Ok(()) => {
                let _ = tx.send(WorkerEvent::Log("Interval shooting stopped.".into()));
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Interval stop failed: {e:#}")));
            }
        },
        WorkerCommand::IntervalStatus => match pal.interval_status().await {
            Ok(st) => {
                let status = match st.status {
                    0 => "ACCEPTABLE",
                    1 => "NOT_ACCEPTABLE",
                    2 => "PROCESSING",
                    _ => "?",
                };
                let lines = vec![
                    format!("status: {} ({})", status, st.status),
                    format!(
                        "interval type: {} (0=long 1=short 255=off)",
                        st.interval_type
                    ),
                    format!("interval length enum: {}", st.interval_length),
                    format!("shot: {}", st.shot),
                    format!("elapsed: {}", st.elapsed_time),
                ];
                let _ = tx.send(WorkerEvent::Text {
                    title: "Interval status".into(),
                    lines,
                });
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Interval status failed: {e:#}")));
            }
        },
        WorkerCommand::EffectsGetAll { default } => {
            if pal.model() != Some(MODEL_PAL2) {
                let _ = tx.send(WorkerEvent::Error(
                    "Effects commands require instax Pal 2 (FI054).".into(),
                ));
            } else {
                match pal.current_effects_get_all(default).await {
                    Ok(e) => {
                        let _ = tx.send(WorkerEvent::Text {
                            title: "Effects".into(),
                            lines: vec![
                                format!("{}", if default { "defaults" } else { "current" }),
                                format!("slots: {:?}", e),
                            ],
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::Error(format!("Get effects failed: {e:#}")));
                    }
                }
            }
        }
        WorkerCommand::EffectsSet { dst, src } => {
            if pal.model() != Some(MODEL_PAL2) {
                let _ = tx.send(WorkerEvent::Error(
                    "Effects commands require instax Pal 2 (FI054).".into(),
                ));
            } else {
                match pal.current_effects_set(dst, src).await {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::Log(format!(
                            "Copied effect slot {} -> {}",
                            src, dst
                        )));
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::Error(format!("Set effect failed: {e:#}")));
                    }
                }
            }
        }
        WorkerCommand::EffectsSetAll(effects) => {
            if pal.model() != Some(MODEL_PAL2) {
                let _ = tx.send(WorkerEvent::Error(
                    "Effects commands require instax Pal 2 (FI054).".into(),
                ));
            } else {
                match pal.current_effects_set_all(&effects).await {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::Log(format!(
                            "Set {} effect slots",
                            effects.len()
                        )));
                    }
                    Err(e) => {
                        let _ =
                            tx.send(WorkerEvent::Error(format!("Set all effects failed: {e:#}")));
                    }
                }
            }
        }
        WorkerCommand::EffectsSetRemoteCapture(effect) => {
            if pal.model() != Some(MODEL_PAL2) {
                let _ = tx.send(WorkerEvent::Error(
                    "Effects commands require instax Pal 2 (FI054).".into(),
                ));
            } else {
                match pal.effects_set_remote_capture(effect).await {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::Log(format!(
                            "Remote-capture effect set to {}",
                            effect
                        )));
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::Error(format!(
                            "Set remote effect failed: {e:#}"
                        )));
                    }
                }
            }
        }
        WorkerCommand::EffectsInformation => {
            if pal.model() != Some(MODEL_PAL2) {
                let _ = tx.send(WorkerEvent::Error(
                    "Effects commands require instax Pal 2 (FI054).".into(),
                ));
            } else {
                match pal.effects_information_get().await {
                    Ok(r) => {
                        let _ = tx.send(WorkerEvent::Text {
                            title: "Effects information".into(),
                            lines: vec![format!("payload: {}", hex::encode(&r.payload))],
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::Error(format!("Effects info failed: {e:#}")));
                    }
                }
            }
        }
        WorkerCommand::CameraCommand { command, params } => {
            match pal.execute_camera_command(command, params).await {
                Ok(r) => {
                    let _ = tx.send(WorkerEvent::Log(format!(
                        "Camera command 0x{:02X} ok, payload={}",
                        command,
                        hex::encode(&r.payload)
                    )));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("Camera command failed: {e:#}")));
                }
            }
        }
        WorkerCommand::LedPattern {
            mode,
            time_ms,
            repeat,
            colors,
        } => {
            match pal
                .camera_led_pattern_setting(mode, time_ms, repeat, &colors)
                .await
            {
                Ok(payload) => {
                    let _ = tx.send(WorkerEvent::Log(format!(
                        "LED pattern sent: mode={} colours={} time={}ms repeat={} payload={}",
                        mode,
                        colors.len(),
                        time_ms,
                        repeat,
                        hex::encode(payload)
                    )));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("LED pattern failed: {e:#}")));
                }
            }
        }
        WorkerCommand::Raw { mode, typ, payload } => {
            let tx_hex = hex::encode(encode_request(mode, typ, &payload));
            match pal.request((mode, typ), &payload).await {
                Ok(r) => {
                    let lines = vec![
                        format!("TX: {}", tx_hex),
                        format!("RX: {}", hex::encode(&r.raw)),
                        format!("result: 0x{:02X} ({})", r.result, r.result_name()),
                        format!("payload: {}", hex::encode(&r.payload)),
                    ];
                    let _ = tx.send(WorkerEvent::Text {
                        title: format!("Raw {:02X} {:02X}", mode, typ),
                        lines,
                    });
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("Raw request failed: {e:#}")));
                }
            }
        }
        WorkerCommand::AdditionalCameraInfo => match pal.additional_camera_info().await {
            Ok(r) => match parse_additional_camera_info(&r.payload) {
                Ok(info) => {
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
                    let lines = crate::format_additional_info(&info, tf, flash, &r.payload);
                    let _ = tx.send(WorkerEvent::Text {
                        title: "Additional camera info".into(),
                        lines,
                    });
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!(
                        "Extra info parse failed: {e:#}"
                    )));
                }
            },
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Extra info failed: {e:#}")));
            }
        },
        WorkerCommand::SwInformation => match pal.sw_information().await {
            Ok(r) => match parse_sw_information(&r.payload) {
                Ok(sw) => {
                    let lines = crate::format_sw_info(&sw, &r.payload);
                    let _ = tx.send(WorkerEvent::Text {
                        title: "Software information".into(),
                        lines,
                    });
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("SW info parse failed: {e:#}")));
                }
            },
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("SW info failed: {e:#}")));
            }
        },
        WorkerCommand::ShutDown => match pal.shutdown().await {
            Ok(()) => {
                let _ = tx.send(WorkerEvent::Log("Shutdown request sent.".into()));
            }
            Err(e) => {
                let _ = tx.send(WorkerEvent::Error(format!("Shutdown failed: {e:#}")));
            }
        },
        WorkerCommand::Quit => {
            if *live {
                let _ = pal.live_view_stop().await;
            }
            let _ = tx.send(WorkerEvent::Stopped);
            return Ok(true);
        }
    }
    Ok(false)
}

async fn worker_loop(
    mut pal: InstaxPal,
    mut cmd_rx: mpsc::UnboundedReceiver<WorkerCommand>,
    tx: mpsc::UnboundedSender<WorkerEvent>,
) {
    let mut live = false;
    let mut frame_buf: Vec<u8> = Vec::new();
    {
        let tx_prog = tx.clone();
        device::set_progress_callback(Some(Box::new(move |label, pct| {
            let _ = tx_prog.send(WorkerEvent::Progress {
                label: label.to_string(),
                pct,
            });
        })));
    }
    let _ = tx.send(WorkerEvent::Log("Connected. Starting live view...".into()));
    let _ = refresh_camera_info(&mut pal, &tx).await;
    match pal.live_view_start().await {
        Ok(()) => {
            live = true;
            let _ = tx.send(WorkerEvent::LiveState(true));
            let _ = tx.send(WorkerEvent::Log("Live view running.".into()));
        }
        Err(e) => {
            let _ = tx.send(WorkerEvent::Error(format!("Live view start failed: {e:#}")));
        }
    }

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match handle_command(cmd, &mut pal, &tx, &mut live, &mut frame_buf).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Error(format!("{e:#}")));
                }
            }
        }
        if live {
            match pal.live_view_next_chunk().await {
                Ok(Some(chunk)) => {
                    frame_buf.extend_from_slice(&chunk.data);
                    if chunk.is_frame_end() {
                        match decode_jpeg_to_rgb(&frame_buf) {
                            Ok((w, h, rgb)) => {
                                let _ = tx.send(WorkerEvent::Frame(RgbFrame {
                                    width: w,
                                    height: h,
                                    rgb,
                                }));
                            }
                            Err(e) => {
                                let _ =
                                    tx.send(WorkerEvent::Error(format!("Preview decode: {e:#}")));
                            }
                        }
                        frame_buf.clear();
                    }
                }
                Ok(None) => tokio::time::sleep(Duration::from_millis(100)).await,
                Err(e) => {
                    live = false;
                    let _ = tx.send(WorkerEvent::LiveState(false));
                    let _ = tx.send(WorkerEvent::Error(format!("Live view stream error: {e:#}")));
                }
            }
        } else {
            match cmd_rx.recv().await {
                Some(cmd) => {
                    match handle_command(cmd, &mut pal, &tx, &mut live, &mut frame_buf).await {
                        Ok(true) => return,
                        Ok(false) => {}
                        Err(e) => {
                            let _ = tx.send(WorkerEvent::Error(format!("{e:#}")));
                        }
                    }
                }
                None => return,
            }
        }
    }
}

fn apply_event(state: &mut UiState, ev: WorkerEvent) {
    match ev {
        WorkerEvent::Status(s) => state.status = s,
        WorkerEvent::LiveState(on) => state.live = on,
        WorkerEvent::Frame(f) => {
            state.latest = Some(f);
            state.frames += 1;
            state.progress = None;
        }
        WorkerEvent::Log(m) => state.log(m),
        WorkerEvent::Error(m) => {
            state.log(format!("ERROR: {m}"));
        }
        WorkerEvent::Image {
            title,
            subtitle,
            rgb,
        } => {
            state.gallery = None;
            state.menu = None;
            state.modal = Some(ImageModal {
                title,
                subtitle,
                rgb,
            });
        }
        WorkerEvent::Text { title, lines } => {
            state.gallery = None;
            state.menu = None;
            state.text_modal = Some(TextModal { title, lines });
        }
        WorkerEvent::ImageManualInfo { media, count } => {
            if let Some(g) = state.gallery.as_mut() {
                if g.media == media {
                    g.count = Some(count);
                    g.loading = false;
                    if count == 0 {
                        g.index = 0;
                    } else if g.index >= count {
                        g.index = count - 1;
                    }
                }
            }
        }
        WorkerEvent::Progress { label, pct } => {
            state.progress = Some((label, pct));
        }
        WorkerEvent::Stopped => state.quit = true,
    }
}

fn render_image(frame: &mut Frame, area: Rect, img: &RgbFrame) {
    if area.width == 0 || area.height == 0 || img.width == 0 || img.height == 0 {
        return;
    }
    let buf = frame.buffer_mut();
    let cells_w = area.width as usize;
    let cells_h = area.height as usize;
    let max_pw = cells_w;
    let max_ph = cells_h * 2;
    if max_pw == 0 || max_ph == 0 {
        return;
    }
    let scale = (max_pw as f64 / img.width as f64).min(max_ph as f64 / img.height as f64);
    let ow = ((img.width as f64 * scale).round() as usize).clamp(1, max_pw);
    let oh = ((img.height as f64 * scale).round() as usize).clamp(1, max_ph);
    let ox = (max_pw - ow) / 2;
    let oy = (max_ph - oh) / 2;
    for cy in 0..cells_h {
        for cx in 0..cells_w {
            let px = cx;
            let top_y = cy * 2;
            let bot_y = top_y + 1;
            let sample = |py: usize| -> Option<(u8, u8, u8)> {
                if px >= ox && px < ox + ow && py >= oy && py < oy + oh {
                    let sx = (((px - ox) * img.width) / ow).min(img.width - 1);
                    let sy = (((py - oy) * img.height) / oh).min(img.height - 1);
                    let i = (sy * img.width + sx) * 3;
                    if i + 2 < img.rgb.len() {
                        return Some((img.rgb[i], img.rgb[i + 1], img.rgb[i + 2]));
                    }
                }
                None
            };
            let top = sample(top_y);
            let bot = sample(bot_y);
            let Some(cell) = buf.cell_mut((area.x + cx as u16, area.y + cy as u16)) else {
                continue;
            };
            if top.is_none() && bot.is_none() {
                cell.set_symbol(" ");
                cell.set_style(Style::default());
            } else {
                let t = top.unwrap_or((0, 0, 0));
                let b = bot.unwrap_or((0, 0, 0));
                cell.set_symbol("▀");
                cell.set_style(
                    Style::default()
                        .fg(Color::Rgb(t.0, t.1, t.2))
                        .bg(Color::Rgb(b.0, b.1, b.2)),
                );
            }
        }
    }
}

fn draw_ui(frame: &mut Frame, state: &UiState) {
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(5),
            Constraint::Length(1),
        ])
        .split(frame.area());

    // Header
    let batt = state
        .status
        .battery
        .as_ref()
        .map(|b| format!("{}% ({})", b.capacity, b.level_name()))
        .unwrap_or_else(|| "?".into());
    let cam = state
        .status
        .camera
        .as_ref()
        .map(|c| {
            format!(
                "{} pending={}",
                c.status_name(),
                c.auto_image_transfer_count
            )
        })
        .unwrap_or_else(|| "?".into());
    let shots = state
        .status
        .total_shots
        .map(|n| n.to_string())
        .unwrap_or_else(|| "?".into());
    let media = state
        .status
        .media
        .as_ref()
        .map(|m| format!("{} / {}", m.active_name(), m.valid_name()))
        .unwrap_or_else(|| "?".into());
    let header_line = Line::from(vec![
        Span::styled(
            format!(" {} ", state.model),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("serial={}  link={}  ", state.serial, state.link)),
        Span::styled(
            format!("battery={}  ", batt),
            Style::default().fg(Color::Yellow),
        ),
        Span::raw(format!("camera={}  shots={}  media={}", cam, shots, media)),
    ]);
    let header = Paragraph::new(header_line)
        .block(Block::default().borders(Borders::ALL).title(" INSTAX PAL "))
        .wrap(Wrap { trim: true });
    frame.render_widget(header, root[0]);

    // Main area: sidebar + preview
    let main = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(34), Constraint::Min(20)])
        .split(root[1]);

    let flash = state.status.flash.map(flash_name).unwrap_or("?");
    let progress_line = match &state.progress {
        Some((label, pct)) => Line::from(vec![
            Span::styled("Progress: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                format!("{} {}%", label, pct),
                Style::default().fg(Color::Cyan),
            ),
        ]),
        None => Line::from(""),
    };
    let sidebar_lines = vec![
        Line::from(vec![
            Span::styled("Live view: ", Style::default().fg(Color::DarkGray)),
            Span::raw(if state.live { "RUNNING" } else { "STOPPED" }),
        ]),
        progress_line,
        Line::from(format!("Frames: {}", state.frames)),
        Line::from(format!("Flash: {}", flash)),
        Line::from(""),
        Line::from(vec![
            Span::styled("Battery: ", Style::default().fg(Color::DarkGray)),
            Span::raw(batt.clone()),
        ]),
        Line::from(format!("Camera: {}", cam)),
        Line::from(format!("Total shots: {}", shots)),
        Line::from(format!("Media: {}", media)),
        Line::from(""),
        Line::from("Keys:"),
        Line::from("  m  all commands menu"),
        Line::from("  c  capture photo"),
        Line::from("  a  image auto-transfer pending"),
        Line::from("  g  gallery browser"),
        Line::from("  v  live view on/off"),
        Line::from("  f  cycle flash"),
        Line::from("  r  refresh status"),
        Line::from("  q  quit"),
    ];
    let sidebar = Paragraph::new(sidebar_lines)
        .block(Block::default().borders(Borders::ALL).title(" Status "))
        .wrap(Wrap { trim: true });
    frame.render_widget(sidebar, main[0]);

    let preview_title = if state.live {
        format!(" Live View — {} frames ", state.frames)
    } else {
        " Live View (stopped) ".into()
    };
    let preview_block = Block::default().borders(Borders::ALL).title(preview_title);
    let preview_inner = preview_block.inner(main[1]);
    frame.render_widget(preview_block, main[1]);
    if let Some(img) = &state.latest {
        render_image(frame, preview_inner, img);
    } else {
        let msg = if state.live {
            "Waiting for live-view frames..."
        } else {
            "Press v to start live view"
        };
        let p = Paragraph::new(msg)
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::DarkGray));
        let a = Rect::new(
            preview_inner.x,
            preview_inner.y + preview_inner.height / 2,
            preview_inner.width,
            1,
        );
        frame.render_widget(p, a);
    }

    // Logs
    let log_lines: Vec<Line> = state
        .logs
        .iter()
        .rev()
        .take(3)
        .rev()
        .map(|l| Line::from(l.clone()))
        .collect();
    let logs = Paragraph::new(log_lines)
        .block(Block::default().borders(Borders::ALL).title(" Log "))
        .wrap(Wrap { trim: true });
    frame.render_widget(logs, root[2]);

    // Footer
    let footer = Paragraph::new(" q quit | m menu (all commands) | c capture | a auto | g gallery | v live | f flash | r refresh ")
        .style(Style::default().fg(Color::Black).bg(Color::Gray));
    frame.render_widget(footer, root[3]);

    // Gallery modal
    if let Some(g) = &state.gallery {
        let area = centered_rect(68, 14, frame.area());
        frame.render_widget(Clear, area);
        let count_txt = match g.count {
            Some(n) => format!("{} photo(s)", n),
            None => "loading count...".into(),
        };
        let lines = vec![
            Line::from(vec![
                Span::raw("Media: "),
                Span::styled(
                    media_name(g.media),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(format!(
                "Image type: {} (t to cycle thumb/main/medium)",
                image_type_name(g.image_type)
            )),
            Line::from(format!("Count: {}", count_txt)),
            Line::from(format!("Selected index: {}", g.index)),
            Line::from(""),
            Line::from("↑/↓ index   ←/→ media   t image type"),
            Line::from("Enter transfer & view   A transfer all   r reload   Esc close"),
        ];
        let p = Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" Gallery "))
            .wrap(Wrap { trim: true });
        frame.render_widget(p, area);
    }

    // Image modal (capture / downloaded photo)
    if let Some(m) = &state.modal {
        let area = centered_rect(86, 80, frame.area());
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" {} — {} ", m.title, m.subtitle));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        render_image(frame, inner, &m.rgb);
        let hint = Paragraph::new(" Press Esc/Enter to close ")
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Black).bg(Color::Gray));
        if inner.height > 0 {
            frame.render_widget(
                hint,
                Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
            );
        }
    }

    // Text result modal
    if let Some(t) = &state.text_modal {
        let area = centered_rect(76, 60, frame.area());
        frame.render_widget(Clear, area);
        let lines: Vec<Line> = t.lines.iter().map(|l| Line::from(l.clone())).collect();
        let p = Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} — Esc/Enter close ", t.title)),
            )
            .wrap(Wrap { trim: false });
        frame.render_widget(p, area);
    }

    // Command menu
    if let Some(m) = &state.menu {
        let area = centered_rect(68, 88, frame.area());
        frame.render_widget(Clear, area);
        let inner_h = area.height.saturating_sub(2) as usize;
        let visible = inner_h.max(1);
        let start = if m.selected >= visible {
            m.selected + 1 - visible
        } else {
            0
        };
        let end = (start + visible).min(MENU_ITEMS.len());
        let mut lines = Vec::new();
        for idx in start..end {
            let (_, name) = MENU_ITEMS[idx];
            if idx == m.selected {
                lines.push(Line::from(vec![Span::styled(
                    format!("▶ {}", name),
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )]));
            } else {
                lines.push(Line::from(format!("  {}", name)));
            }
        }
        let p = Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Commands — ↑/↓ Enter Esc "),
        );
        frame.render_widget(p, area);
    }

    // Form editor modal
    if let Some(form) = &state.form {
        let area = centered_rect(78, 55, frame.area());
        frame.render_widget(Clear, area);
        let mut lines = Vec::new();
        for (i, field) in form.fields.iter().enumerate() {
            let focused = i == form.focus;
            let val_style = if focused {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Cyan)
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{:<15} ", field.label),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(format!("[{}]", field.value), val_style),
                if focused {
                    Span::raw(" ◀")
                } else {
                    Span::raw("")
                },
            ]));
            if focused {
                lines.push(Line::from(Span::styled(
                    format!("  hint: {}", field.hint),
                    Style::default().fg(Color::DarkGray),
                )));
            }
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Tab/↑/↓ field | Enter submit | Esc cancel | Ctrl-U clear field",
            Style::default().fg(Color::Gray),
        )));
        let p = Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ", form.title)),
            )
            .wrap(Wrap { trim: false });
        frame.render_widget(p, area);
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1]);
    horizontal[1]
}

fn parse_opt_u8(s: &str) -> Result<Option<u8>> {
    let t = s.trim();
    if t.is_empty() {
        Ok(None)
    } else {
        crate::parse_u8_auto(t)
            .map(Some)
            .map_err(anyhow::Error::msg)
    }
}
fn parse_opt_choice<F>(s: &str, f: F) -> Result<Option<u8>>
where
    F: Fn(&str) -> Result<u8>,
{
    let t = s.trim();
    if t.is_empty() {
        Ok(None)
    } else {
        f(t).map(Some)
    }
}
fn parse_space_u8s(s: &str) -> Result<Vec<u8>> {
    let t = s.replace(',', " ");
    let mut out = Vec::new();
    for tok in t.split_whitespace() {
        out.push(crate::parse_u8_auto(tok).map_err(anyhow::Error::msg)?);
    }
    Ok(out)
}
fn parse_param_value(s: &str) -> Result<u8> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("auto") {
        Ok(0)
    } else if t.eq_ignore_ascii_case("on") {
        Ok(1)
    } else if t.eq_ignore_ascii_case("off") {
        Ok(2)
    } else {
        crate::parse_u8_auto(t).map_err(anyhow::Error::msg)
    }
}

fn open_form(kind: FormKind, state: &mut UiState) {
    let mk = |label: &str, value: &str, hint: &str| FormField {
        label: label.into(),
        value: value.into(),
        hint: hint.into(),
    };
    let (title, fields) = match &kind {
        FormKind::SoundPlayStart => (
            "Sound: play start",
            vec![
                mk(
                    "category",
                    "1",
                    "0 startup, 1 voice shutter, 2 BGM, 3 warning",
                ),
                mk("number", "1", "1-based slot (voice 1..5, BGM 1..6)"),
                mk("repeat", "0", "repeat count"),
            ],
        ),
        FormKind::SoundRegister => (
            "Sound: register file",
            vec![
                mk("file path", "", "path to WAV/audio file"),
                mk("category", "1", "1 = voice shutter"),
                mk("number", "1", "1-based slot"),
            ],
        ),
        FormKind::ParameterRead => (
            "Parameter: read",
            vec![
                mk("parameter", "flash", "name or numeric id"),
                mk(
                    "factory",
                    "no",
                    "no = current setting, yes = factory setting",
                ),
            ],
        ),
        FormKind::ParameterWrite => (
            "Parameter: write",
            vec![
                mk("parameter", "flash", "name or numeric id"),
                mk("value", "0", "dt0 numeric value (or auto/on/off)"),
                mk("dt1", "", "optional second byte (e.g. language profile)"),
                mk("dt2", "", "optional third byte (e.g. volume)"),
                mk("dt3", "", "optional fourth byte (e.g. volume)"),
            ],
        ),
        FormKind::ImageAutoUploadInfo => (
            "Image auto-upload info",
            vec![mk("kind", "0", "info kind (0/1)")],
        ),
        FormKind::CameraLog => (
            "Camera log",
            vec![mk("clear", "no", "clear logs after reading? yes/no")],
        ),
        FormKind::UsbEnable => (
            "USB enable",
            vec![mk("status", "0", "0 = disabled, 1 = enabled")],
        ),
        FormKind::CameraSettingsGet => (
            "Camera settings get",
            vec![mk(
                "kind",
                "0",
                "0 favorite experience, 1 favorite slots, 2 media info",
            )],
        ),
        FormKind::IdentifyInformation => (
            "Identify information",
            vec![mk(
                "type",
                "1",
                "0 serial/SSID, 1 light-pen S/N, 2 brightness, 3 BT/MAC",
            )],
        ),
        FormKind::EffectsSet => (
            "Effects: copy slot",
            vec![
                mk("dst", "0", "destination slot"),
                mk("src", "1", "source slot"),
            ],
        ),
        FormKind::EffectsSetAll => (
            "Effects: set all slots",
            vec![mk("slots", "0 1 2 3 4 5", "space/comma separated bytes")],
        ),
        FormKind::EffectsSetRemoteCapture => (
            "Effects: remote-capture effect",
            vec![mk("effect", "0", "effect number")],
        ),
        FormKind::CameraCommand => (
            "Camera command",
            vec![
                mk(
                    "command",
                    "0",
                    "0 reset menu, 1 erase pic, 2 format media, 3 copy, 4 sound reset, 8 animation",
                ),
                mk("params", "", "up to 8 bytes, space separated"),
            ],
        ),
        FormKind::LedPattern => (
            "LED: RGB pattern (0x80 0x14)",
            vec![
                mk(
                    "mode",
                    "0",
                    "0 normal, 1 on-print, 2 on-print-complete, 3 pattern-switch",
                ),
                mk("time_ms", "1000", "ms per colour, 10..1000 (10 ms steps)"),
                mk("repeat", "255", "0..255; 0=once, 255=long"),
                mk(
                    "colors",
                    "red",
                    "names (red green blue cyan magenta yellow white black), #RRGGBB or R,G,B; space separated",
                ),
            ],
        ),
        FormKind::Raw => (
            "Raw SID request",
            vec![
                mk("mode", "0x00", "SID mode code (e.g. 0x00, 0x82)"),
                mk("type", "0x00", "SID type code"),
                mk("payload", "", "hex bytes (spaces allowed)"),
            ],
        ),
        FormKind::IntervalStart(_) => (
            "Interval: start",
            vec![
                mk(
                    "shooting_time",
                    "0",
                    "enum 0..3 (short: 6/15/30/60s, long: 15/30/45/60min)",
                ),
                mk("flash", "auto", "auto|on|off"),
                mk("format", "mini", "mini|mini_h|square|wide"),
                mk("exposure", "0", "0, +1/3, +2/3, +1, ... -2"),
                mk("voice", "0", "voice shutter sound 0..5 or 255"),
                mk("bgm", "0", "BGM 0..6"),
            ],
        ),
        FormKind::ShutDown => (
            "Shut down camera",
            vec![mk("confirm", "", "type yes to confirm shutdown")],
        ),
    };
    state.form = Some(FormState {
        title: title.into(),
        kind,
        fields,
        focus: 0,
    });
}

fn build_form_command(kind: &FormKind, values: &[String]) -> Result<WorkerCommand> {
    let vals = |i: usize| values.get(i).map(|s| s.trim()).unwrap_or("");
    match kind {
        FormKind::SoundPlayStart => {
            let category = crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?;
            let number = crate::parse_u8_auto(vals(1)).map_err(anyhow::Error::msg)?;
            let repeat = crate::parse_u8_auto(vals(2)).map_err(anyhow::Error::msg)?;
            if category == 1 && !(1..=5).contains(&number) {
                anyhow::bail!("voice shutter number must be 1..=5");
            }
            if category == 2 && !(1..=6).contains(&number) {
                anyhow::bail!("BGM number must be 1..=6");
            }
            Ok(WorkerCommand::SoundPlayStart {
                category,
                number,
                repeat,
            })
        }
        FormKind::SoundRegister => {
            let file = vals(0).to_string();
            if file.is_empty() {
                anyhow::bail!("file path is required");
            }
            let category = crate::parse_u8_auto(vals(1)).map_err(anyhow::Error::msg)?;
            let number = crate::parse_u8_auto(vals(2)).map_err(anyhow::Error::msg)?;
            if category == 1 && !(1..=5).contains(&number) {
                anyhow::bail!("voice shutter number must be 1..=5");
            }
            if category == 2 && !(1..=6).contains(&number) {
                anyhow::bail!("BGM number must be 1..=6");
            }
            Ok(WorkerCommand::SoundRegister {
                file,
                category,
                number,
            })
        }
        FormKind::ParameterRead => {
            let factory = match vals(1).to_ascii_lowercase().as_str() {
                "" | "no" | "false" | "0" => false,
                "yes" | "true" | "1" => true,
                other => anyhow::bail!("factory must be yes or no (got '{other}')"),
            };
            Ok(WorkerCommand::ParameterRead {
                id: crate::parse_param(vals(0))?,
                factory,
            })
        }
        FormKind::ParameterWrite => {
            let parse_opt_byte = |s: &str| -> Result<u8> {
                if s.trim().is_empty() {
                    Ok(0)
                } else {
                    crate::parse_u8_auto(s.trim()).map_err(anyhow::Error::msg)
                }
            };
            Ok(WorkerCommand::ParameterWrite {
                id: crate::parse_param(vals(0))?,
                dt: [
                    parse_param_value(vals(1))?,
                    parse_opt_byte(vals(2))?,
                    parse_opt_byte(vals(3))?,
                    parse_opt_byte(vals(4))?,
                ],
            })
        }
        FormKind::ImageAutoUploadInfo => Ok(WorkerCommand::ImageAutoUploadInfo(
            crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?,
        )),
        FormKind::CameraLog => {
            let clear = match vals(0).to_ascii_lowercase().as_str() {
                "" | "no" | "false" | "0" => false,
                "yes" | "true" | "1" => true,
                other => anyhow::bail!("clear must be yes or no (got '{other}')"),
            };
            Ok(WorkerCommand::CameraLog { clear })
        }
        FormKind::UsbEnable => Ok(WorkerCommand::UsbEnable(
            crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?,
        )),
        FormKind::CameraSettingsGet => Ok(WorkerCommand::CameraSettingsGet(
            crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?,
        )),
        FormKind::IdentifyInformation => Ok(WorkerCommand::IdentifyInformation(
            crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?,
        )),
        FormKind::EffectsSet => Ok(WorkerCommand::EffectsSet {
            dst: crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?,
            src: crate::parse_u8_auto(vals(1)).map_err(anyhow::Error::msg)?,
        }),
        FormKind::EffectsSetAll => Ok(WorkerCommand::EffectsSetAll(parse_space_u8s(vals(0))?)),
        FormKind::EffectsSetRemoteCapture => Ok(WorkerCommand::EffectsSetRemoteCapture(
            crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?,
        )),
        FormKind::CameraCommand => {
            let command = crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?;
            let bytes = parse_space_u8s(vals(1))?;
            if bytes.len() > 8 {
                anyhow::bail!("at most 8 parameters allowed");
            }
            let mut params = [0u8; 8];
            for (i, b) in bytes.iter().enumerate() {
                params[i] = *b;
            }
            Ok(WorkerCommand::CameraCommand { command, params })
        }
        FormKind::LedPattern => {
            let mode = crate::parse_led_mode(vals(0))?;
            let time_ms: u16 = if vals(1).is_empty() {
                1000
            } else {
                vals(1)
                    .parse::<u16>()
                    .map_err(|e| anyhow::anyhow!("invalid time_ms '{}': {e}", vals(1)))?
            };
            let repeat = if vals(2).is_empty() {
                255
            } else {
                crate::parse_u8_auto(vals(2)).map_err(anyhow::Error::msg)?
            };
            let colors = crate::parse_led_colors(vals(3))?;
            crate::protocol::build_led_pattern_payload(mode, time_ms, repeat, &colors)?;
            Ok(WorkerCommand::LedPattern {
                mode,
                time_ms,
                repeat,
                colors,
            })
        }
        FormKind::Raw => Ok(WorkerCommand::Raw {
            mode: crate::parse_u8_auto(vals(0)).map_err(anyhow::Error::msg)?,
            typ: crate::parse_u8_auto(vals(1)).map_err(anyhow::Error::msg)?,
            payload: crate::parse_hex_payload(vals(2))?,
        }),
        FormKind::IntervalStart(kind) => Ok(WorkerCommand::IntervalStart {
            kind: *kind,
            shooting_time: parse_opt_u8(vals(0))?,
            flash: parse_opt_choice(vals(1), crate::parse_flash)?,
            format: parse_opt_choice(vals(2), crate::parse_format)?,
            exposure: parse_opt_choice(vals(3), crate::parse_exposure)?,
            voice: parse_opt_u8(vals(4))?,
            bgm: parse_opt_u8(vals(5))?,
        }),
        FormKind::ShutDown => {
            if vals(0).eq_ignore_ascii_case("yes") {
                Ok(WorkerCommand::ShutDown)
            } else {
                anyhow::bail!("type 'yes' to confirm shutdown");
            }
        }
    }
}

fn open_gallery(state: &mut UiState, cmd_tx: &mpsc::UnboundedSender<WorkerCommand>) {
    state.gallery = Some(GalleryState {
        media: 0,
        image_type: 1,
        count: None,
        index: 0,
        loading: true,
    });
    let _ = cmd_tx.send(WorkerCommand::ImageManualInfo(0));
}

fn run_menu_item(
    item: MenuItem,
    state: &mut UiState,
    cmd_tx: &mpsc::UnboundedSender<WorkerCommand>,
) {
    match item {
        MenuItem::Capture => {
            state.log("Capture requested...");
            let _ = cmd_tx.send(WorkerCommand::Capture);
        }
        MenuItem::ImageAutoTransfer => {
            let _ = cmd_tx.send(WorkerCommand::ImageAutoTransfer);
        }
        MenuItem::Gallery => open_gallery(state, cmd_tx),
        MenuItem::Refresh => {
            let _ = cmd_tx.send(WorkerCommand::Refresh);
        }
        MenuItem::ToggleLive => {
            if state.live {
                let _ = cmd_tx.send(WorkerCommand::StopLive);
            } else {
                let _ = cmd_tx.send(WorkerCommand::StartLive);
            }
        }
        MenuItem::CycleFlash => {
            let _ = cmd_tx.send(WorkerCommand::CycleFlash);
        }
        MenuItem::SoundPlayStatus => {
            let _ = cmd_tx.send(WorkerCommand::SoundPlayStatus);
        }
        MenuItem::SoundPlayStart => open_form(FormKind::SoundPlayStart, state),
        MenuItem::SoundPlayStop => {
            let _ = cmd_tx.send(WorkerCommand::SoundPlayStop);
        }
        MenuItem::SoundRegister => open_form(FormKind::SoundRegister, state),
        MenuItem::SoundDownloadCancel => {
            let _ = cmd_tx.send(WorkerCommand::SoundDownloadCancel);
        }
        MenuItem::ParameterRead => open_form(FormKind::ParameterRead, state),
        MenuItem::ParameterReadAll => {
            let _ = cmd_tx.send(WorkerCommand::ParameterReadAll);
        }
        MenuItem::ParameterWrite => open_form(FormKind::ParameterWrite, state),
        MenuItem::SetDateTime => {
            let _ = cmd_tx.send(WorkerCommand::SetDateTime);
        }
        MenuItem::SupportFunctionInfo => {
            let _ = cmd_tx.send(WorkerCommand::SupportFunctionInfo);
        }
        MenuItem::ImageAutoUploadInfo => open_form(FormKind::ImageAutoUploadInfo, state),
        MenuItem::CameraLog => open_form(FormKind::CameraLog, state),
        MenuItem::UsbEnable => open_form(FormKind::UsbEnable, state),
        MenuItem::DeviceInfo => {
            let _ = cmd_tx.send(WorkerCommand::DeviceInfo);
        }
        MenuItem::CameraSettingsGet => open_form(FormKind::CameraSettingsGet, state),
        MenuItem::IdentifyInformation => open_form(FormKind::IdentifyInformation, state),
        MenuItem::IntervalShort => open_form(FormKind::IntervalStart(1), state),
        MenuItem::IntervalLong => open_form(FormKind::IntervalStart(0), state),
        MenuItem::IntervalStop => {
            let _ = cmd_tx.send(WorkerCommand::IntervalStop);
        }
        MenuItem::IntervalStatus => {
            let _ = cmd_tx.send(WorkerCommand::IntervalStatus);
        }
        MenuItem::EffectsGet => {
            let _ = cmd_tx.send(WorkerCommand::EffectsGetAll { default: false });
        }
        MenuItem::EffectsGetDefault => {
            let _ = cmd_tx.send(WorkerCommand::EffectsGetAll { default: true });
        }
        MenuItem::EffectsSet => open_form(FormKind::EffectsSet, state),
        MenuItem::EffectsSetAll => open_form(FormKind::EffectsSetAll, state),
        MenuItem::EffectsSetRemoteCapture => open_form(FormKind::EffectsSetRemoteCapture, state),
        MenuItem::EffectsInformation => {
            let _ = cmd_tx.send(WorkerCommand::EffectsInformation);
        }
        MenuItem::CameraCommand => open_form(FormKind::CameraCommand, state),
        MenuItem::LedPattern => open_form(FormKind::LedPattern, state),
        MenuItem::Raw => open_form(FormKind::Raw, state),
        MenuItem::AdditionalCameraInfo => {
            let _ = cmd_tx.send(WorkerCommand::AdditionalCameraInfo);
        }
        MenuItem::SwInformation => {
            let _ = cmd_tx.send(WorkerCommand::SwInformation);
        }
        MenuItem::ShutDown => open_form(FormKind::ShutDown, state),
    }
}

fn handle_key(key: KeyEvent, state: &mut UiState, cmd_tx: &mpsc::UnboundedSender<WorkerCommand>) {
    if key.kind != KeyEventKind::Press {
        return;
    }

    // Global quit shortcut
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        state.quit = true;
        let _ = cmd_tx.send(WorkerCommand::Quit);
        return;
    }

    // Form editor (highest priority)
    if state.form.is_some() {
        match key.code {
            KeyCode::Esc => {
                state.form = None;
            }
            KeyCode::Enter => {
                let form = state.form.clone().unwrap();
                let values: Vec<String> = form.fields.iter().map(|f| f.value.clone()).collect();
                match build_form_command(&form.kind, &values) {
                    Ok(cmd) => {
                        let _ = cmd_tx.send(cmd);
                        state.form = None;
                    }
                    Err(e) => state.log(format!("Input error: {e:#}")),
                }
            }
            KeyCode::Tab | KeyCode::Down => {
                if let Some(f) = state.form.as_mut() {
                    f.focus = (f.focus + 1) % f.fields.len();
                }
            }
            KeyCode::BackTab | KeyCode::Up => {
                if let Some(f) = state.form.as_mut() {
                    f.focus = if f.focus == 0 {
                        f.fields.len() - 1
                    } else {
                        f.focus - 1
                    };
                }
            }
            KeyCode::Backspace => {
                if let Some(f) = state.form.as_mut() {
                    if let Some(field) = f.fields.get_mut(f.focus) {
                        field.value.pop();
                    }
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(f) = state.form.as_mut() {
                    if let Some(field) = f.fields.get_mut(f.focus) {
                        field.value.clear();
                    }
                }
            }
            KeyCode::Char(ch)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                if let Some(f) = state.form.as_mut() {
                    if let Some(field) = f.fields.get_mut(f.focus) {
                        field.value.push(ch);
                    }
                }
            }
            _ => {}
        }
        return;
    }

    // Commands menu
    if state.menu.is_some() {
        match key.code {
            KeyCode::Esc => {
                state.menu = None;
            }
            KeyCode::Up => {
                if let Some(m) = state.menu.as_mut() {
                    if m.selected > 0 {
                        m.selected -= 1;
                    }
                }
            }
            KeyCode::Down => {
                if let Some(m) = state.menu.as_mut() {
                    if m.selected + 1 < MENU_ITEMS.len() {
                        m.selected += 1;
                    }
                }
            }
            KeyCode::Home => {
                if let Some(m) = state.menu.as_mut() {
                    m.selected = 0;
                }
            }
            KeyCode::End => {
                if let Some(m) = state.menu.as_mut() {
                    m.selected = MENU_ITEMS.len() - 1;
                }
            }
            KeyCode::Enter => {
                let item = state.menu.as_ref().map(|m| MENU_ITEMS[m.selected].0);
                state.menu = None;
                if let Some(item) = item {
                    run_menu_item(item, state, cmd_tx);
                }
            }
            _ => {}
        }
        return;
    }

    // Text result modal
    if state.text_modal.is_some() {
        if matches!(key.code, KeyCode::Esc | KeyCode::Enter) || key.code == KeyCode::Char('q') {
            state.text_modal = None;
        }
        return;
    }

    // Image result modal
    if state.modal.is_some() {
        if matches!(key.code, KeyCode::Esc | KeyCode::Enter) || key.code == KeyCode::Char('q') {
            state.modal = None;
        }
        return;
    }

    // Gallery browser
    let mut gallery_log: Option<String> = None;
    if let Some(g) = state.gallery.as_mut() {
        match key.code {
            KeyCode::Esc => state.gallery = None,
            KeyCode::Up => {
                if g.index > 0 {
                    g.index -= 1;
                }
            }
            KeyCode::Down => {
                if let Some(c) = g.count {
                    if g.index + 1 < c {
                        g.index += 1;
                    }
                } else {
                    g.index += 1;
                }
            }
            KeyCode::Left => {
                g.media = if g.media == 0 { 2 } else { g.media - 1 };
                g.index = 0;
                g.count = None;
                let _ = cmd_tx.send(WorkerCommand::ImageManualInfo(g.media));
            }
            KeyCode::Right => {
                g.media = (g.media + 1) % 3;
                g.index = 0;
                g.count = None;
                let _ = cmd_tx.send(WorkerCommand::ImageManualInfo(g.media));
            }
            KeyCode::Char('t') => {
                g.image_type = (g.image_type + 1) % 3;
                gallery_log = Some(format!("Image type: {}", image_type_name(g.image_type)));
            }
            KeyCode::Enter => {
                let media = g.media;
                let image_type = g.image_type;
                let index = g.index;
                let _ = cmd_tx.send(WorkerCommand::ImageManualTransfer {
                    media,
                    image_type,
                    index,
                });
                gallery_log = Some(format!(
                    "Fetching {} {} #{}...",
                    media_name(media),
                    image_type_name(image_type),
                    index
                ));
            }
            KeyCode::Char('A') => {
                let media = g.media;
                let image_type = g.image_type;
                let _ = cmd_tx.send(WorkerCommand::ImageManualTransferAll { media, image_type });
                gallery_log = Some(format!(
                    "Fetching all {} {} photos...",
                    media_name(media),
                    image_type_name(image_type)
                ));
            }
            KeyCode::Char('r') => {
                g.count = None;
                let _ = cmd_tx.send(WorkerCommand::ImageManualInfo(g.media));
            }
            _ => {}
        }
    }
    if state.gallery.is_some() {
        if let Some(msg) = gallery_log {
            state.log(msg);
        }
        return;
    }

    // Main screen shortcuts
    match key.code {
        KeyCode::Char('q') => {
            state.quit = true;
            let _ = cmd_tx.send(WorkerCommand::Quit);
        }
        KeyCode::Char('m') | KeyCode::Char('?') => {
            state.menu = Some(MenuState { selected: 0 });
        }
        KeyCode::Char('c') => {
            state.log("Capture requested...");
            let _ = cmd_tx.send(WorkerCommand::Capture);
        }
        KeyCode::Char('a') => {
            let _ = cmd_tx.send(WorkerCommand::ImageAutoTransfer);
        }
        KeyCode::Char('g') => {
            open_gallery(state, cmd_tx);
        }
        KeyCode::Char('v') => {
            if state.live {
                let _ = cmd_tx.send(WorkerCommand::StopLive);
            } else {
                let _ = cmd_tx.send(WorkerCommand::StartLive);
            }
        }
        KeyCode::Char('f') => {
            let _ = cmd_tx.send(WorkerCommand::CycleFlash);
        }
        KeyCode::Char('r') => {
            let _ = cmd_tx.send(WorkerCommand::Refresh);
        }
        _ => {}
    }
}

pub async fn run(pal: InstaxPal) -> Result<()> {
    device::set_quiet(true);
    let mut state = UiState::new(&pal);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel();
    let worker = tokio::spawn(worker_loop(pal, cmd_rx, evt_tx));

    let (key_tx, mut key_rx) = mpsc::unbounded_channel::<CEvent>();
    std::thread::spawn(move || {
        loop {
            match crossterm::event::read() {
                Ok(ev) => {
                    if key_tx.send(ev).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut terminal = ratatui::init();
    let result: Result<()> = async {
        loop {
            terminal.draw(|f| draw_ui(f, &state))?;
            tokio::select! {
                Some(ev) = key_rx.recv() => {
                    if let CEvent::Key(key) = ev { handle_key(key, &mut state, &cmd_tx); }
                }
                Some(ev) = evt_rx.recv() => {
                    apply_event(&mut state, ev);
                }
                _ = tokio::time::sleep(Duration::from_millis(60)) => {}
            }
            // Drain pending input/worker events without blocking.
            while let Ok(ev) = key_rx.try_recv() {
                if let CEvent::Key(key) = ev {
                    handle_key(key, &mut state, &cmd_tx);
                }
                if state.quit {
                    break;
                }
            }
            while let Ok(ev) = evt_rx.try_recv() {
                apply_event(&mut state, ev);
            }
            if state.quit {
                break;
            }
        }
        Ok(())
    }
    .await;

    ratatui::restore();
    let _ = cmd_tx.send(WorkerCommand::Quit);
    let _ = tokio::time::timeout(Duration::from_secs(3), worker).await;
    device::set_progress_callback(None);
    device::set_quiet(false);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample_state() -> UiState {
        let mut rgb = Vec::new();
        for y in 0..160 {
            for x in 0..120 {
                rgb.extend_from_slice(&[(x * 2) as u8, (y) as u8, 180]);
            }
        }
        let mut st = UiState {
            model: "FI026".into(),
            serial: "60105153".into(),
            link: "Bluetooth Classic SPP".into(),
            status: StatusSnapshot::default(),
            live: true,
            latest: Some(RgbFrame {
                width: 120,
                height: 160,
                rgb,
            }),
            frames: 42,
            logs: VecDeque::new(),
            modal: None,
            text_modal: None,
            gallery: None,
            menu: None,
            form: None,
            progress: None,
            quit: false,
        };
        st.log("Live view running.");
        st.status.battery = Some(BatteryInfo {
            level_info: 2,
            capacity: 50,
            charger_type: 255,
            charger_state: 5,
        });
        st.status.camera = Some(CameraStatus {
            battery_level_info: 2,
            battery_capacity: 50,
            auto_image_transfer_count: 3,
            charger_state: 5,
            camera_error: 0,
            camera_status: 0,
        });
        st.status.total_shots = Some(860);
        st.status.media = Some(MediaInfo {
            type_id: 2,
            active_media: 0,
            valid_media: 3,
            usb_valid: 0,
        });
        st.status.flash = Some(0);
        st
    }

    #[test]
    fn renders_main_ui_and_modals() {
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        let mut st = sample_state();
        terminal.draw(|f| draw_ui(f, &st)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("INSTAX PAL"));
        assert!(text.contains("Live View"));

        st.gallery = Some(GalleryState {
            media: 0,
            image_type: 1,
            count: Some(9),
            index: 2,
            loading: false,
        });
        terminal.draw(|f| draw_ui(f, &st)).unwrap();

        st.gallery = None;
        st.modal = Some(ImageModal {
            title: "Captured photo".into(),
            subtitle: "test.jpg".into(),
            rgb: st.latest.clone().unwrap(),
        });
        terminal.draw(|f| draw_ui(f, &st)).unwrap();

        st.modal = None;
        st.text_modal = Some(TextModal {
            title: "Sound status".into(),
            lines: vec!["status: ACCEPTABLE".into()],
        });
        terminal.draw(|f| draw_ui(f, &st)).unwrap();
        st.text_modal = None;

        st.menu = Some(MenuState { selected: 3 });
        terminal.draw(|f| draw_ui(f, &st)).unwrap();
        st.menu = None;

        open_form(FormKind::SoundPlayStart, &mut st);
        terminal.draw(|f| draw_ui(f, &st)).unwrap();
        let form = st.form.as_mut().unwrap();
        form.fields[0].value = "1".into();
        let cmd = build_form_command(
            &form.kind,
            &form
                .fields
                .iter()
                .map(|f| f.value.clone())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(matches!(
            cmd,
            WorkerCommand::SoundPlayStart {
                category: 1,
                number: 1,
                repeat: 0
            }
        ));

        // New audit forms build the correct worker commands.
        open_form(FormKind::ParameterWrite, &mut st);
        let form = st.form.as_ref().unwrap();
        let vals = vec![
            "volume".into(),
            "1".into(),
            "2".into(),
            "3".into(),
            "7".into(),
        ];
        let cmd = build_form_command(&form.kind, &vals).unwrap();
        assert!(matches!(
            cmd,
            WorkerCommand::ParameterWrite {
                id: 3,
                dt: [1, 2, 3, 7]
            }
        ));

        open_form(FormKind::ParameterRead, &mut st);
        let form = st.form.as_ref().unwrap();
        let cmd = build_form_command(&form.kind, &["flash".into(), "yes".into()]).unwrap();
        assert!(matches!(
            cmd,
            WorkerCommand::ParameterRead {
                id: 11,
                factory: true
            }
        ));

        open_form(FormKind::CameraLog, &mut st);
        let form = st.form.as_ref().unwrap();
        let cmd = build_form_command(&form.kind, &["no".into()]).unwrap();
        assert!(matches!(cmd, WorkerCommand::CameraLog { clear: false }));

        open_form(FormKind::EffectsSet, &mut st);
        let form = st.form.as_ref().unwrap();
        let cmd = build_form_command(&form.kind, &["0".into(), "5".into()]).unwrap();
        assert!(matches!(cmd, WorkerCommand::EffectsSet { dst: 0, src: 5 }));

        open_form(FormKind::LedPattern, &mut st);
        let form = st.form.as_ref().unwrap();
        let cmd = build_form_command(
            &form.kind,
            &["0".into(), "1000".into(), "255".into(), "red green".into()],
        )
        .unwrap();
        assert!(
            matches!(cmd, WorkerCommand::LedPattern { mode: 0, time_ms: 1000, repeat: 255, colors } if colors == vec![(255,0,0),(0,255,0)])
        );
        let bad = build_form_command(
            &form.kind,
            &["0".into(), "5".into(), "1".into(), "red".into()],
        );
        assert!(bad.is_err());
    }
}
