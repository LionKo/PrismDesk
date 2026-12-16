//! Zero-config LAN UDP host discovery & Wake-on-LAN (WOL) helper.
//!
//! - **Host responder**: listens on UDP `47988` (configurable; `0` for tests) alongside
//!   GameStream listeners, answering `PRISMDESK_LAN_V1` pings with non-sensitive metadata
//!   (`hostname`, `unique_id`, `cert_fingerprint`, `https_port`, `mac`) under per-source
//!   rate limiting.
//! - **Client scanner**: sends broadcast probes across active IPv4 interfaces with strict
//!   anti-flooding budgets (3s window, 4096 total datagrams, 16 per source IP, 256 peers max,
//!   self IP/MAC filtering).
//! - **Wake-on-LAN**: sends standard 102-byte magic packets (`6x 0xFF` + `16x MAC`).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub const LAN_DISCOVERY_PORT: u16 = 47988;
pub const LAN_DISCOVERY_MAGIC: &str = "PRISMDESK_LAN_V1";

const MAX_SCAN_DATAGRAMS: usize = 4096;
const MAX_DATAGRAMS_PER_SOURCE: usize = 16;
const MAX_DISCOVERED_PEERS: usize = 256;
const MAX_PACKET_BYTES: usize = 1400;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LanPingPacket {
    magic: String,
    op: String,
    nonce: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LanPongPacket {
    magic: String,
    op: String,
    nonce: String,
    hostname: String,
    unique_id: String,
    cert_fingerprint: String,
    https_port: u16,
    #[serde(default)]
    mac: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredLanHost {
    pub ip: String,
    pub hostname: String,
    pub unique_id: String,
    pub cert_fingerprint: String,
    pub https_port: u16,
    pub mac: String,
    pub rtt_ms: u32,
}

#[derive(Debug, Clone)]
pub struct LanResponderIdentity {
    pub hostname: String,
    pub unique_id: String,
    pub cert_fingerprint: String,
    pub https_port: u16,
    pub mac: String,
}

/// Validates and parses a MAC address string (`AA:BB:CC:DD:EE:FF` or `AA-BB-CC-DD-EE-FF`) into 6 bytes.
pub fn parse_mac_address(raw: &str) -> Result<[u8; 6], String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| *c != ':' && *c != '-' && *c != '.')
        .collect();
    if cleaned.len() != 12 || !cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("invalid MAC address: '{raw}'"));
    }
    let mut mac = [0u8; 6];
    for i in 0..6 {
        mac[i] = u8::from_str_radix(&cleaned[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("invalid MAC hex byte in '{raw}'"))?;
    }
    if mac == [0u8; 6] || mac == [0xFFu8; 6] {
        return Err("MAC address cannot be all-zero or broadcast".to_string());
    }
    Ok(mac)
}

/// Builds a standard 102-byte Wake-on-LAN magic packet (`6x 0xFF` followed by 16 repetitions of `mac`).
pub fn build_wol_magic_packet(mac: &[u8; 6]) -> [u8; 102] {
    let mut pkt = [0u8; 102];
    pkt[..6].fill(0xFF);
    for i in 0..16 {
        let start = 6 + i * 6;
        pkt[start..start + 6].copy_from_slice(mac);
    }
    pkt
}

/// Sends a Wake-on-LAN magic packet to the given MAC address across local IPv4 interfaces
/// (UDP broadcast port 9).
pub fn send_wake_on_lan(mac_str: &str) -> Result<(), String> {
    let mac = parse_mac_address(mac_str)?;
    let packet = build_wol_magic_packet(&mac);
    let mut sent_any = false;
    let mut last_err = None;

    let mut bind_ips = collect_local_ipv4_addrs();
    bind_ips.push(Ipv4Addr::UNSPECIFIED);

    for ip in bind_ips {
        let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(ip, 0)) else {
            continue;
        };
        if sock.set_broadcast(true).is_err() {
            continue;
        }
        match sock.send_to(&packet, SocketAddrV4::new(Ipv4Addr::BROADCAST, 9)) {
            Ok(_) => sent_any = true,
            Err(e) => last_err = Some(e.to_string()),
        }
    }
    if sent_any {
        Ok(())
    } else {
        Err(last_err.unwrap_or_else(|| "failed to send Wake-on-LAN magic packet".to_string()))
    }
}

/// Best-effort enumeration of local non-loopback IPv4 addresses via UDP route probes / OS APIs.
pub fn collect_local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut addrs = HashSet::new();
    #[cfg(windows)]
    {
        if let Ok(output) = std::process::Command::new("ipconfig").output() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                if let Some((_, rhs)) = line.split_once(':') {
                    let candidate = rhs.trim().trim_end_matches("(Preferred)").trim();
                    if let Ok(ip) = candidate.parse::<Ipv4Addr>() {
                        if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() {
                            addrs.insert(ip);
                        }
                    }
                }
            }
        }
    }
    // Always include default outbound interface IP via unconnected UDP connect probe
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.0.2.1:80").is_ok() {
            if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                let ip = *v4.ip();
                if !ip.is_loopback() && !ip.is_unspecified() {
                    addrs.insert(ip);
                }
            }
        }
    }
    addrs.into_iter().collect()
}

/// Best-effort primary non-virtual physical MAC address string for WOL advertisement.
pub fn detect_primary_mac() -> String {
    #[cfg(windows)]
    {
        if let Ok(output) = std::process::Command::new("getmac")
            .args(["/FO", "CSV", "/NH"])
            .output()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let first = line.split(',').next().unwrap_or("").trim().trim_matches('"');
                if parse_mac_address(first).is_ok() {
                    return first.replace('-', ":").to_ascii_uppercase();
                }
            }
        }
    }
    String::new()
}

/// Spawns an asynchronous UDP responder answering `PRISMDESK_LAN_V1` pings until `shutdown_rx` fires.
pub async fn spawn_lan_discovery_responder(
    port: u16,
    identity: LanResponderIdentity,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(u16, tokio::task::JoinHandle<()>), String> {
    let sock = tokio::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port))
        .await
        .map_err(|e| format!("LAN discovery UDP bind({port}) failed: {e}"))?;
    let bound_port = sock
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(port);

    let handle = tokio::spawn(async move {
        let mut buf = [0u8; MAX_PACKET_BYTES];
        let mut rate_map: HashMap<IpAddr, (Instant, u32)> = HashMap::new();
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                recv = sock.recv_from(&mut buf) => {
                    let Ok((n, peer)) = recv else { continue };
                    if n == 0 || n > MAX_PACKET_BYTES {
                        continue;
                    }
                    // Rate limit per source IP: max 8 replies per 2 seconds.
                    let now = Instant::now();
                    let entry = rate_map.entry(peer.ip()).or_insert((now, 0));
                    if now.saturating_duration_since(entry.0) >= Duration::from_secs(2) {
                        *entry = (now, 0);
                    }
                    if entry.1 >= 8 {
                        continue;
                    }
                    entry.1 += 1;
                    if rate_map.len() > 512 {
                        rate_map.retain(|_, (t, _)| now.saturating_duration_since(*t) < Duration::from_secs(10));
                    }

                    let Ok(ping) = serde_json::from_slice::<LanPingPacket>(&buf[..n]) else {
                        continue;
                    };
                    if ping.magic != LAN_DISCOVERY_MAGIC || ping.op != "ping" || ping.nonce.len() > 64 {
                        continue;
                    }
                    let pong = LanPongPacket {
                        magic: LAN_DISCOVERY_MAGIC.to_string(),
                        op: "pong".to_string(),
                        nonce: ping.nonce,
                        hostname: identity.hostname.clone(),
                        unique_id: identity.unique_id.clone(),
                        cert_fingerprint: identity.cert_fingerprint.clone(),
                        https_port: identity.https_port,
                        mac: identity.mac.clone(),
                    };
                    if let Ok(payload) = serde_json::to_vec(&pong) {
                        let _ = sock.send_to(&payload, peer).await;
                    }
                }
            }
        }
    });
    Ok((bound_port, handle))
}

/// Budget-bounded LAN UDP discovery scan across active IPv4 interfaces.
///
/// `target_addrs` allows deterministic unit testing against `127.0.0.1:<port>` while production
/// callers pass `None` to broadcast to `255.255.255.255:47988`.
pub fn discover_lan_hosts(
    timeout_ms: u64,
    port: u16,
    override_target: Option<SocketAddrV4>,
    exclude_self_unique_id: Option<&str>,
) -> Vec<DiscoveredLanHost> {
    let clamped_timeout = Duration::from_millis(timeout_ms.clamp(150, 3000));
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let ping = LanPingPacket {
        magic: LAN_DISCOVERY_MAGIC.to_string(),
        op: "ping".to_string(),
        nonce: nonce.clone(),
    };
    let Ok(ping_bytes) = serde_json::to_vec(&ping) else {
        return Vec::new();
    };

    let local_ips: HashSet<Ipv4Addr> = collect_local_ipv4_addrs().into_iter().collect();
    let mut sockets: Vec<UdpSocket> = Vec::new();
    let target = override_target.unwrap_or_else(|| SocketAddrV4::new(Ipv4Addr::BROADCAST, port));

    if override_target.is_some() {
        if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)) {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(60)));
            let _ = sock.send_to(&ping_bytes, target);
            sockets.push(sock);
        }
    } else {
        let mut bind_list: Vec<Ipv4Addr> = local_ips.iter().copied().collect();
        bind_list.push(Ipv4Addr::UNSPECIFIED);
        for bind_ip in bind_list {
            let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(bind_ip, 0)) else {
                continue;
            };
            let _ = sock.set_broadcast(true);
            let _ = sock.set_read_timeout(Some(Duration::from_millis(50)));
            if sock.send_to(&ping_bytes, target).is_ok() {
                sockets.push(sock);
            }
        }
    }

    if sockets.is_empty() {
        return Vec::new();
    }

    let started = Instant::now();
    let mut total_datagrams = 0usize;
    let mut per_source_counts: HashMap<IpAddr, usize> = HashMap::new();
    let mut discovered_by_key: HashMap<String, DiscoveredLanHost> = HashMap::new();
    let mut buf = [0u8; MAX_PACKET_BYTES];

    while started.elapsed() < clamped_timeout
        && total_datagrams < MAX_SCAN_DATAGRAMS
        && discovered_by_key.len() < MAX_DISCOVERED_PEERS
    {
        for sock in &sockets {
            if started.elapsed() >= clamped_timeout || total_datagrams >= MAX_SCAN_DATAGRAMS {
                break;
            }
            match sock.recv_from(&mut buf) {
                Ok((n, peer)) => {
                    total_datagrams += 1;
                    let src_count = per_source_counts.entry(peer.ip()).or_insert(0);
                    *src_count += 1;
                    if *src_count > MAX_DATAGRAMS_PER_SOURCE {
                        continue;
                    }
                    if override_target.is_none() {
                        if let IpAddr::V4(v4) = peer.ip() {
                            if local_ips.contains(&v4) || v4.is_loopback() {
                                continue;
                            }
                        }
                    }
                    let Ok(pong) = serde_json::from_slice::<LanPongPacket>(&buf[..n]) else {
                        continue;
                    };
                    if pong.magic != LAN_DISCOVERY_MAGIC
                        || pong.op != "pong"
                        || pong.nonce != nonce
                        || pong.hostname.is_empty()
                        || pong.hostname.len() > 128
                        || pong.unique_id.len() > 128
                        || pong.cert_fingerprint.len() > 128
                    {
                        continue;
                    }
                    if let Some(self_uid) = exclude_self_unique_id {
                        if !self_uid.is_empty() && pong.unique_id == self_uid {
                            continue;
                        }
                    }
                    let key = if !pong.unique_id.is_empty() {
                        pong.unique_id.clone()
                    } else {
                        peer.ip().to_string()
                    };
                    let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                    discovered_by_key
                        .entry(key)
                        .or_insert_with(|| DiscoveredLanHost {
                            ip: peer.ip().to_string(),
                            hostname: pong.hostname,
                            unique_id: pong.unique_id,
                            cert_fingerprint: pong.cert_fingerprint,
                            https_port: if pong.https_port == 0 {
                                47984
                            } else {
                                pong.https_port
                            },
                            mac: pong.mac,
                            rtt_ms,
                        });
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(_) => {
                    total_datagrams += 1;
                }
            }
        }
    }

    let mut out: Vec<DiscoveredLanHost> = discovered_by_key.into_values().collect();
    out.sort_by(|a, b| a.hostname.cmp(&b.hostname).then(a.ip.cmp(&b.ip)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wol_magic_packet_parses_mac_and_encodes_102_bytes() {
        let mac = parse_mac_address("AA-BB-CC-11-22-33").expect("valid mac");
        assert_eq!(mac, [0xAA, 0xBB, 0xCC, 0x11, 0x22, 0x33]);
        assert!(parse_mac_address("00:00:00:00:00:00").is_err());
        assert!(parse_mac_address("FF:FF:FF:FF:FF:FF").is_err());
        assert!(parse_mac_address("not-a-mac").is_err());

        let pkt = build_wol_magic_packet(&mac);
        assert_eq!(pkt.len(), 102);
        assert_eq!(&pkt[..6], &[0xFF; 6]);
        for i in 0..16 {
            assert_eq!(&pkt[6 + i * 6..12 + i * 6], &mac);
        }
    }

    #[tokio::test]
    async fn lan_discovery_responder_and_scanner_loopback_roundtrip() {
        let (tx, rx) = watch::channel(false);
        let identity = LanResponderIdentity {
            hostname: "TEST-HOST-PC".to_string(),
            unique_id: "uid-test-123".to_string(),
            cert_fingerprint: "SHA256:AABBCCDD".to_string(),
            https_port: 47984,
            mac: "AA:BB:CC:11:22:33".to_string(),
        };
        let (port, handle) = spawn_lan_discovery_responder(0, identity, rx)
            .await
            .expect("spawn responder");

        let found = tokio::task::spawn_blocking(move || {
            discover_lan_hosts(
                300,
                port,
                Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)),
                None,
            )
        })
        .await
        .unwrap();

        let _ = tx.send(true);
        let _ = handle.await;

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].hostname, "TEST-HOST-PC");
        assert_eq!(found[0].unique_id, "uid-test-123");
        assert_eq!(found[0].cert_fingerprint, "SHA256:AABBCCDD");
        assert_eq!(found[0].mac, "AA:BB:CC:11:22:33");
    }
}
