//! Route discovery is advisory. Missing pongs never veto a connection or change its bitrate.
use super::*;
use crate::models::{AppConfig, NetworkProviderMode, TailscalePeer};
use crate::network;
use prismdesk_client::gamestream::PersistentMtlsSession;
use std::net::Ipv4Addr;
use std::time::Instant;

fn log(message: String) {
    logger::log_entry(
        LogLevel::Info,
        LogComponent::Network,
        "prismdesk::route",
        message,
    );
}

fn idle_target<'a>(cfg: &'a AppConfig, peers: &[TailscalePeer]) -> Option<&'a str> {
    cfg.recent_hosts.iter().map(String::as_str).find(|ip| {
        is_tailscale_ip(ip)
            && cfg
                .paired_hosts
                .iter()
                .any(|p| p.host_ip == *ip && !p.cert_fingerprint.is_empty())
            && peers
                .iter()
                .any(|p| !p.is_self && p.online && p.tailscale_ip == *ip)
    })
}

pub(crate) fn spawn_idle_keepalive() {
    let _ = thread::Builder::new()
        .name("prismdesk-idle-route".into())
        .spawn(|| {
            thread::sleep(Duration::from_secs(3));
            loop {
                let cfg = config::get_config_snapshot();
                let idle = || {
                    CONNECT_IN_PROGRESS.try_lock().is_ok()
                        && session::list_active_sessions().is_empty()
                };
                if cfg.network_provider != NetworkProviderMode::DirectLan
                    && cfg.recent_hosts.iter().any(|ip| is_tailscale_ip(ip))
                    && idle()
                {
                    if let Some(peers) = network::online_peers(&cfg) {
                        if let Some(ip) = idle_target(&cfg, &peers) {
                            if idle() {
                                let _ = network::probe_peer_sync(ip, true);
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_secs(25));
            }
        });
}

fn cached_lan_discovery_hosts() -> Vec<prismdesk_host::lan_discovery::DiscoveredLanHost> {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<(Instant, Vec<prismdesk_host::lan_discovery::DiscoveredLanHost>)>> =
        OnceLock::new();
    let lock = CACHE.get_or_init(|| {
        Mutex::new((
            Instant::now() - Duration::from_secs(60),
            Vec::new(),
        ))
    });
    if let Ok(guard) = lock.lock() {
        if guard.0.elapsed() < Duration::from_secs(15) {
            return guard.1.clone();
        }
    }
    let found = prismdesk_host::lan_discovery::discover_lan_hosts(
        350,
        prismdesk_host::lan_discovery::LAN_DISCOVERY_PORT,
        None,
        None,
    );
    if let Ok(mut guard) = lock.lock() {
        *guard = (Instant::now(), found.clone());
    }
    found
}

fn lan_candidate(cfg: &AppConfig, ip: &str, local: &[String]) -> Option<String> {
    let target = cfg.paired_hosts.iter().find(|p| p.host_ip == ip)?;
    let fp = normalize_cert_fingerprint(&target.cert_fingerprint);
    if fp == "SHA256:" {
        return None;
    }
    if let Some(manual) = cfg.manual_lan_peers.iter().find_map(|peer| {
        let addr = peer.ip.parse::<Ipv4Addr>().ok()?;
        let nearby = addr.is_private()
            && local.iter().any(|s| {
                s.parse::<Ipv4Addr>()
                    .is_ok_and(|own| own != addr && own.octets()[..3] == addr.octets()[..3])
            });
        (nearby
            && cfg.paired_hosts.iter().any(|p| {
                p.host_ip == peer.ip && normalize_cert_fingerprint(&p.cert_fingerprint) == fp
            }))
        .then(|| peer.ip.clone())
    }) {
        return Some(manual);
    }

    // Zero-config LAN shortcut: if UDP discovery found a same-/24 host advertising the exact
    // same pinned cert fingerprint, propose it to `verified_lan` (which still enforces live mTLS
    // certificate verification before accepting).
    cached_lan_discovery_hosts().into_iter().find_map(|host| {
        let addr = host.ip.parse::<Ipv4Addr>().ok()?;
        let nearby = addr.is_private()
            && local.iter().any(|s| {
                s.parse::<Ipv4Addr>()
                    .is_ok_and(|own| own != addr && own.octets()[..3] == addr.octets()[..3])
            });
        (nearby && normalize_cert_fingerprint(&host.cert_fingerprint) == fp).then_some(host.ip)
    })
}

pub(super) fn lan_unavailable(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("network/socket error:")
        || lower.contains("os error 10061")
        || lower.contains("os error 10065")
        || lower.contains("os error 10051")
}

/// Only try an explicitly registered LAN address. Re-check the Tailscale
/// host's pinned certificate over HTTPS in case DHCP reassigned the address.
pub(super) async fn verified_lan(
    ip: &str,
    local: &[String],
    identity: &ClientIdentity,
    pin: Option<&str>,
) -> Option<String> {
    let candidate = lan_candidate(&config::get_config_snapshot(), ip, local)?;
    let mut client =
        GameStreamClient::new(&candidate, 47989, 47984, identity.clone(), Some(pin?)).ok()?;
    client.connect_timeout = Duration::from_millis(250);
    client.io_timeout = Duration::from_millis(400);
    let info = tokio::time::timeout(
        Duration::from_millis(750),
        tokio::task::spawn_blocking(move || client.get_server_info_https()),
    )
    .await
    .ok()?
    .ok()?
    .ok()?;
    info.pair_status.then_some(candidate)
}

fn sample(ip: &str) -> ConnectionType {
    network::probe_peer_sync(ip, true)
        .ok()
        .filter(|p| p.reachable)
        .map(|p| p.connection_type)
        .unwrap_or(ConnectionType::Unknown)
}

pub(super) async fn warmup(ip: &str, force: bool) -> ConnectionType {
    use tokio::time::{sleep, timeout, timeout_at, Instant};
    let deadline = Instant::now() + Duration::from_secs(8);
    if !force {
        let target = ip.to_owned();
        let state = timeout(
            Duration::from_millis(600),
            tokio::task::spawn_blocking(move || network::query_peer_link_state_sync(&target)),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
        if !should_run_preconnect_disco_warmup(true, state) {
            return ConnectionType::Direct;
        }
    }
    let mut best = ConnectionType::Unknown;
    // Spread probes out to give NAT discovery time even when DERP responds quickly.
    for delay in [0, 300, 850, 1500, 1800] {
        let target = ip.to_owned();
        let Ok(Ok(route)) = timeout_at(deadline, async move {
            sleep(Duration::from_millis(delay)).await;
            tokio::task::spawn_blocking(move || sample(&target)).await
        })
        .await
        else {
            break;
        };
        if route != ConnectionType::Unknown {
            best = route;
        }
        if best == ConnectionType::Direct {
            break;
        }
    }
    log(format!("连接前探测 {ip} 线路为 {best:?}"));
    best
}

#[derive(Debug)]
struct RouteFilter {
    confirmed: ConnectionType,
    pending: Option<ConnectionType>,
}

impl RouteFilter {
    // Require consecutive observations to avoid flapping on a single relayed pong.
    fn observe(&mut self, next: ConnectionType) -> bool {
        if next == ConnectionType::Unknown || next == self.confirmed {
            self.pending = None;
            return false;
        }
        if self.pending != Some(next) {
            self.pending = Some(next);
            return false;
        }
        self.confirmed = next;
        self.pending = None;
        true
    }
}

pub(super) fn monitor(
    info: &NativeSessionInfo,
    req: &NativeConnectRequest,
    identity: ClientIdentity,
    initial: ConnectionType,
) {
    let ip = info.host_ip.clone();
    let session_id = info.session_id.clone();
    let mut control = info.route_launch_id.and_then(|id| {
        let pin = req.pinned_server_cert_pem.as_deref()?;
        PersistentMtlsSession::new(&req.host_ip, req.https_port, identity, Some(pin))
            .ok()
            .map(|client| (id, client))
    });
    let _ = thread::Builder::new()
        .name("prismdesk-route-watch".into())
        .spawn(move || {
            let active = || {
                session::list_active_sessions()
                    .iter()
                    .any(|s| s.session_id == session_id)
            };
            let mut filter = RouteFilter {
                confirmed: initial,
                pending: None,
            };
            let mut applied = Some(initial == ConnectionType::Derp);
            let mut delay = 1;
            loop {
                thread::sleep(Duration::from_secs(delay));
                if !active() {
                    break;
                }
                let next = sample(&ip);
                if !active() {
                    break;
                }
                if filter.observe(next) {
                    log(format!("串流线路变更 {ip} → {next:?}"));
                    if let Ok(mut slot) = session_meta_store().lock() {
                        if let Some(meta) = slot.as_mut().filter(|m| m.session_id == session_id) {
                            meta.network_route = Some(next);
                        }
                    }
                }
                let derp = filter.confirmed == ConnectionType::Derp;
                delay = if filter.pending.is_some() {
                    1
                } else if derp || next == ConnectionType::Unknown {
                    3
                } else {
                    8
                };
                if next != filter.confirmed
                    || next == ConnectionType::Unknown
                    || applied == Some(derp)
                {
                    continue;
                }
                if let Some((id, client)) = &mut control {
                    match client.report_stream_route(*id, derp) {
                        Ok(()) => {
                            applied = Some(derp);
                            log(format!("被控端已确认 {ip} 的 DERP 码率保护开关为 {derp}"));
                        }
                        Err(GameStreamError::Http {
                            status: 403 | 404 | 409,
                            ..
                        }) => {
                            control = None;
                        }
                        Err(_) => {
                            // A lost response leaves the applied state uncertain. Re-sync on the next good probe.
                            applied = None;
                            delay = 3;
                        }
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ManualLanPeer;

    fn paired(ip: &str, fp: &str) -> PairedHost {
        PairedHost {
            host_ip: ip.into(),
            host_name: "PC".into(),
            cert_fingerprint: fp.into(),
            paired_at: String::new(),
            role: AppRole::Host,
            app_names: vec![],
        }
    }

    #[test]
    fn only_explicit_nearby_lan_alias_with_same_pin_is_a_candidate() {
        let mut cfg = AppConfig::default();
        let ts = "100.64.1.8";
        let lan = "192.168.1.5";
        let local = ["192.168.1.7".into()];
        cfg.paired_hosts = vec![paired(ts, "AA"), paired(lan, "SHA256:aa")];
        assert_eq!(lan_candidate(&cfg, ts, &local), None);
        cfg.manual_lan_peers.push(ManualLanPeer {
            ip: lan.into(),
            hostname: "PC".into(),
            id: "test".into(),
            notes: None,
        });
        assert_eq!(lan_candidate(&cfg, ts, &local).as_deref(), Some(lan));
        assert_eq!(lan_candidate(&cfg, ts, &["192.168.2.3".into()]), None);
        assert_eq!(lan_candidate(&cfg, ts, &[lan.into()]), None);
        cfg.paired_hosts[1].cert_fingerprint = "BB".into();
        assert_eq!(lan_candidate(&cfg, ts, &local), None);
        assert!(lan_unavailable("network/socket error: connection refused"));
        assert!(!lan_unavailable("已取消建立串流连接"));
        assert!(!lan_unavailable("HTTP protocol error (status 409)"));
    }

    #[test]
    fn idle_probe_skips_offline_self_unpaired_and_forgotten_hosts() {
        let mut cfg = AppConfig::default();
        let mut peers = Vec::new();
        for index in 1..=5 {
            let ip = format!("100.64.0.{index}");
            cfg.recent_hosts.push(ip.clone());
            if index != 3 {
                cfg.paired_hosts.push(paired(&ip, "AA"));
            }
            peers.push(TailscalePeer {
                tailscale_ip: ip,
                online: index != 1,
                is_self: index == 2,
                id: index.to_string(),
                hostname: "PC".into(),
                dns_name: String::new(),
                os: "windows".into(),
                active: false,
                connection_type: ConnectionType::Unknown,
                relay: None,
                tailscale_rtt_ms: None,
                taildrop_capable: false,
                paired: false,
                last_seen: None,
            });
        }
        assert_eq!(idle_target(&cfg, &peers), Some("100.64.0.4"));
        cfg.paired_hosts.clear();
        assert_eq!(idle_target(&cfg, &peers), None);
    }

    #[test]
    fn route_change_needs_two_successive_samples_and_ignores_missing_pongs() {
        use ConnectionType::*;
        let mut filter = RouteFilter {
            confirmed: Direct,
            pending: None,
        };
        for sample in [Derp, Unknown, Derp, Direct, Derp] {
            assert!(!filter.observe(sample));
            assert_eq!(filter.confirmed, Direct);
        }
        assert!(filter.observe(Derp));
        assert!(!filter.observe(Direct));
        assert!(!filter.observe(Unknown));
        assert_eq!(filter.confirmed, Derp);
        assert!(!filter.observe(Direct));
        assert!(filter.observe(Direct));
        assert_eq!(filter.confirmed, Direct);
    }
}
