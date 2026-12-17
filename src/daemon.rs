//! Persistent Bluetooth connection daemon for instax-pal.
//!
//! `instax-pal connect` opens one RFCOMM/BLE connection to the camera and exposes it over
//! a per-user Unix socket. Other CLI invocations automatically proxy their protocol frames
//! through that socket, so the Bluetooth link stays connected between commands (important for
//! sound playback, live view, etc.).

use crate::transport::{Connection, LinkKind};
use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

pub fn socket_path() -> PathBuf {
    let uid = unsafe { libc::getuid() };
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(format!("instax-pal-{uid}.sock"))
}

/// Read one frame with the standard Instax length field at bytes 2..4.
/// Returns None on clean EOF before any bytes.
pub async fn read_one_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<Option<Vec<u8>>> {
    loop {
        if buf.len() >= 4 {
            let raw_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
            let zero_len_frame =
                raw_len == 0 && (buf[0..2] == [0x61, 0x42] || buf[0..2] == [0x41, 0x62]);
            let len = if zero_len_frame { 7 } else { raw_len };
            if len < 7 || len > 65535 {
                bail!("invalid frame length {} in proxy stream", raw_len);
            }
            if buf.len() >= len {
                let frame = buf[..len].to_vec();
                buf.drain(..len);
                return Ok(Some(frame));
            }
        }
        let mut tmp = [0u8; 4096];
        let n = reader.read(&mut tmp).await.context("read proxy frame")?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            bail!(
                "proxy stream closed with incomplete frame ({} bytes)",
                buf.len()
            );
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

pub async fn try_connect_proxy(addr: bluer::Address) -> Option<Connection> {
    let path = socket_path();
    let stream = UnixStream::connect(&path).await.ok()?;
    eprintln!("Using persistent connection daemon at {}", path.display());
    match Connection::from_unix_stream(stream, LinkKind::Spp, addr) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!(
                "warning: proxy socket connect failed ({e}); falling back to direct connection"
            );
            None
        }
    }
}

async fn handle_client(stream: UnixStream, conn: &mut Connection) -> Result<bool> {
    let (mut cr, mut cw) = stream.into_split();
    let mut rx = Vec::new();
    loop {
        let req = match read_one_frame(&mut cr, &mut rx).await {
            Ok(Some(req)) => req,
            Ok(None) => return Ok(true), // normal client disconnect
            Err(e) => {
                eprintln!("proxy client read error (keeping camera connection): {e}");
                return Ok(true);
            }
        };
        // Bluetooth-side errors are fatal for the daemon; client-side write errors are not.
        conn.send_frame(&req)
            .await
            .context("send request to camera")?;
        let resp = match conn.recv_frame().await {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("{e:#}");
                if msg.contains("timeout waiting for camera response") {
                    // Some unsupported query SIDs get no reply at all. Keep the camera
                    // connection open and just drop this client so a later request can work.
                    eprintln!("camera response timeout (keeping daemon connection): {msg}");
                    return Ok(true);
                }
                return Err(e).context("receive response from camera");
            }
        };
        if let Err(e) = cw.write_all(&resp).await {
            eprintln!(
                "proxy client disconnected while writing response (keeping camera connection): {e}"
            );
            return Ok(true);
        }
        if let Err(e) = cw.flush().await {
            eprintln!("proxy client flush error (keeping camera connection): {e}");
            return Ok(true);
        }
    }
}

/// Run the persistent connection daemon. The connection is created by the callback before the
/// Unix socket is announced.
pub async fn run_daemon<F, Fut>(make_connection: F) -> Result<()>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Connection>>,
{
    let path = socket_path();
    if let Ok(_stream) = UnixStream::connect(&path).await {
        bail!(
            "persistent connection daemon is already running at {}",
            path.display()
        );
    }
    let _ = std::fs::remove_file(&path);

    let mut conn = make_connection().await?;
    if let Ok(ms) = std::env::var("INSTAX_PAL_CAMERA_TIMEOUT_MS") {
        if let Ok(ms) = ms.parse::<u64>() {
            conn.set_recv_timeout(std::time::Duration::from_millis(ms));
        }
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    println!(
        "Persistent connection established (socket: {}).",
        path.display()
    );
    println!("Keep this process running; other instax-pal commands will reuse this connection.");
    println!("Press Ctrl-C to disconnect and exit.");

    let ctrl = tokio::signal::ctrl_c();
    tokio::pin!(ctrl);
    let mut result = Ok(());
    let mut keepalive = tokio::time::interval(std::time::Duration::from_secs(10));
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = &mut ctrl => {
                println!("\nDisconnecting...");
                break;
            }
            _ = keepalive.tick() => {
                // Keep the camera awake and the RFCOMM/BLE link alive while idle.
                let ping = crate::protocol::encode_request(
                    crate::protocol::sid::SUPPORT_FUNCTION_INFO.0,
                    crate::protocol::sid::SUPPORT_FUNCTION_INFO.1,
                    &[1],
                );
                if let Err(e) = conn.send_frame(&ping).await {
                    eprintln!("camera keepalive send error: {e:#}");
                    result = Err(e);
                    break;
                }
                if let Err(e) = conn.recv_frame().await {
                    eprintln!("camera keepalive receive error: {e:#}");
                    result = Err(e);
                    break;
                }
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted.context("accept proxy client")?;
                match handle_client(stream, &mut conn).await {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        eprintln!("camera connection error: {e:#}");
                        result = Err(e);
                        break;
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&path);
    result
}
