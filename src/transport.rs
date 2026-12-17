//! Bluetooth transports:
//! - instax Pal FI026 (Android/classic): plain RFCOMM SPP socket, channel 6 (same as the
//!   working Python script: socket(AF_BLUETOOTH, SOCK_STREAM, BTPROTO_RFCOMM) + connect).
//! - instax Pal 2 FI054: BLE GATT via BlueZ D-Bus.

use anyhow::{Context, Result, bail};
use bluer::{Adapter, Address, DiscoveryFilter, DiscoveryTransport, Uuid};
use futures::{StreamExt, pin_mut};
use std::collections::HashSet;
use std::str::FromStr;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const SPP_DEFAULT_CHANNEL: u8 = 6;
pub const BLE_SERVICE_UUID: &str = "70954782-2d83-473d-9e5f-81e1d02d5273";
pub const BLE_WRITE_UUID: &str = "70954783-2d83-473d-9e5f-81e1d02d5273";
pub const BLE_NOTIFY_UUID: &str = "70954784-2d83-473d-9e5f-81e1d02d5273";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Spp,
    Ble,
}

impl LinkKind {
    pub fn label(self) -> &'static str {
        match self {
            LinkKind::Spp => "Bluetooth Classic SPP",
            LinkKind::Ble => "BLE GATT",
        }
    }
}

pub struct Connection {
    reader: Box<dyn AsyncRead + Unpin + Send>,
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    rx: Vec<u8>,
    recv_timeout: Duration,
    pub kind: LinkKind,
    #[allow(dead_code)]
    pub address: Address,
}

impl Connection {
    fn from_parts(
        reader: Box<dyn AsyncRead + Unpin + Send>,
        writer: Box<dyn AsyncWrite + Unpin + Send>,
        kind: LinkKind,
        address: Address,
    ) -> Self {
        Self {
            reader,
            writer,
            rx: Vec::new(),
            recv_timeout: Duration::from_secs(20),
            kind,
            address,
        }
    }

    pub fn from_unix_stream(
        stream: tokio::net::UnixStream,
        kind: LinkKind,
        address: Address,
    ) -> Result<Self> {
        let (rh, wh) = stream.into_split();
        Ok(Self::from_parts(Box::new(rh), Box::new(wh), kind, address))
    }

    pub fn set_recv_timeout(&mut self, timeout: Duration) {
        self.recv_timeout = timeout;
    }

    pub async fn send_frame(&mut self, frame: &[u8]) -> Result<()> {
        self.writer.write_all(frame).await.context("write frame")?;
        self.writer.flush().await.context("flush frame")?;
        Ok(())
    }

    /// Read one complete application frame. Transport-level fragments (BLE notifications
    /// or SPP stream chunks) are reassembled using the 16-bit length field.
    pub async fn recv_frame(&mut self) -> Result<Vec<u8>> {
        loop {
            if self.rx.len() >= 4 {
                let raw_len = u16::from_be_bytes([self.rx[2], self.rx[3]]) as usize;
                // Some unsupported selector queries make the camera reply with a malformed
                // 7-byte frame whose length field is 0: "aB 00 00 mode type checksum".
                let zero_len_frame = raw_len == 0
                    && (self.rx[0..2] == [0x61, 0x42] || self.rx[0..2] == [0x41, 0x62]);
                let len = if zero_len_frame { 7 } else { raw_len };
                if len < 7 || len > 65535 {
                    bail!("invalid frame length {} in transport stream", raw_len);
                }
                if self.rx.len() >= len {
                    let frame = self.rx[..len].to_vec();
                    self.rx.drain(..len);
                    return Ok(frame);
                }
            }
            let mut tmp = [0u8; 4096];
            let n = tokio::time::timeout(self.recv_timeout, self.reader.read(&mut tmp))
                .await
                .context("timeout waiting for camera response")?
                .context("read from camera")?;
            if n == 0 {
                bail!("connection closed by camera");
            }
            self.rx.extend_from_slice(&tmp[..n]);
        }
    }
}

pub fn looks_like_instax_pal(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("instax")
        && (n.contains("instax-6") || n.contains("instax-c-a4") || n.contains("ble"))
}

pub fn infer_link_kind(name: &str, uuids: &HashSet<Uuid>) -> LinkKind {
    let n = name.to_ascii_lowercase();
    // Android/classic SPP interface (the one used by the working Linux script).
    if n.contains("android") {
        return LinkKind::Spp;
    }
    // IOS/BLE interface or Pal 2.
    if n.contains("ios") || n.contains("instax-c-a4") || n.contains("ble") {
        return LinkKind::Ble;
    }
    if let Ok(u) = Uuid::from_str(BLE_SERVICE_UUID) {
        if uuids.contains(&u) {
            return LinkKind::Ble;
        }
    }
    LinkKind::Spp
}

pub async fn open_adapter_named(name: Option<&str>) -> Result<Adapter> {
    let session = bluer::Session::new()
        .await
        .context("connect to BlueZ D-Bus (is bluetoothd running?)")?;
    let adapter = match name {
        Some(n) => session
            .adapter(n)
            .with_context(|| format!("get Bluetooth adapter {n}"))?,
        None => session
            .default_adapter()
            .await
            .context("get default Bluetooth adapter")?,
    };
    adapter
        .set_powered(true)
        .await
        .context("power on Bluetooth adapter")?;
    Ok(adapter)
}

pub async fn open_adapter() -> Result<Adapter> {
    open_adapter_named(None).await
}

pub async fn scan_devices(
    transport: Option<LinkKind>,
    duration: Duration,
    all: bool,
) -> Result<()> {
    let adapter = open_adapter().await?;
    let filter = DiscoveryFilter {
        transport: match transport {
            Some(LinkKind::Ble) => DiscoveryTransport::Le,
            Some(LinkKind::Spp) => DiscoveryTransport::BrEdr,
            None => DiscoveryTransport::Auto,
        },
        ..Default::default()
    };
    let _ = adapter.set_discovery_filter(filter).await;

    println!(
        "Scanning on adapter {} for {:?}...",
        adapter.name(),
        duration
    );
    let discover = adapter
        .discover_devices()
        .await
        .context("start discovery")?;
    pin_mut!(discover);
    let timer = tokio::time::sleep(duration);
    pin_mut!(timer);

    let mut seen = HashSet::new();
    let mut found = 0usize;
    loop {
        tokio::select! {
            evt = discover.next() => {
                let Some(evt) = evt else { break; };
                if let bluer::AdapterEvent::DeviceAdded(addr) = evt {
                    if !seen.insert(addr) { continue; }
                    let Ok(device) = adapter.device(addr) else { continue; };
                    let name = device.name().await.ok().flatten().unwrap_or_default();
                    let alias = device.alias().await.unwrap_or_default();
                    let disp = if !name.is_empty() { name.clone() } else { alias.clone() };
                    let uuids = device.uuids().await.ok().flatten().unwrap_or_default();
                    let relevant = looks_like_instax_pal(&disp) || looks_like_instax_pal(&name);
                    if !all && !relevant { continue; }
                    let rssi = device.rssi().await.ok().flatten();
                    let paired = device.is_paired().await.unwrap_or(false);
                    let connected = device.is_connected().await.unwrap_or(false);
                    let kind = infer_link_kind(if name.is_empty() { &alias } else { &name }, &uuids);
                    found += 1;
                    println!("{addr}  {:<28} rssi={:<7} paired={paired:<5} connected={connected:<5} hint={}",
                        if disp.is_empty() { "<unnamed>" } else { &disp },
                        rssi.map(|v| format!("{v} dBm")).unwrap_or_else(|| "-".into()),
                        match kind { LinkKind::Spp => "SPP/Android", LinkKind::Ble => "BLE" });
                }
            }
            _ = &mut timer => break,
        }
    }
    if found == 0 {
        println!("No matching devices found. Try --all or make sure the camera is on.");
    }
    Ok(())
}

pub async fn resolve_target(
    adapter: &Adapter,
    address: Option<&str>,
    forced: Option<LinkKind>,
) -> Result<(Address, LinkKind, String)> {
    if let Some(a) = address {
        let addr: Address = a
            .parse()
            .with_context(|| format!("invalid Bluetooth address: {a}"))?;
        let device = adapter.device(addr)?;
        let name = device.name().await.ok().flatten().unwrap_or_default();
        let alias = device.alias().await.unwrap_or_default();
        let name = if name.is_empty() { alias } else { name };
        let uuids = device.uuids().await.ok().flatten().unwrap_or_default();
        let kind = forced.unwrap_or_else(|| infer_link_kind(&name, &uuids));
        return Ok((addr, kind, name));
    }

    let mut candidates = Vec::new();
    for addr in adapter.device_addresses().await? {
        let Ok(device) = adapter.device(addr) else {
            continue;
        };
        let name = device.name().await.ok().flatten().unwrap_or_default();
        let alias = device.alias().await.unwrap_or_default();
        let name = if name.is_empty() { alias } else { name };
        if looks_like_instax_pal(&name) {
            let uuids = device.uuids().await.ok().flatten().unwrap_or_default();
            let kind = forced.unwrap_or_else(|| infer_link_kind(&name, &uuids));
            candidates.push((addr, name, kind));
        }
    }
    // Prefer the Android/SPP interface if both Android and IOS entries exist.
    if candidates.len() > 1 {
        let spp: Vec<_> = candidates
            .iter()
            .filter(|(_, n, k)| *k == LinkKind::Spp || n.to_ascii_lowercase().contains("android"))
            .cloned()
            .collect();
        if spp.len() == 1 {
            let (addr, name, kind) = spp[0].clone();
            return Ok((addr, kind, name));
        }
    }
    match candidates.len() {
        0 => bail!(
            "no Instax Pal found in BlueZ known devices. Use `scan`, pair the camera, or pass --address AA:BB:CC:DD:EE:FF"
        ),
        1 => {
            let (addr, name, kind) = candidates.remove(0);
            Ok((addr, kind, name))
        }
        _ => {
            eprintln!("Multiple Instax devices known; choose one with --address:");
            for (addr, name, kind) in candidates {
                eprintln!("  {addr}  {name}  ({})", kind.label());
            }
            bail!("ambiguous Bluetooth device")
        }
    }
}

pub async fn pair_device(adapter: &Adapter, address: Address, force: bool) -> Result<()> {
    if force {
        println!("Removing old pairing for {address}...");
        let _ = adapter.remove_device(address).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    } else {
        let device = adapter.device(address)?;
        if device.is_paired().await.unwrap_or(false) {
            println!("{address} is already paired (use `pair --force` to re-pair)");
            let _ = device.set_trusted(true).await;
            return Ok(());
        }
    }

    let session = bluer::Session::new()
        .await
        .context("connect to BlueZ D-Bus")?;
    use bluer::agent::{Agent, ReqResult, RequestAuthorization, RequestConfirmation};
    let agent = Agent {
        request_default: true,
        request_confirmation: Some(Box::new(|req: RequestConfirmation| {
            Box::pin(async move {
                println!(
                    "Bluetooth pairing confirmation: passkey {:06} for {} (auto-confirming)",
                    req.passkey, req.device
                );
                Ok(()) as ReqResult<()>
            })
        })),
        request_authorization: Some(Box::new(|req: RequestAuthorization| {
            Box::pin(async move {
                println!(
                    "Bluetooth pairing authorization request from {} (auto-accepting)",
                    req.device
                );
                Ok(()) as ReqResult<()>
            })
        })),
        authorize_service: Some(Box::new(|req: bluer::agent::AuthorizeService| {
            Box::pin(async move {
                println!(
                    "Bluetooth service authorization {} from {} (auto-accepting)",
                    req.service, req.device
                );
                Ok(()) as ReqResult<()>
            })
        })),
        ..Default::default()
    };
    let agent_handle = session
        .register_agent(agent)
        .await
        .context("register pairing agent")?;

    // Make sure the device object exists after a forced removal.
    if adapter.device(address).and_then(|d| Ok(d)).is_err()
        || !adapter.device_addresses().await?.contains(&address)
    {
        println!("Discovering {address} for pairing...");
        let discover = adapter
            .discover_devices()
            .await
            .context("start discovery for pairing")?;
        pin_mut!(discover);
        let deadline = tokio::time::sleep(Duration::from_secs(15));
        pin_mut!(deadline);
        loop {
            tokio::select! {
                evt = discover.next() => {
                    if let Some(bluer::AdapterEvent::DeviceAdded(a)) = evt {
                        if a == address { break; }
                    }
                }
                _ = &mut deadline => bail!("device {address} was not discovered within 15s"),
            }
        }
    }

    let device = adapter.device(address)?;
    println!("Pairing with {address} (confirm passkey if requested)...");
    match tokio::time::timeout(Duration::from_secs(45), device.pair()).await {
        Ok(Ok(())) => println!("Pairing successful"),
        Ok(Err(e)) => {
            drop(agent_handle);
            return Err(anyhow::anyhow!(e)).context("pair device");
        }
        Err(_) => {
            drop(agent_handle);
            bail!("pairing timed out (45s)");
        }
    }
    let _ = device.set_trusted(true).await;
    drop(agent_handle);
    Ok(())
}

pub async fn connect(
    adapter: &Adapter,
    address: Address,
    kind: LinkKind,
    channel: Option<u8>,
) -> Result<Connection> {
    match kind {
        LinkKind::Ble => connect_ble(adapter, address).await,
        LinkKind::Spp => connect_spp(address, channel).await,
    }
}

pub async fn connect_spp_direct(address: Address, channel: Option<u8>) -> Result<Connection> {
    connect_spp(address, channel).await
}

/// Simple Bluetooth Classic RFCOMM connection, matching the working Python script:
/// socket(AF_BLUETOOTH, SOCK_STREAM, BTPROTO_RFCOMM); connect((addr, 6)).
async fn connect_spp(address: Address, channel: Option<u8>) -> Result<Connection> {
    use bluer::rfcomm::Stream;

    let channel = channel.unwrap_or(SPP_DEFAULT_CHANNEL);
    println!("Opening RFCOMM SPP connection to {address} channel {channel}...");

    #[repr(C)]
    struct SockaddrRc {
        rc_family: u16,
        rc_bdaddr: [u8; 6],
        rc_channel: u8,
    }

    let mut bd = address.0;
    bd.reverse(); // sockaddr_rc stores address bytes reversed (same as Python/libbluetooth)

    let fd_res = tokio::task::spawn_blocking(move || -> std::io::Result<i32> {
        const AF_BLUETOOTH: i32 = 31;
        const BTPROTO_RFCOMM: i32 = 3;
        let s = unsafe { libc::socket(AF_BLUETOOTH, libc::SOCK_STREAM, BTPROTO_RFCOMM) };
        if s < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let sa = SockaddrRc {
            rc_family: AF_BLUETOOTH as u16,
            rc_bdaddr: bd,
            rc_channel: channel,
        };
        let r = unsafe {
            libc::connect(
                s,
                &sa as *const _ as *const libc::sockaddr,
                std::mem::size_of::<SockaddrRc>() as u32,
            )
        };
        if r < 0 {
            let e = std::io::Error::last_os_error();
            unsafe { libc::close(s) };
            return Err(e);
        }
        let flags = unsafe { libc::fcntl(s, libc::F_GETFL) };
        if flags >= 0 {
            unsafe { libc::fcntl(s, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        }
        Ok(s)
    })
    .await
    .context("RFCOMM connect task")?;

    let fd = match fd_res {
        Ok(fd) => fd,
        Err(e) => {
            if e.raw_os_error() == Some(libc::EACCES) {
                bail!(
                    "RFCOMM SPP connect failed: {e}. This usually means the camera rejected Bluetooth authentication (stale bonding/pairing key, or pairing confirmation not completed). Re-pair with `instax-pal --address {} --transport spp pair --force`. (No sudo/setcap is needed for this RFCOMM client.)",
                    address
                );
            }
            return Err(e).context("connect RFCOMM SPP");
        }
    };

    let stream = unsafe { Stream::from_raw_fd(fd) }.context("wrap RFCOMM socket")?;
    let (rh, wh) = stream.into_split();
    Ok(Connection::from_parts(
        Box::new(rh),
        Box::new(wh),
        LinkKind::Spp,
        address,
    ))
}

pub async fn connect_ble(adapter: &Adapter, address: Address) -> Result<Connection> {
    let device = adapter.device(address)?;
    let _ = device.set_trusted(true).await;

    let service_uuid = Uuid::from_str(BLE_SERVICE_UUID)?;
    let write_uuid = Uuid::from_str(BLE_WRITE_UUID)?;
    let notify_uuid = Uuid::from_str(BLE_NOTIFY_UUID)?;

    let mut last_err = None;
    let mut service = None;
    for attempt in 0..20 {
        if !device.is_connected().await.unwrap_or(false) {
            if attempt == 0 || attempt % 5 == 0 {
                println!("Connecting BLE to {address}...");
            }
            match device.connect().await {
                Ok(()) => {}
                Err(e) => {
                    last_err = Some(anyhow::anyhow!(e));
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
            }
        }
        match device.services().await {
            Ok(services) => {
                for svc in services {
                    if svc.uuid().await.ok() == Some(service_uuid) {
                        service = Some(svc);
                        break;
                    }
                }
                if service.is_some() {
                    break;
                }
                last_err = Some(anyhow::anyhow!("BLE service {BLE_SERVICE_UUID} not found"));
            }
            Err(e) => last_err = Some(anyhow::anyhow!(e)),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let service = service
        .ok_or_else(|| last_err.unwrap_or_else(|| anyhow::anyhow!("BLE service not found")))?;

    let mut write_char = None;
    let mut notify_char = None;
    for ch in service.characteristics().await? {
        let u = ch.uuid().await?;
        if u == write_uuid {
            write_char = Some(ch.clone());
        }
        if u == notify_uuid {
            notify_char = Some(ch);
        }
    }
    let write_char = write_char.context("BLE write characteristic not found")?;
    let notify_char = notify_char.context("BLE notify characteristic not found")?;

    let reader = notify_char
        .notify_io()
        .await
        .context("acquire BLE notifications")?;
    let writer = write_char.write_io().await.context("acquire BLE writer")?;
    println!("BLE MTU: notify={} write={}", reader.mtu(), writer.mtu());
    Ok(Connection::from_parts(
        Box::new(reader),
        Box::new(writer),
        LinkKind::Ble,
        address,
    ))
}
