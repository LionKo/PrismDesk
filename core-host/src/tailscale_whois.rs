use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const TAILSCALE_STATUS_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_CAPTURE_BYTES: u64 = 2 * 1024 * 1024;

#[cfg(windows)]
const TRUSTED_TAILSCALE_PATHS: &[&str] = &[
    r"C:\Program Files\Tailscale\tailscale.exe",
    r"C:\Program Files (x86)\Tailscale\tailscale.exe",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedTailscalePeer {
    pub hostname: String,
    pub dns_name: String,
    pub ip: String,
    pub user_id: i64,
    pub tailnet_name: String,
}

/// Strictly returns `true` ONLY for Tailscale IPv4 (`100.64.0.0/10`) or Tailscale IPv6 (`fd7a:115c:a1e0::/48`).
/// Rejects loopback (`127.0.0.1`, `::1`), LAN (`192.168.*`, `10.*`, `172.16.*`), and public IPs.
pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            octets[0] == 100 && (octets[1] & 0xC0) == 64
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
        }
    }
}

fn non_empty_str(obj: &Value, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Verifies from `tailscale status --json` output that `peer_ip` belongs to a Tailscale peer
/// owned by the EXACT same Tailscale user account as this host (non-shared, untagged).
pub fn verify_same_tailscale_owner_from_json(
    raw_json: &str,
    peer_ip: IpAddr,
) -> Result<VerifiedTailscalePeer, String> {
    if !is_tailscale_ip(peer_ip) {
        return Err(format!(
            "Peer IP {peer_ip} is not a Tailscale CGNAT/ULA address"
        ));
    }

    let root: Value = serde_json::from_str(raw_json)
        .map_err(|e| format!("Failed to parse tailscale status JSON: {e}"))?;

    let backend_state = root
        .get("BackendState")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if backend_state != "Running" {
        return Err(format!(
            "Local Tailscale backend is not running (BackendState='{backend_state}')"
        ));
    }

    let self_user_id = root
        .get("Self")
        .and_then(|s| s.get("UserID"))
        .and_then(|v| v.as_i64())
        .filter(|&id| id > 0)
        .ok_or_else(|| "Local Tailscale Self.UserID is missing or invalid".to_string())?;

    let tailnet_name = root
        .get("CurrentTailnet")
        .and_then(|t| non_empty_str(t, "Name"))
        .or_else(|| non_empty_str(&root, "MagicDNSSuffix"))
        .unwrap_or_default();

    let peers_map = root
        .get("Peer")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "Tailscale status JSON does not contain a Peer map".to_string())?;

    let peer_ip_str = peer_ip.to_string();
    let matched_peer = peers_map.values().find(|peer_val| {
        peer_val
            .get("TailscaleIPs")
            .and_then(|v| v.as_array())
            .is_some_and(|ips| {
                ips.iter().any(|entry| {
                    entry.as_str().map(str::trim).is_some_and(|s| {
                        s.parse::<IpAddr>().ok() == Some(peer_ip)
                            || s.eq_ignore_ascii_case(&peer_ip_str)
                    })
                })
            })
    });

    let Some(peer) = matched_peer else {
        return Err(format!(
            "Peer IP {peer_ip} not found in local Tailscale peer table"
        ));
    };

    // 1. Reject external shared nodes (ShareeNode == true)
    match peer.get("ShareeNode") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => {
            return Err("Peer is an external shared Tailscale node (ShareeNode=true)".to_string());
        }
        Some(_) => {
            return Err("Peer has an invalid ShareeNode attribute".to_string());
        }
    }

    // 2. Reject tagged service/shared nodes (non-empty Tags)
    match peer.get("Tags") {
        None | Some(Value::Null) => {}
        Some(Value::Array(tags)) if tags.is_empty() => {}
        Some(Value::Array(_)) => {
            return Err("Peer is a tagged Tailscale node (non-empty Tags)".to_string());
        }
        Some(_) => {
            return Err("Peer has an invalid Tags attribute".to_string());
        }
    }

    // 3. Require exact same Tailscale account owner (peer.UserID == self.UserID)
    let peer_user_id = peer
        .get("UserID")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| "Peer is missing a valid UserID".to_string())?;
    if peer_user_id <= 0 || peer_user_id != self_user_id {
        return Err(format!(
            "Peer UserID ({peer_user_id}) does not match host Tailscale account ({self_user_id})"
        ));
    }

    let dns_name = non_empty_str(peer, "DNSName").unwrap_or_default();
    let hostname = non_empty_str(peer, "HostName")
        .or_else(|| {
            dns_name
                .split('.')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| peer_ip_str.clone());

    Ok(VerifiedTailscalePeer {
        hostname,
        dns_name,
        ip: peer_ip_str,
        user_id: peer_user_id,
        tailnet_name,
    })
}

fn find_trusted_tailscale_exe() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for candidate in TRUSTED_TAILSCALE_PATHS {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    #[cfg(not(windows))]
    {
        for candidate in [
            "/usr/bin/tailscale",
            "/usr/local/bin/tailscale",
            "/opt/homebrew/bin/tailscale",
        ] {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }
}

struct SubprocessOutput {
    success: bool,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

fn run_command_with_timeout(
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<SubprocessOutput, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn '{}': {e}", program.display()))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe {
            let _ = pipe.take(MAX_CAPTURE_BYTES).read_to_end(&mut buf);
        }
        buf
    });

    let stderr_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe {
            let _ = pipe.take(MAX_CAPTURE_BYTES).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let mut exit_status = None;
    let mut timed_out = false;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_status = Some(status);
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed while waiting for '{}': {e}", program.display()));
            }
        }
    }

    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();

    Ok(SubprocessOutput {
        success: !timed_out && exit_status.map(|s| s.success()).unwrap_or(false),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out,
    })
}

/// Live check querying the local Tailscale daemon via trusted `tailscale.exe status --json`
/// (with `CREATE_NO_WINDOW` and a 4-second timeout; safe from Session 0 `LocalSystem`).
/// Immediately rejects non-Tailscale IPs before spawning any process.
pub fn verify_same_tailscale_owner_live(peer_ip: IpAddr) -> Result<VerifiedTailscalePeer, String> {
    if !is_tailscale_ip(peer_ip) {
        return Err(format!(
            "Peer IP {peer_ip} is not a Tailscale CGNAT/ULA address"
        ));
    }

    // Prefer in-process embedded prismdesk-net IPC if running (~0.5ms vs subprocess ~150ms)
    if let Ok(verified) = verify_same_tailscale_owner_via_net_ipc_ip(peer_ip) {
        return Ok(verified);
    }

    let cli_path = find_trusted_tailscale_exe()
        .ok_or_else(|| "Trusted Tailscale CLI executable not found on host".to_string())?;

    let output = run_command_with_timeout(&cli_path, &["status", "--json"], TAILSCALE_STATUS_TIMEOUT)?;
    if output.timed_out {
        return Err("Timed out querying tailscale status --json (>4s)".to_string());
    }
    if !output.success {
        let stderr = output.stderr.trim();
        return Err(if stderr.is_empty() {
            "tailscale status --json exited with non-zero status".to_string()
        } else {
            format!("tailscale status --json failed: {stderr}")
        });
    }
    let trimmed = output.stdout.trim();
    if trimmed.is_empty() {
        return Err("tailscale status --json returned empty output".to_string());
    }

    verify_same_tailscale_owner_from_json(trimmed, peer_ip)
}

#[cfg(windows)]
const NET_IPC_PIPE_NAME: &str = r"\\.\pipe\PrismDeskNetIPC";

#[cfg(windows)]
fn query_net_ipc_whois(request_json: &str) -> Result<VerifiedTailscalePeer, String> {
    use std::io::{BufRead, BufReader, Write};

    let mut pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(NET_IPC_PIPE_NAME)
        .map_err(|e| format!("prismdesk-net IPC unavailable: {e}"))?;

    pipe.write_all(request_json.as_bytes())
        .and_then(|_| pipe.write_all(b"\n"))
        .and_then(|_| pipe.flush())
        .map_err(|e| format!("failed to write prismdesk-net IPC: {e}"))?;

    let mut line = String::new();
    let mut reader = BufReader::new(pipe);
    reader
        .read_line(&mut line)
        .map_err(|e| format!("failed to read prismdesk-net IPC: {e}"))?;

    let root: Value = serde_json::from_str(line.trim())
        .map_err(|e| format!("invalid prismdesk-net IPC JSON: {e}"))?;
    if !root.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        let err = root
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("prismdesk-net IPC error");
        return Err(err.to_string());
    }
    let data = root
        .get("data")
        .ok_or_else(|| "prismdesk-net IPC response missing data".to_string())?;
    let verified = data
        .get("verified")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !verified {
        let reason = data
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("peer not verified by prismdesk-net");
        return Err(reason.to_string());
    }

    let ip = non_empty_str(data, "ip").unwrap_or_default();
    let hostname = non_empty_str(data, "hostname").unwrap_or_else(|| ip.clone());
    let dns_name = non_empty_str(data, "dns_name").unwrap_or_default();
    let tailnet_name = non_empty_str(data, "tailnet_name").unwrap_or_default();
    let user_id = data
        .get("user_id")
        .and_then(|v| v.as_i64())
        .filter(|&id| id > 0)
        .ok_or_else(|| "prismdesk-net returned invalid user_id".to_string())?;

    Ok(VerifiedTailscalePeer {
        hostname,
        dns_name,
        ip,
        user_id,
        tailnet_name,
    })
}

#[cfg(not(windows))]
fn query_net_ipc_whois(_request_json: &str) -> Result<VerifiedTailscalePeer, String> {
    Err("prismdesk-net Named Pipe IPC is only supported on Windows".to_string())
}

/// Verifies an incoming `127.0.0.1:<port>` TCP connection forwarded by `prismdesk-net.exe`
/// by querying its exact live ephemeral source-port -> Tailscale WhoIs mapping over ACL-protected IPC.
pub fn verify_same_tailscale_owner_via_net_ipc_port(
    local_port: u16,
) -> Result<VerifiedTailscalePeer, String> {
    if local_port == 0 {
        return Err("Invalid local port 0".to_string());
    }
    let req = format!(
        r#"{{"method":"whois_local_port","params":{{"local_port":{local_port}}}}}"#
    );
    query_net_ipc_whois(&req)
}

pub fn verify_same_tailscale_owner_via_net_ipc_ip(
    peer_ip: IpAddr,
) -> Result<VerifiedTailscalePeer, String> {
    if !is_tailscale_ip(peer_ip) {
        return Err(format!("Peer IP {peer_ip} is not a Tailscale IP"));
    }
    let req = serde_json::json!({
        "method": "whois_ip",
        "params": { "peer_ip": peer_ip.to_string() }
    })
    .to_string();
    query_net_ipc_whois(&req)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    const SAMPLE_STATUS_JSON: &str = r#"{
        "BackendState": "Running",
        "CurrentTailnet": {
            "Name": "alice.example.com"
        },
        "Self": {
            "ID": "node-self",
            "UserID": 10042,
            "HostName": "Workstation-Host",
            "DNSName": "workstation-host.tail1234.ts.net.",
            "TailscaleIPs": ["100.64.0.10", "fd7a:115c:a1e0::10"]
        },
        "Peer": {
            "nodekey:same-owner": {
                "ID": "node-peer-1",
                "UserID": 10042,
                "HostName": "Alice-Laptop",
                "DNSName": "alice-laptop.tail1234.ts.net.",
                "TailscaleIPs": ["100.100.20.30", "fd7a:115c:a1e0::2030"],
                "ShareeNode": false,
                "Tags": []
            },
            "nodekey:different-owner": {
                "ID": "node-peer-2",
                "UserID": 99999,
                "HostName": "Bob-Desktop",
                "DNSName": "bob-desktop.tail1234.ts.net.",
                "TailscaleIPs": ["100.100.20.31", "fd7a:115c:a1e0::2031"]
            },
            "nodekey:sharee-node": {
                "ID": "node-peer-3",
                "UserID": 10042,
                "HostName": "External-Sharee",
                "DNSName": "external-sharee.tail9999.ts.net.",
                "TailscaleIPs": ["100.100.20.32"],
                "ShareeNode": true
            },
            "nodekey:tagged-node": {
                "ID": "node-peer-4",
                "UserID": 10042,
                "HostName": "Prod-Server",
                "DNSName": "prod-server.tail1234.ts.net.",
                "TailscaleIPs": ["100.100.20.33"],
                "Tags": ["tag:server"]
            }
        }
    }"#;

    #[test]
    fn tailscale_ip_range_validation() {
        // Valid IPv4 100.64.0.0/10
        assert!(is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
        assert!(is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(100, 100, 20, 30))));
        assert!(is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(100, 127, 255, 254))));

        // Valid IPv6 fd7a:115c:a1e0::/48
        assert!(is_tailscale_ip(
            "fd7a:115c:a1e0::2030".parse::<IpAddr>().unwrap()
        ));
        assert!(is_tailscale_ip(
            "fd7a:115c:a1e0:ab12::1".parse::<IpAddr>().unwrap()
        ));

        // Rejected: adjacent non-CGNAT, loopback, LAN, public
        assert!(!is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(100, 63, 255, 255))));
        assert!(!is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(100, 128, 0, 1))));
        assert!(!is_tailscale_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_tailscale_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50))));
        assert!(!is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 12))));
        assert!(!is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
        assert!(!is_tailscale_ip(
            "fd7a:115c:a1e1::1".parse::<IpAddr>().unwrap()
        ));
        assert!(!is_tailscale_ip(
            "2001:db8::1".parse::<IpAddr>().unwrap()
        ));
    }

    #[test]
    fn exact_same_owner_match_ipv4_and_ipv6() {
        let ipv4: IpAddr = "100.100.20.30".parse().unwrap();
        let peer_v4 = verify_same_tailscale_owner_from_json(SAMPLE_STATUS_JSON, ipv4).unwrap();
        assert_eq!(peer_v4.hostname, "Alice-Laptop");
        assert_eq!(peer_v4.dns_name, "alice-laptop.tail1234.ts.net.");
        assert_eq!(peer_v4.ip, "100.100.20.30");
        assert_eq!(peer_v4.user_id, 10042);
        assert_eq!(peer_v4.tailnet_name, "alice.example.com");

        let ipv6: IpAddr = "fd7a:115c:a1e0::2030".parse().unwrap();
        let peer_v6 = verify_same_tailscale_owner_from_json(SAMPLE_STATUS_JSON, ipv6).unwrap();
        assert_eq!(peer_v6.hostname, "Alice-Laptop");
        assert_eq!(peer_v6.ip, "fd7a:115c:a1e0::2030");
        assert_eq!(peer_v6.user_id, 10042);
    }

    #[test]
    fn rejects_different_user_id() {
        let err = verify_same_tailscale_owner_from_json(
            SAMPLE_STATUS_JSON,
            "100.100.20.31".parse().unwrap(),
        )
        .unwrap_err();
        assert!(err.contains("UserID"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_sharee_node() {
        let err = verify_same_tailscale_owner_from_json(
            SAMPLE_STATUS_JSON,
            "100.100.20.32".parse().unwrap(),
        )
        .unwrap_err();
        assert!(err.contains("ShareeNode"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_tagged_node() {
        let err = verify_same_tailscale_owner_from_json(
            SAMPLE_STATUS_JSON,
            "100.100.20.33".parse().unwrap(),
        )
        .unwrap_err();
        assert!(err.contains("Tags"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_lan_and_loopback_ips() {
        for raw in ["127.0.0.1", "::1", "192.168.1.25", "10.0.0.2", "8.8.4.4"] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(
                verify_same_tailscale_owner_from_json(SAMPLE_STATUS_JSON, ip).is_err(),
                "expected {raw} to be rejected"
            );
            assert!(
                verify_same_tailscale_owner_live(ip).is_err(),
                "expected live verifier to reject {raw} immediately"
            );
        }
    }

    #[test]
    fn rejects_non_running_backend_or_unknown_peer() {
        let stopped = SAMPLE_STATUS_JSON.replace("\"Running\"", "\"Stopped\"");
        assert!(verify_same_tailscale_owner_from_json(
            &stopped,
            "100.100.20.30".parse().unwrap()
        )
        .is_err());

        assert!(verify_same_tailscale_owner_from_json(
            SAMPLE_STATUS_JSON,
            "100.100.99.99".parse().unwrap()
        )
        .is_err());
    }
}
