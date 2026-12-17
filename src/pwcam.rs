//! Parent-side handle for the PipeWire virtual camera helper process.

use anyhow::{Context, Result};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};

pub struct PipeWireCam {
    child: Child,
    stdin: ChildStdin,
}

impl PipeWireCam {
    pub async fn start(name: &str, media_name: &str) -> Result<Self> {
        let exe = std::env::current_exe().context("locate current executable")?;
        let mut child = Command::new(exe)
            .arg("__pwcam-helper")
            .arg("--name")
            .arg(name)
            .arg("--media-name")
            .arg(media_name)
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .context("start PipeWire camera helper")?;
        let stdin = child
            .stdin
            .take()
            .context("PipeWire helper stdin missing")?;
        Ok(Self { child, stdin })
    }

    pub async fn send_frame(&mut self, w: u32, h: u32, rgb: &[u8]) -> Result<()> {
        let mut header = [0u8; 12];
        header[0..4].copy_from_slice(&w.to_be_bytes());
        header[4..8].copy_from_slice(&h.to_be_bytes());
        header[8..12].copy_from_slice(&(rgb.len() as u32).to_be_bytes());
        self.stdin
            .write_all(&header)
            .await
            .context("write PipeWire frame header")?;
        self.stdin
            .write_all(rgb)
            .await
            .context("write PipeWire frame data")?;
        self.stdin.flush().await.ok();
        Ok(())
    }

    pub async fn stop(mut self) {
        let _ = self.stdin.shutdown().await;
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

/// Helper process entry point: create the PipeWire camera node and feed it frames received on stdin.
pub fn run_helper(name: &str, media_name: &str) -> Result<()> {
    use pipewire_vircam::{Camera, Config, Format, Mode, State};
    use std::io::Read;
    use std::sync::{Arc, Mutex};

    let shared: Arc<Mutex<Option<crate::video::RgbFrame>>> = Arc::new(Mutex::new(None));
    let shared_reader = shared.clone();

    let config = Config {
        name: name.to_string(),
        media_name: media_name.to_string(),
        modes: vec![
            Mode {
                width: 640,
                height: 480,
                fps: vec![15, 30],
                formats: Format::all().to_vec(),
            },
            Mode {
                width: 320,
                height: 240,
                fps: vec![15, 30],
                formats: Format::all().to_vec(),
            },
            Mode {
                width: 120,
                height: 160,
                fps: vec![15, 30],
                formats: Format::all().to_vec(),
            },
        ],
        max_buffers: 4,
    };
    let cam = Camera::new(config).context("create PipeWire camera")?;

    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut header = [0u8; 12];
        loop {
            if let Err(_) = stdin.read_exact(&mut header) {
                break;
            }
            let w = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
            let h = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
            let len = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
            let mut rgb = vec![0u8; len];
            if stdin.read_exact(&mut rgb).is_err() {
                break;
            }
            if w > 0 && h > 0 && rgb.len() == w * h * 3 {
                if let Ok(mut slot) = shared_reader.lock() {
                    *slot = Some(crate::video::RgbFrame {
                        width: w,
                        height: h,
                        rgb,
                    });
                }
            }
        }
    });

    println!(
        "PipeWire virtual camera registered: {} (node.name={})",
        media_name, name
    );
    cam.on_state(|st| match st {
        State::Paused { .. } => eprintln!("PipeWire camera: consumer connected"),
        State::Streaming { .. } => {}
        State::Disconnected { .. } => {
            eprintln!("PipeWire camera: consumer disconnected (node remains available)")
        }
    })
    .on_negotiated(|neg| {
        eprintln!(
            "PipeWire camera negotiated: {} {:?} {}x{} @ {:.0}fps",
            neg.format,
            neg.format,
            neg.width,
            neg.height,
            neg.fps()
        );
    })
    .run(move |frame, neg| {
        let guard = shared.lock().ok();
        let latest = guard.as_ref().and_then(|g| g.as_ref());
        crate::video::fill_pipewire_frame(frame, neg, latest);
    })
    .map_err(|e| anyhow::anyhow!("PipeWire camera loop: {e}"))?;
    Ok(())
}
