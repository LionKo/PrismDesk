use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::time::Duration;

#[cfg(windows)]
use std::path::Path;

use chrono::Utc;
use serde_json::Value;

use crate::config;
use crate::logger;
use crate::models::{
    AppRole, DiagnosticCategory, DiagnosticItem, DiagnosticSeverity, GpuEncoderInfo, LogComponent,
    LogLevel, NetworkProviderMode, PreflightReport, TailscaleStatus,
};
use crate::tailscale::validate_tailscale_target;

#[cfg(windows)]
use crate::tailscale::run_command_with_timeout;

#[cfg(windows)]
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(windows)]
const POWERSHELL_EXE: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
#[cfg(windows)]
const TASKLIST_EXE: &str = r"C:\Windows\System32\tasklist.exe";

pub const UNIFIED_HOST_PIPE_NAME: &str = r"\\.\pipe\PrismDeskHostIPC";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteEgressVerdict {
    TailscaleDirect,
    ClashOrTunHijack(String),
    OtherInterface(String),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VdaDisplayCheck {
    pub found: bool,
    pub ok: bool,
    pub status_label: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostIpcProbe {
    pub pipe_present: bool,
    pub service_installed: bool,
    pub service_running: bool,
    pub process_running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LegacyPortConflictAudit {
    pub has_conflict: bool,
    pub conflicts: Vec<String>,
}

/// Returns true if the IPv4 address falls within Clash/Mihomo's `198.18.0.0/15` Fake-IP range.
pub fn is_clash_fake_ip(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

/// Parses an IPv4 string and checks whether it lies in `198.18.0.0/15`.
pub fn is_clash_fake_ip_str(ip_str: &str) -> bool {
    ip_str
        .trim()
        .parse::<Ipv4Addr>()
        .map(is_clash_fake_ip)
        .unwrap_or(false)
}

/// Returns true if the IPv4 address belongs to Tailscale's `100.64.0.0/10` CGNAT range.
pub fn is_tailscale_cgnat_ip(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
}

/// Generates a 100% read-only, copyable Clash Verge / Mihomo remediation snippet
/// tailored to the unified 4-in-1 PrismDesk binaries (`PrismDeskService.exe` & `prismdesk-net.exe`).
/// Intentionally omits `PROCESS-NAME,PrismDesk.exe,DIRECT` so GitHub auto-updates can still use proxy rules,
/// while Tailscale/LAN remote-control traffic bypasses TUN via CIDR & daemon/service rules.
/// PrismDesk NEVER auto-writes user Clash profiles or Script.js.
pub fn build_clash_fix_snippet(extra_hostnames: &[String]) -> String {
    let mut filter_lines = vec![
        r#"    - "+.ts.net""#.to_string(),
        r#"    - "+.tailscale.com""#.to_string(),
        r#"    - "+.tailscale.io""#.to_string(),
        r#"    - "100.64.0.0/10""#.to_string(),
    ];

    for raw in extra_hostnames {
        let host = raw.trim().trim_end_matches('.');
        if !host.is_empty()
            && host.len() <= 63
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        {
            let entry = format!(r#"    - "{}""#, host.to_ascii_lowercase());
            if !filter_lines.contains(&entry) {
                filter_lines.push(entry);
            }
        }
    }

    format!(
        "# Clash Verge / Mihomo 只读修复参考片段（PrismDesk 绝不自动修改您的配置）\n\
tun:\n\
  route-exclude-address:\n\
    - 100.64.0.0/10\n\
    - fd7a:115c:a1e0::/48\n\
\n\
dns:\n\
  fake-ip-filter:\n\
{}\n\
\n\
rules:\n\
  # 注意：不对 PrismDesk.exe 全局直连，避免 GitHub 在线更新绕过代理变慢；远控流量由下方网段与服务进程直连保障\n\
  - PROCESS-NAME,tailscaled.exe,DIRECT\n\
  - PROCESS-NAME,tailscale-ipn.exe,DIRECT\n\
  - PROCESS-NAME,tailscale.exe,DIRECT\n\
  - PROCESS-NAME,PrismDeskService.exe,DIRECT\n\
  - PROCESS-NAME,prismdesk-net.exe,DIRECT\n\
  - IP-CIDR,100.64.0.0/10,DIRECT,no-resolve\n\
  - IP-CIDR6,fd7a:115c:a1e0::/48,DIRECT,no-resolve",
        filter_lines.join("\n")
    )
}

/// Detects running Clash / Mihomo processes from `tasklist /FO CSV /NH` output.
pub fn detect_clash_processes_from_tasklist(csv_output: &str) -> Vec<String> {
    const KNOWN_CLASH_PROCS: &[&str] = &[
        "clash-verge.exe",
        "verge-mihomo.exe",
        "mihomo.exe",
        "clash.exe",
        "clash-meta.exe",
        "clash-nyanpasu.exe",
        "flclash.exe",
    ];

    let mut found = Vec::new();
    for line in csv_output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let first_col = trimmed
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"');
        let lower = first_col.to_ascii_lowercase();
        if KNOWN_CLASH_PROCS.iter().any(|p| *p == lower)
            && !found.iter().any(|x: &String| x.eq_ignore_ascii_case(first_col))
        {
            found.push(first_col.to_string());
        }
    }
    found
}

/// Evaluates a Windows route egress interface for `100.64.0.0/10` or a Tailscale peer IP.
pub fn analyze_route_egress(
    interface_alias: Option<&str>,
    interface_desc: Option<&str>,
    next_hop: Option<&str>,
) -> RouteEgressVerdict {
    if let Some(hop) = next_hop {
        if is_clash_fake_ip_str(hop) {
            return RouteEgressVerdict::ClashOrTunHijack(format!(
                "下一跳 {} 落入 Fake-IP 网段 198.18.0.0/15",
                hop.trim()
            ));
        }
    }

    let alias = interface_alias.unwrap_or("").trim();
    let desc = interface_desc.unwrap_or("").trim();
    let combined = format!("{} {}", alias, desc).to_ascii_lowercase();

    if combined.trim().is_empty() {
        return RouteEgressVerdict::Unknown;
    }

    if combined.contains("tailscale") || combined.contains("prismdesk") {
        return RouteEgressVerdict::TailscaleDirect;
    }

    const HIJACK_MARKERS: &[&str] = &[
        "clash", "mihomo", "meta", "sing-box", "singbox", "utun", "nekoray", "flclash",
    ];
    if HIJACK_MARKERS.iter().any(|m| combined.contains(m)) {
        let label = if !alias.is_empty() { alias } else { desc };
        return RouteEgressVerdict::ClashOrTunHijack(format!(
            "Tailscale 网段出口被代理虚拟网卡「{}」接管",
            label
        ));
    }

    let label = if !alias.is_empty() { alias } else { desc };
    RouteEgressVerdict::OtherInterface(label.to_string())
}

/// Classifies a Windows display adapter into honest Windows Media Foundation / D3D11
/// hardware encoder capabilities. Returns `None` for purely virtual display adapters.
pub fn classify_gpu_encoder(name: &str, adapter_compat: Option<&str>) -> Option<GpuEncoderInfo> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    let compat_lower = adapter_compat.unwrap_or("").to_ascii_lowercase();

    const VIRTUAL_ADAPTER_MARKERS: &[&str] = &[
        "prismdesk",
        "sudomaker",
        "sudovda",
        "microsoft basic display",
        "parsec virtual",
        "indirect display",
        "iddsampledriver",
        "virtual desktop monitor",
        "luminoncore",
    ];
    if VIRTUAL_ADAPTER_MARKERS.iter().any(|m| lower.contains(m)) {
        return None;
    }

    // NVIDIA NVENC via Windows Media Foundation / D3D11
    if lower.contains("nvidia")
        || lower.contains("geforce")
        || lower.contains("quadro")
        || compat_lower.contains("nvidia")
    {
        let is_ada_or_blackwell = [
            "rtx 50",
            "rtx 40",
            "rtx 2000 ada",
            "rtx 4000 ada",
            "rtx 5000 ada",
            "rtx 6000 ada",
            "l40",
            "nvidia l4",
        ]
        .iter()
        .any(|m| lower.contains(m));

        let is_turing_or_ampere = [
            "rtx 30", "rtx 20", "gtx 16", "rtx a", "a2000", "a4000", "a5000", "a6000", "t1000",
            "t600",
        ]
        .iter()
        .any(|m| lower.contains(m));

        let is_pascal = ["gtx 10", "titan xp", "p1000", "p2000", "p4000"]
            .iter()
            .any(|m| lower.contains(m));

        if is_ada_or_blackwell {
            return Some(GpuEncoderInfo {
                name: trimmed.to_string(),
                vendor: "NVIDIA (NVENC Ada/Blackwell via MFT)".to_string(),
                hevc_8bit: true,
                hevc_10bit_hdr: true,
                hevc_444: true,
                av1_encode: true,
                notes: "支持 Media Foundation / D3D11 HEVC 8/10-bit、YUV 4:4:4 与 AV1 硬件编码；SDR 模式默认诚实使用 HEVC 8-bit。".to_string(),
            });
        }

        if is_turing_or_ampere || is_pascal {
            return Some(GpuEncoderInfo {
                name: trimmed.to_string(),
                vendor: "NVIDIA (NVENC via MFT)".to_string(),
                hevc_8bit: true,
                hevc_10bit_hdr: true,
                hevc_444: true,
                av1_encode: false,
                notes: "支持 Media Foundation / D3D11 HEVC 8/10-bit 与 YUV 4:4:4 硬编，不支持 AV1 硬编；SDR 模式默认诚实使用 HEVC 8-bit。".to_string(),
            });
        }

        return Some(GpuEncoderInfo {
            name: trimmed.to_string(),
            vendor: "NVIDIA (NVENC via MFT)".to_string(),
            hevc_8bit: true,
            hevc_10bit_hdr: false,
            hevc_444: false,
            av1_encode: false,
            notes: "旧架构 NVIDIA GPU：支持 H.264/基础 HEVC 8-bit，不支持 AV1 硬编；SDR 模式使用 HEVC 8-bit 或 H.264 兜底。".to_string(),
        });
    }

    // AMD AMF / VCN via Windows Media Foundation / D3D11
    if lower.contains("amd")
        || lower.contains("radeon")
        || compat_lower.contains("advanced micro devices")
        || compat_lower.contains("amd")
    {
        let is_rdna3_or_newer = [
            "rx 90", "rx 80", "rx 79", "rx 78", "rx 77", "rx 76", "780m", "890m",
        ]
        .iter()
        .any(|m| lower.contains(m));

        let is_rdna2_or_rdna1 = [
            "rx 69", "rx 68", "rx 67", "rx 66", "rx 65", "rx 64", "rx 57", "rx 56", "rx 55",
        ]
        .iter()
        .any(|m| lower.contains(m));

        if is_rdna3_or_newer {
            return Some(GpuEncoderInfo {
                name: trimmed.to_string(),
                vendor: "AMD (AMF / VCN 4.0+ via MFT)".to_string(),
                hevc_8bit: true,
                hevc_10bit_hdr: true,
                hevc_444: false,
                av1_encode: true,
                notes: "支持 Media Foundation / D3D11 HEVC 4:2:0 硬编/硬解与 AV1 硬编，不支持 YUV 4:4:4；SDR 模式诚实使用 HEVC 8-bit。".to_string(),
            });
        }

        if is_rdna2_or_rdna1 {
            return Some(GpuEncoderInfo {
                name: trimmed.to_string(),
                vendor: "AMD (AMF / VCN 3.0 via MFT)".to_string(),
                hevc_8bit: true,
                hevc_10bit_hdr: true,
                hevc_444: false,
                av1_encode: false,
                notes: "支持 Media Foundation / D3D11 HEVC 4:2:0 硬编/硬解，不支持 YUV 4:4:4 与 AV1 硬编（接收 4:4:4 流时自动回退 4:2:0）；SDR 模式使用 HEVC 8-bit。".to_string(),
            });
        }

        return Some(GpuEncoderInfo {
            name: trimmed.to_string(),
            vendor: "AMD (AMF via MFT)".to_string(),
            hevc_8bit: true,
            hevc_10bit_hdr: true,
            hevc_444: false,
            av1_encode: false,
            notes: "支持 HEVC 4:2:0 硬件编解码，不支持 YUV 4:4:4 与 AV1 硬编；SDR 模式使用 HEVC 8-bit。".to_string(),
        });
    }

    // Intel QuickSync / Arc via Media Foundation / D3D11
    if lower.contains("intel") || compat_lower.contains("intel") {
        let is_arc = lower.contains("arc");
        return Some(GpuEncoderInfo {
            name: trimmed.to_string(),
            vendor: if is_arc {
                "Intel (QuickSync / Arc via MFT)".to_string()
            } else {
                "Intel (QuickSync via MFT)".to_string()
            },
            hevc_8bit: true,
            hevc_10bit_hdr: true,
            hevc_444: is_arc,
            av1_encode: is_arc,
            notes: if is_arc {
                "支持 Media Foundation / D3D11 HEVC 8/10-bit、YUV 4:4:4 与 AV1 硬编；SDR 模式诚实使用 HEVC 8-bit。".to_string()
            } else {
                "支持 Media Foundation / D3D11 HEVC 4:2:0 硬件编解码，不支持 AV1 硬编；SDR 模式诚实使用 HEVC 8-bit。".to_string()
            },
        });
    }

    Some(GpuEncoderInfo {
        name: trimmed.to_string(),
        vendor: adapter_compat
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown GPU")
            .to_string(),
        hevc_8bit: false,
        hevc_10bit_hdr: false,
        hevc_444: false,
        av1_encode: false,
        notes: "未能识别具体硬件编码器型号，建议优先使用 H.264 兼容兜底；SDR 模式使用 8-bit。".to_string(),
    })
}

fn json_items(json_str: &str) -> Vec<Value> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Vec::new();
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Array(arr)) => arr,
        Ok(obj @ Value::Object(_)) => vec![obj],
        _ => Vec::new(),
    }
}

/// Parses PowerShell `Get-PnpDevice` JSON for `PrismDeskVDA` / `SudoMaker Virtual Display Adapter`.
pub fn parse_vda_pnp_json(json_str: &str) -> VdaDisplayCheck {
    let items = json_items(json_str);
    if items.is_empty() {
        return VdaDisplayCheck {
            found: false,
            ok: false,
            status_label: "Not Installed".to_string(),
            detail: "未检测到 PrismDeskVDA / SudoMaker Virtual Display Adapter（仅控制端模式无需虚拟显示器驱动；如需作为被控端无头串流，请在主机模式或部署脚本中启用虚拟屏驱动）。".to_string(),
        };
    }

    for item in &items {
        let status = item
            .get("Status")
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown")
            .trim();
        let name = item
            .get("FriendlyName")
            .and_then(|v| v.as_str())
            .unwrap_or("SudoMaker Virtual Display Adapter")
            .trim();
        if status.eq_ignore_ascii_case("OK") {
            return VdaDisplayCheck {
                found: true,
                ok: true,
                status_label: "OK".to_string(),
                detail: format!(
                    "检测到 {} 状态为 OK，PrismDeskService 将在远控连接时自动切换独占虚拟屏（ensure_only_display + headless_mode），断开或异常退出时自动恢复物理显示器。",
                    name
                ),
            };
        }
    }

    let first = &items[0];
    let status = first
        .get("Status")
        .and_then(|v| v.as_str())
        .unwrap_or("Unknown")
        .trim();
    let name = first
        .get("FriendlyName")
        .and_then(|v| v.as_str())
        .unwrap_or("SudoMaker Virtual Display Adapter")
        .trim();
    VdaDisplayCheck {
        found: true,
        ok: false,
        status_label: format!("Error ({})", status),
        detail: format!(
            "检测到 {} 但设备状态异常（{}），请检查虚拟显示器驱动安装状态。",
            name, status
        ),
    }
}

/// Parses read-only JSON output of listening TCP sockets on GameStream ports `47984` / `47989`
/// to detect if a legacy standalone Apollo / Sunshine instance is occupying the ports.
pub fn parse_legacy_streaming_port_listeners_json(json_str: &str) -> LegacyPortConflictAudit {
    let mut audit = LegacyPortConflictAudit::default();
    for item in json_items(json_str) {
        let port = item
            .get("LocalPort")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if port != 47984 && port != 47989 {
            continue;
        }
        let proc_name = item
            .get("ProcessName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let lower = proc_name.to_ascii_lowercase();

        // PrismDesk's own unified host service is expected, not a legacy conflict.
        if lower.contains("prismdesk") {
            continue;
        }

        let is_legacy = lower.contains("sunshine") || lower.contains("apollo");
        if is_legacy {
            let pid = item
                .get("OwningProcess")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let entry = format!("TCP {} 被遗留进程 {} (PID {}) 占用", port, proc_name, pid);
            if !audit.conflicts.contains(&entry) {
                audit.conflicts.push(entry);
            }
        }
    }
    audit.has_conflict = !audit.conflicts.is_empty();
    audit
}

/// Parses read-only JSON probe for `PrismDeskService` + `\\.\pipe\PrismDeskHostIPC`.
pub fn parse_host_ipc_probe_json(json_str: &str) -> HostIpcProbe {
    let Some(obj) = json_items(json_str).into_iter().next() else {
        return HostIpcProbe::default();
    };
    HostIpcProbe {
        pipe_present: obj
            .get("PipePresent")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        service_installed: obj
            .get("ServiceInstalled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        service_running: obj
            .get("ServiceRunning")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        process_running: obj
            .get("ProcessRunning")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    }
}

pub fn compute_overall_severity(items: &[DiagnosticItem]) -> DiagnosticSeverity {
    if items
        .iter()
        .any(|i| i.severity == DiagnosticSeverity::Error)
    {
        DiagnosticSeverity::Error
    } else if items
        .iter()
        .any(|i| i.severity == DiagnosticSeverity::Warn)
    {
        DiagnosticSeverity::Warn
    } else {
        DiagnosticSeverity::Ok
    }
}

#[cfg(windows)]
fn run_readonly_powershell(script: &str) -> Option<String> {
    let ps = Path::new(POWERSHELL_EXE);
    if !ps.is_file() {
        return None;
    }
    let out = run_command_with_timeout(
        ps,
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ],
        PROBE_TIMEOUT,
    )
    .ok()?;
    if out.timed_out {
        return None;
    }
    Some(out.stdout)
}

#[cfg(not(windows))]
fn run_readonly_powershell(_script: &str) -> Option<String> {
    None
}

fn probe_running_clash_processes() -> Vec<String> {
    #[cfg(windows)]
    {
        let tasklist = Path::new(TASKLIST_EXE);
        if tasklist.is_file() {
            if let Ok(out) =
                run_command_with_timeout(tasklist, &["/FO", "CSV", "/NH"], PROBE_TIMEOUT)
            {
                if out.success {
                    return detect_clash_processes_from_tasklist(&out.stdout);
                }
            }
        }
        Vec::new()
    }

    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn probe_dns_for_fake_ip(hostnames: &[String]) -> Option<(String, String)> {
    for raw in hostnames {
        let host = raw.trim().trim_end_matches('.');
        if host.is_empty() || host.parse::<IpAddr>().is_ok() {
            continue;
        }
        if validate_tailscale_target(host).is_err() {
            continue;
        }
        if let Ok(addrs) = (host, 0u16).to_socket_addrs() {
            for sock in addrs {
                if let IpAddr::V4(v4) = sock.ip() {
                    if is_clash_fake_ip(v4) {
                        return Some((host.to_string(), v4.to_string()));
                    }
                }
            }
        }
    }
    None
}

fn probe_tailscale_route_egress(probe_ip: Ipv4Addr) -> RouteEgressVerdict {
    let ps_cmd = format!(
        "$r = Find-NetRoute -RemoteIPAddress '{}' -ErrorAction SilentlyContinue | Select-Object -First 1; \
         if ($r) {{ \
           $ad = Get-NetAdapter -InterfaceIndex $r.InterfaceIndex -ErrorAction SilentlyContinue; \
           [PSCustomObject]@{{ InterfaceAlias=$r.InterfaceAlias; InterfaceDesc=$ad.InterfaceDescription; NextHop=$r.NextHop }} | ConvertTo-Json -Compress \
         }}",
        probe_ip
    );

    if let Some(stdout) = run_readonly_powershell(&ps_cmd) {
        if let Some(obj) = json_items(&stdout).into_iter().next() {
            let alias = obj.get("InterfaceAlias").and_then(|v| v.as_str());
            let desc = obj.get("InterfaceDesc").and_then(|v| v.as_str());
            let next_hop = obj.get("NextHop").and_then(|v| v.as_str());
            return analyze_route_egress(alias, desc, next_hop);
        }
    }
    RouteEgressVerdict::Unknown
}

fn probe_gpu_encoders() -> Vec<GpuEncoderInfo> {
    let Some(stdout) = run_readonly_powershell(
        "Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object Name, AdapterCompatibility | ConvertTo-Json -Compress",
    ) else {
        return Vec::new();
    };

    let mut encoders = Vec::new();
    for item in json_items(&stdout) {
        let Some(name) = item.get("Name").and_then(|v| v.as_str()) else {
            continue;
        };
        let compat = item.get("AdapterCompatibility").and_then(|v| v.as_str());
        if let Some(info) = classify_gpu_encoder(name, compat) {
            if !encoders
                .iter()
                .any(|e: &GpuEncoderInfo| e.name.eq_ignore_ascii_case(&info.name))
            {
                encoders.push(info);
            }
        }
    }
    encoders
}

fn probe_vda_status() -> VdaDisplayCheck {
    let Some(stdout) = run_readonly_powershell(
        "Get-PnpDevice -Class Display -ErrorAction SilentlyContinue | Where-Object { $_.FriendlyName -like '*PrismDesk*' -or $_.FriendlyName -like '*SudoMaker*' -or $_.FriendlyName -like '*SudoVDA*' } | Select-Object FriendlyName, Status, InstanceId | ConvertTo-Json -Compress",
    ) else {
        return VdaDisplayCheck {
            found: false,
            ok: false,
            status_label: "Unknown".to_string(),
            detail: "无法查询 PnP 显示设备状态。".to_string(),
        };
    };

    parse_vda_pnp_json(&stdout)
}

fn probe_host_ipc_status() -> HostIpcProbe {
    let Some(stdout) = run_readonly_powershell(
        "$pipe = [System.IO.Directory]::GetFiles('\\\\.\\pipe\\') -contains '\\\\.\\pipe\\PrismDeskHostIPC'; \
         $svc = Get-Service -Name 'PrismDeskService' -ErrorAction SilentlyContinue; \
         $proc = Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -match '^prismdesk[-_]?service$' } | Select-Object -First 1; \
         [PSCustomObject]@{ PipePresent=[bool]$pipe; ServiceInstalled=[bool]($null -ne $svc); ServiceRunning=[bool]($null -ne $svc -and $svc.Status -eq 'Running'); ProcessRunning=[bool]($null -ne $proc) } | ConvertTo-Json -Compress",
    ) else {
        return HostIpcProbe::default();
    };

    parse_host_ipc_probe_json(&stdout)
}

fn probe_legacy_streaming_ports() -> LegacyPortConflictAudit {
    let Some(stdout) = run_readonly_powershell(
        "Get-NetTCPConnection -LocalPort 47984,47989 -State Listen -ErrorAction SilentlyContinue | ForEach-Object { $p = Get-Process -Id $_.OwningProcess -ErrorAction SilentlyContinue; [PSCustomObject]@{ LocalPort=$_.LocalPort; OwningProcess=$_.OwningProcess; ProcessName=if($p){$p.ProcessName}else{''} } } | ConvertTo-Json -Compress",
    ) else {
        return LegacyPortConflictAudit::default();
    };

    parse_legacy_streaming_port_listeners_json(&stdout)
}

/// Returns `true` when the embedded or system Tailscale engine is still in its post-boot /
/// post-upgrade initialization window (`Starting` / `NoState` / Wintun service grace window),
/// so startup preflight does not flash a false-positive red `Error` badge.
pub fn is_network_starting(ts: &TailscaleStatus) -> bool {
    let state_starting = matches!(
        ts.backend_state.as_deref().map(str::trim),
        Some("Starting") | Some("NoState")
    );
    if !ts.running {
        return state_starting
            || (ts.embedded_running && ts.error.is_none())
            || ts
                .error
                .as_deref()
                .is_some_and(|e| e.contains("正在启动") || e.contains("正在初始化"));
    }
    !ts.logged_in && !ts.needs_login && state_starting
}

fn build_tailscale_diagnostic_items(ts: &TailscaleStatus) -> Vec<DiagnosticItem> {
    let mut items = Vec::new();

    if !ts.installed {
        items.push(DiagnosticItem {
            id: "ts-health".to_string(),
            category: DiagnosticCategory::Tailscale,
            title: "未检测到系统级 Tailscale".to_string(),
            summary: "尚未安装 Tailscale 客户端".to_string(),
            severity: DiagnosticSeverity::Error,
            detail: ts.error.clone().unwrap_or_else(|| {
                "PrismDesk 以系统级 Tailscale (Wintun 内核态直通) 作为组网底座，请先安装并登录官方 Tailscale 客户端。".to_string()
            }),
            copyable_snippet: None,
        });
        return items;
    }

    if is_network_starting(ts) {
        items.push(DiagnosticItem {
            id: "ts-health".to_string(),
            category: DiagnosticCategory::Tailscale,
            title: "组网引擎正在初始化连接…".to_string(),
            summary: "Wintun 虚拟网卡与 Tailscale 控制面正在握手，就绪后将自动复检".to_string(),
            severity: DiagnosticSeverity::Info,
            detail: "升级或刚启动后，内嵌 Wintun 组网引擎需要约 2–5 秒恢复连接，期间并非网络故障；连接就绪后会自动更新体检结果。".to_string(),
            copyable_snippet: None,
        });
        return items;
    }

    if !ts.running {
        items.push(DiagnosticItem {
            id: "ts-health".to_string(),
            category: DiagnosticCategory::Tailscale,
            title: "Tailscale 服务未运行".to_string(),
            summary: "tailscaled 守护进程未启动或已停止".to_string(),
            severity: DiagnosticSeverity::Error,
            detail: ts.error.clone().unwrap_or_else(|| {
                "请启动系统 Tailscale 客户端或检查 Windows Tailscale 服务。".to_string()
            }),
            copyable_snippet: None,
        });
        return items;
    }

    if !ts.logged_in {
        items.push(DiagnosticItem {
            id: "ts-health".to_string(),
            category: DiagnosticCategory::Tailscale,
            title: "Tailscale 尚未登录".to_string(),
            summary: "请在官方客户端中登录您的 tailnet".to_string(),
            severity: DiagnosticSeverity::Warn,
            detail: "检测到系统级 Tailscale 已运行但未登录账号。点击界面中的登录按钮将唤起官方客户端完成认证，且完整保留您现有配置。".to_string(),
            copyable_snippet: None,
        });
    } else if ts.needs_approval {
        items.push(DiagnosticItem {
            id: "ts-health".to_string(),
            category: DiagnosticCategory::Tailscale,
            title: "Tailscale 设备等待审批".to_string(),
            summary: "NeedsMachineAuth · 需要 tailnet 管理员批准".to_string(),
            severity: DiagnosticSeverity::Warn,
            detail: "当前设备已登录，但所在 tailnet 开启了设备审批策略，请在 Tailscale Admin Console 批准本机后刷新状态。".to_string(),
            copyable_snippet: None,
        });
    } else {
        let online_peers = ts.peers.iter().filter(|p| p.online).count();
        let tailnet = ts.tailnet_name.as_deref().unwrap_or("已连接 tailnet");
        let self_ip = ts
            .self_node
            .as_ref()
            .map(|s| s.tailscale_ip.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("未知 IP");
        let provider_label = match ts.active_provider {
            NetworkProviderMode::EmbeddedTsnet if ts.tun_active => {
                "内置 Tailscale 整机虚拟网卡（Wintun）运行正常"
            }
            NetworkProviderMode::EmbeddedTsnet => "内置 Tailscale 引擎（应用隔离模式）运行正常",
            NetworkProviderMode::Headscale if ts.tun_active => {
                "内置 Headscale 整机虚拟网卡（Wintun）运行正常"
            }
            NetworkProviderMode::Headscale => "内置 Headscale 引擎运行正常",
            NetworkProviderMode::DirectLan => "局域网直连模式就绪",
            NetworkProviderMode::SystemTailscale | NetworkProviderMode::Auto => {
                "系统级 Tailscale 运行正常"
            }
        };
        let provider_detail = match ts.active_provider {
            NetworkProviderMode::EmbeddedTsnet if ts.tun_active => {
                "已启用 PrismDesk 内置 Wintun 整机虚拟网卡（PrismDesk），全系统原生直连 100.64.0.0/10 与 MagicDNS，可直接访问 NAS/SMB/浏览器/SSH，无需安装官方 Tailscale。"
            }
            NetworkProviderMode::EmbeddedTsnet => {
                "正在使用 PrismDesk 内置用户态 Tailscale 引擎（prismdesk-net），无需安装外部 Tailscale 客户端；如需直接访问 NAS/SMB，可在登录弹窗开启「整机虚拟网卡模式」。"
            }
            NetworkProviderMode::Headscale if ts.tun_active => {
                "已启用 PrismDesk 内置 Wintun 整机虚拟网卡连接自定义 Headscale 控制面，支持全系统原生访问。"
            }
            NetworkProviderMode::Headscale => {
                "正在使用 PrismDesk 内置引擎连接自定义 Headscale 控制面。"
            }
            NetworkProviderMode::DirectLan => {
                "当前为免登录局域网直连模式，仅通过本地局域网 IP 直连并走标准 PIN 配对。"
            }
            NetworkProviderMode::SystemTailscale | NetworkProviderMode::Auto => {
                "已零侵入复用本机系统级 Tailscale（Wintun 内核态直通），完整保留用户现有 Profile、Exit Node 与 DNS 策略。"
            }
        };
        items.push(DiagnosticItem {
            id: "ts-health".to_string(),
            category: DiagnosticCategory::Tailscale,
            title: provider_label.to_string(),
            summary: format!("{} · 本机 {} · {} 台在线设备", tailnet, self_ip, online_peers),
            severity: DiagnosticSeverity::Ok,
            detail: provider_detail.to_string(),
            copyable_snippet: None,
        });
    }

    match ts.unattended_enabled {
        Some(true) => {}
        Some(false) => {
            items.push(DiagnosticItem {
                id: "ts-unattended".to_string(),
                category: DiagnosticCategory::Tailscale,
                title: "Tailscale 未启用无人值守运行（Run unattended）".to_string(),
                summary: "被控端建议开启，以支持重启/注销后自动联网".to_string(),
                severity: DiagnosticSeverity::Info,
                detail: "锁屏状态下系统仍保持当前用户会话，但重启后尚未登录桌面或注销用户时，若未开启「Run unattended」会导致 Tailscale 离线。仅控制端可忽略，作为被控端建议在 Tailscale 托盘菜单启用无人值守。".to_string(),
                copyable_snippet: None,
            });
        }
        None => {
            items.push(DiagnosticItem {
                id: "ts-unattended".to_string(),
                category: DiagnosticCategory::Tailscale,
                title: "Tailscale 无人值守模式状态未知".to_string(),
                summary: "若本机作为被控端，请确认已开启 Run unattended".to_string(),
                severity: DiagnosticSeverity::Info,
                detail: "未能只读读取 Tailscale ForceDaemon 偏好设置。请注意区分「锁屏（会话仍在）」与「注销/重启未登录」，被控端建议在官方客户端启用无人值守运行。".to_string(),
                copyable_snippet: None,
            });
        }
    }

    items
}

fn build_clash_diagnostic_item(
    ts: &TailscaleStatus,
    target_host_ip: Option<&str>,
) -> (DiagnosticItem, bool) {
    let clash_procs = probe_running_clash_processes();
    let clash_running = !clash_procs.is_empty();

    let mut hostnames_to_check = Vec::new();
    let mut peer_short_names = Vec::new();

    if let Some(target) = target_host_ip {
        let trimmed = target.trim();
        if !trimmed.is_empty() && trimmed.parse::<IpAddr>().is_err() {
            hostnames_to_check.push(trimmed.to_string());
        }
    }

    for peer in ts.peers.iter().filter(|p| p.online).take(3) {
        if !peer.dns_name.is_empty() {
            hostnames_to_check.push(peer.dns_name.clone());
        }
        if !peer.hostname.is_empty() {
            peer_short_names.push(peer.hostname.clone());
        }
    }

    let mut fake_ip_hit = target_host_ip.and_then(|t| {
        let trimmed = t.trim();
        if is_clash_fake_ip_str(trimmed) {
            Some((trimmed.to_string(), trimmed.to_string()))
        } else {
            None
        }
    });
    if fake_ip_hit.is_none() {
        fake_ip_hit = probe_dns_for_fake_ip(&hostnames_to_check);
    }

    let route_probe_ip = target_host_ip
        .and_then(|t| t.trim().parse::<Ipv4Addr>().ok())
        .filter(|ip| is_tailscale_cgnat_ip(*ip))
        .or_else(|| {
            ts.peers
                .iter()
                .filter(|p| p.online)
                .find_map(|p| p.tailscale_ip.parse::<Ipv4Addr>().ok())
                .filter(|ip| is_tailscale_cgnat_ip(*ip))
        })
        .unwrap_or_else(|| Ipv4Addr::new(100, 100, 100, 100));

    let route_verdict = if ts.running
        && (ts.tun_active
            || matches!(
                ts.active_provider,
                NetworkProviderMode::SystemTailscale | NetworkProviderMode::Auto
            ))
    {
        probe_tailscale_route_egress(route_probe_ip)
    } else {
        RouteEgressVerdict::Unknown
    };

    let tun_hijack_reason = match &route_verdict {
        RouteEgressVerdict::ClashOrTunHijack(reason) => Some(reason.clone()),
        _ => None,
    };

    let fake_ip_or_hijack = fake_ip_hit.is_some() || tun_hijack_reason.is_some();
    let snippet = build_clash_fix_snippet(&peer_short_names);

    if fake_ip_or_hijack {
        let mut findings = Vec::new();
        if let Some((host, fake_ip)) = &fake_ip_hit {
            findings.push(format!(
                "域名 {} 被解析至 Fake-IP {}（198.18.0.0/15）",
                host, fake_ip
            ));
        }
        if let Some(reason) = &tun_hijack_reason {
            findings.push(reason.clone());
        }
        if clash_running {
            findings.push(format!("检测到运行中的代理进程：{}", clash_procs.join(", ")));
        }

        return (
            DiagnosticItem {
                id: "clash-readonly".to_string(),
                category: DiagnosticCategory::Clash,
                title: "检测到 Clash / Mihomo Fake-IP 或 TUN 路由冲突".to_string(),
                summary: findings.join(" · "),
                severity: DiagnosticSeverity::Error,
                detail: "检测到 Tailscale MagicDNS 或 100.64.0.0/10 路由被代理 TUN/Fake-IP 接管，可能导致 UDP 打洞失败并退化为高延迟 DERP 中转。PrismDesk 保持 100% 只读，绝不自动改写您的 Clash 配置；请手动复制下方规则添加到 Clash Verge / Mihomo 配置中。".to_string(),
                copyable_snippet: Some(snippet),
            },
            true,
        );
    }

    if clash_running {
        let route_note = match &route_verdict {
            RouteEgressVerdict::TailscaleDirect => format!(
                "当前 {} 出口网卡为 Tailscale 直通，未检测到 Fake-IP 劫持。",
                route_probe_ip
            ),
            RouteEgressVerdict::OtherInterface(iface) => format!(
                "当前 {} 路由出口为「{}」，请确认已在 TUN 中排除 100.64.0.0/10。",
                route_probe_ip, iface
            ),
            RouteEgressVerdict::Unknown => {
                "未能读取路由出口详情，请确认已在 Clash 中排除 100.64.0.0/10 与 PrismDesk 进程。"
                    .to_string()
            }
            RouteEgressVerdict::ClashOrTunHijack(_) => String::new(),
        };

        return (
            DiagnosticItem {
                id: "clash-readonly".to_string(),
                category: DiagnosticCategory::Clash,
                title: "检测到 Clash / Mihomo 正在运行（只读体检）".to_string(),
                summary: format!("活跃进程：{} · 未发现 Fake-IP 污染", clash_procs.join(", ")),
                severity: DiagnosticSeverity::Info,
                detail: format!(
                    "{} PrismDesk 保持 100% 只读，绝不自动修改用户代理配置；如遇连接退化为 DERP，可手动复制下方规则。",
                    route_note
                ),
                copyable_snippet: Some(snippet),
            },
            false,
        );
    }

    (
        DiagnosticItem {
            id: "clash-readonly".to_string(),
            category: DiagnosticCategory::Clash,
            title: "未检测到 Clash / Mihomo 路由冲突".to_string(),
            summary: "100% 只读体检通过 · 无 Fake-IP (198.18.0.0/15) 劫持".to_string(),
            severity: DiagnosticSeverity::Ok,
            detail: "未检测到活跃的 Clash/Mihomo 代理进程，且未发现 MagicDNS 落入 198.18.0.0/15 Fake-IP 网段。".to_string(),
            copyable_snippet: None,
        },
        false,
    )
}

fn build_gpu_diagnostic_item(gpus: &[GpuEncoderInfo]) -> DiagnosticItem {
    if gpus.is_empty() {
        return DiagnosticItem {
            id: "gpu-inventory".to_string(),
            category: DiagnosticCategory::Gpu,
            title: "未识别到硬件 GPU 编解码器".to_string(),
            summary: "建议优先使用 H.264 兼容模式".to_string(),
            severity: DiagnosticSeverity::Warn,
            detail: "未能从 Win32_VideoController 识别到 NVIDIA / AMD / Intel 硬件 GPU。内置 Media Foundation / D3D11 引擎在 SDR 模式下诚实使用 8-bit 编码。".to_string(),
            copyable_snippet: None,
        };
    }

    let names: Vec<&str> = gpus.iter().map(|g| g.name.as_str()).collect();
    let any_av1 = gpus.iter().any(|g| g.av1_encode);
    let any_444 = gpus.iter().any(|g| g.hevc_444);
    let summary = format!(
        "{} · SDR HEVC 8-bit · 4:4:4 {} · AV1 硬编 {}",
        names.join(" / "),
        if any_444 { "支持" } else { "仅 4:2:0" },
        if any_av1 { "支持" } else { "默认禁用" }
    );

    let details: Vec<String> = gpus
        .iter()
        .map(|g| format!("{} [{}]: {}", g.name, g.vendor, g.notes))
        .collect();

    DiagnosticItem {
        id: "gpu-inventory".to_string(),
        category: DiagnosticCategory::Gpu,
        title: "GPU 硬编解码引擎（Media Foundation / D3D11）".to_string(),
        summary,
        severity: DiagnosticSeverity::Ok,
        detail: details.join(" "),
        copyable_snippet: None,
    }
}

/// Builds the unified `PrismDeskService` Named Pipe IPC + legacy port conflict diagnostic item.
pub fn build_host_ipc_diagnostic_item(
    probe: &HostIpcProbe,
    legacy: &LegacyPortConflictAudit,
    app_role: AppRole,
) -> DiagnosticItem {
    if legacy.has_conflict {
        let pipe_note = if probe.pipe_present {
            "PrismDeskHostIPC 管道在线，但检测到遗留独立服务占用默认串流端口。"
        } else {
            "PrismDeskHostIPC 管道尚未连接，且检测到遗留独立服务占用默认串流端口。"
        };
        return DiagnosticItem {
            id: "host-ipc".to_string(),
            category: DiagnosticCategory::HostIpc,
            title: "检测到遗留独立服务占用 TCP 47984/47989".to_string(),
            summary: legacy.conflicts.join(" · "),
            severity: DiagnosticSeverity::Warn,
            detail: format!(
                "{} PrismDesk 绝不会自动停止您现有的后台服务；如需完全切换至统一的 PrismDeskService（无外部 WebUI、通过 {} 命名管道控制），请先手动停止旧服务或在 prismdesk.json 中调整端口。",
                pipe_note, UNIFIED_HOST_PIPE_NAME
            ),
            copyable_snippet: None,
        };
    }

    if probe.pipe_present {
        let mode = if probe.service_running {
            "Windows 系统服务模式"
        } else if probe.process_running {
            "用户态后台进程模式"
        } else {
            "命名管道就绪"
        };
        return DiagnosticItem {
            id: "host-ipc".to_string(),
            category: DiagnosticCategory::HostIpc,
            title: "宿主服务 IPC 管道已连接".to_string(),
            summary: format!("{} · {} · 本地 ACL 保护", UNIFIED_HOST_PIPE_NAME, mode),
            severity: DiagnosticSeverity::Ok,
            detail: "PrismDeskService 通过本机 ACL 保护命名管道受控管理，零外部管理后台端口，无需额外管理密码，应用内即可审批配对并查看统一日志。".to_string(),
            copyable_snippet: None,
        };
    }

    let (severity, summary) = match app_role {
        AppRole::Host => (
            DiagnosticSeverity::Warn,
            format!("未检测到 {} 监听 · 请在主机面板启动 PrismDeskService", UNIFIED_HOST_PIPE_NAME),
        ),
        AppRole::Client => (
            DiagnosticSeverity::Info,
            "当前为控制端模式 · PrismDeskService 未运行（按需在主机面板启动）".to_string(),
        ),
    };

    let detail = if probe.service_installed {
        "已安装 PrismDeskService 但当前处于停止状态，可在「本机被控管理」面板一键启动；所有配置与日志均统一收口至 prismdesk.json 与 prismdesk.log。".to_string()
    } else {
        "本机尚未启动 PrismDeskService 宿主服务。仅连接其他电脑时无需运行；如需将本机作为被控端，可在主机面板一键启动或通过 deploy-personal.ps1 注册为系统服务。".to_string()
    };

    DiagnosticItem {
        id: "host-ipc".to_string(),
        category: DiagnosticCategory::HostIpc,
        title: "PrismDeskService 宿主服务未启动".to_string(),
        summary,
        severity,
        detail,
        copyable_snippet: None,
    }
}

pub fn run_preflight_diagnostics_sync(target_host_ip: Option<String>) -> PreflightReport {
    let app_cfg = config::get_config_snapshot();
    let ts_status = crate::network::query_network_status_sync();
    let mut items = build_tailscale_diagnostic_items(&ts_status);

    let (clash_item, clash_fake_ip_detected) =
        build_clash_diagnostic_item(&ts_status, target_host_ip.as_deref());
    items.push(clash_item);

    let gpu_encoders = probe_gpu_encoders();
    items.push(build_gpu_diagnostic_item(&gpu_encoders));

    let host_ipc = probe_host_ipc_status();
    let legacy_ports = probe_legacy_streaming_ports();

    let vda = probe_vda_status();
    let vda_severity = if vda.ok {
        DiagnosticSeverity::Ok
    } else if vda.found {
        DiagnosticSeverity::Error
    } else if app_cfg.role == AppRole::Host || host_ipc.pipe_present {
        DiagnosticSeverity::Warn
    } else {
        DiagnosticSeverity::Info
    };
    items.push(DiagnosticItem {
        id: "vda-status".to_string(),
        category: DiagnosticCategory::VirtualDisplay,
        title: if vda.ok {
            "内置虚拟显示器 VDA 正常".to_string()
        } else if vda.found {
            "虚拟显示器 VDA 状态异常".to_string()
        } else {
            "未安装虚拟显示器驱动 VDA".to_string()
        },
        summary: format!("PrismDeskVDA / SudoVDA 状态: {}", vda.status_label),
        severity: vda_severity,
        detail: vda.detail.clone(),
        copyable_snippet: None,
    });

    items.push(build_host_ipc_diagnostic_item(
        &host_ipc,
        &legacy_ports,
        app_cfg.role,
    ));

    let overall = compute_overall_severity(&items);

    logger::log_entry(
        match overall {
            DiagnosticSeverity::Error => LogLevel::Error,
            DiagnosticSeverity::Warn => LogLevel::Warn,
            _ => LogLevel::Info,
        },
        LogComponent::Network,
        "prismdesk::diagnostics",
        format!(
            "完成只读环境体检：overall={:?}, fake_ip={}, host_ipc_ready={}, legacy_conflict={}, vda={}",
            overall,
            clash_fake_ip_detected,
            host_ipc.pipe_present,
            legacy_ports.has_conflict,
            vda.status_label
        ),
    );

    PreflightReport {
        checked_at: Utc::now().to_rfc3339(),
        overall,
        items,
        gpu_encoders,
        sudovda_status: vda.status_label,
        clash_fake_ip_detected,
        host_ipc_ready: host_ipc.pipe_present,
        legacy_port_conflict: legacy_ports.has_conflict,
    }
}

#[tauri::command]
pub async fn run_preflight_diagnostics(
    target_host_ip: Option<String>,
) -> Result<PreflightReport, String> {
    if let Some(ref target) = target_host_ip {
        let trimmed = target.trim();
        if !trimmed.is_empty() {
            validate_tailscale_target(trimmed)?;
        }
    }

    tokio::task::spawn_blocking(move || run_preflight_diagnostics_sync(target_host_ip))
        .await
        .map_err(|e| format!("执行只读预检任务异常: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_initializing_network_reports_info_instead_of_false_error() {
        let starting_ts = TailscaleStatus {
            installed: true,
            running: false,
            logged_in: false,
            needs_approval: false,
            unattended_enabled: Some(true),
            tailnet_name: None,
            self_node: None,
            peers: Vec::new(),
            error: None,
            active_provider: NetworkProviderMode::EmbeddedTsnet,
            configured_provider: NetworkProviderMode::EmbeddedTsnet,
            embedded_available: true,
            embedded_running: true,
            system_tailscale_installed: false,
            system_tailscale_logged_in: false,
            auth_url: None,
            account_email: None,
            control_url: None,
            host_relay_active: false,
            tun_active: false,
            tun_adapter_name: None,
            tun_capable: true,
            tun_blocked_reason: None,
            system_tailscale_service_running: false,
            backend_state: Some("Starting".to_string()),
            needs_login: false,
        };
        assert!(is_network_starting(&starting_ts));
        let items = build_tailscale_diagnostic_items(&starting_ts);
        assert_eq!(items[0].severity, DiagnosticSeverity::Info);

        let stopped_ts = TailscaleStatus {
            embedded_running: false,
            backend_state: Some("Stopped".to_string()),
            error: Some("service stopped".to_string()),
            ..starting_ts
        };
        assert!(!is_network_starting(&stopped_ts));
        let stopped_items = build_tailscale_diagnostic_items(&stopped_ts);
        assert_eq!(stopped_items[0].severity, DiagnosticSeverity::Error);
    }

    #[test]
    fn detects_clash_fake_ip_range_accurately() {
        assert!(is_clash_fake_ip(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(is_clash_fake_ip(Ipv4Addr::new(198, 18, 255, 254)));
        assert!(is_clash_fake_ip(Ipv4Addr::new(198, 19, 0, 1)));
        assert!(is_clash_fake_ip(Ipv4Addr::new(198, 19, 255, 255)));

        assert!(!is_clash_fake_ip(Ipv4Addr::new(198, 17, 255, 255)));
        assert!(!is_clash_fake_ip(Ipv4Addr::new(198, 20, 0, 1)));
        assert!(!is_clash_fake_ip(Ipv4Addr::new(100, 64, 0, 20)));
        assert!(is_clash_fake_ip_str("198.18.0.42"));
        assert!(!is_clash_fake_ip_str("100.64.0.10"));
        assert!(!is_clash_fake_ip_str("not-an-ip"));
    }

    #[test]
    fn detects_tailscale_cgnat_range() {
        assert!(is_tailscale_cgnat_ip(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_tailscale_cgnat_ip(Ipv4Addr::new(100, 64, 0, 20)));
        assert!(is_tailscale_cgnat_ip(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_tailscale_cgnat_ip(Ipv4Addr::new(100, 63, 255, 255)));
        assert!(!is_tailscale_cgnat_ip(Ipv4Addr::new(100, 128, 0, 1)));
    }

    #[test]
    fn classifies_gpu_matrix_honestly_across_vendors() {
        let rtx30_series = classify_gpu_encoder("NVIDIA GeForce RTX 3070", Some("NVIDIA")).unwrap();
        assert!(rtx30_series.hevc_8bit);
        assert!(rtx30_series.hevc_10bit_hdr);
        assert!(rtx30_series.hevc_444);
        assert!(!rtx30_series.av1_encode);
        assert!(rtx30_series.vendor.contains("MFT"));
        assert!(rtx30_series.notes.contains("HEVC 8-bit"));

        let rx6000_series = classify_gpu_encoder(
            "AMD Radeon RX 6800",
            Some("Advanced Micro Devices, Inc."),
        )
        .unwrap();
        assert!(rx6000_series.hevc_8bit);
        assert!(rx6000_series.hevc_10bit_hdr);
        assert!(!rx6000_series.hevc_444);
        assert!(!rx6000_series.av1_encode);
        assert!(rx6000_series.notes.contains("4:2:0"));
        assert!(rx6000_series.notes.contains("HEVC 8-bit"));

        let rtx4070 = classify_gpu_encoder("NVIDIA GeForce RTX 4070", Some("NVIDIA")).unwrap();
        assert!(rtx4070.av1_encode);
        assert!(rtx4070.hevc_444);

        assert!(classify_gpu_encoder("SudoMaker Virtual Display Adapter", None).is_none());
        assert!(classify_gpu_encoder("PrismDeskVDA Display", None).is_none());
        assert!(classify_gpu_encoder("Microsoft Basic Display Adapter", None).is_none());
    }

    #[test]
    fn generates_unified_copyable_clash_fix_snippet() {
        let snippet = build_clash_fix_snippet(&[
            "Desktop-A".to_string(),
            "Workstation-B".to_string(),
            "bad\ninjection".to_string(),
        ]);
        assert!(snippet.contains("100.64.0.0/10"));
        assert!(snippet.contains("fd7a:115c:a1e0::/48"));
        assert!(snippet.contains("fake-ip-filter"));
        assert!(snippet.contains("+.ts.net"));
        assert!(!snippet.contains("PROCESS-NAME,PrismDesk.exe,DIRECT"));
        assert!(snippet.contains("PROCESS-NAME,PrismDeskService.exe,DIRECT"));
        assert!(snippet.contains("PROCESS-NAME,prismdesk-net.exe,DIRECT"));
        assert!(snippet.contains("IP-CIDR,100.64.0.0/10,DIRECT,no-resolve"));
        assert!(snippet.contains("IP-CIDR6,fd7a:115c:a1e0::/48,DIRECT,no-resolve"));
        assert!(snippet.contains("PROCESS-NAME,tailscale.exe,DIRECT"));
        assert!(snippet.contains("PROCESS-NAME,tailscaled.exe,DIRECT"));
        assert!(!snippet.contains("Moonlight.exe"));
        assert!(!snippet.contains("sunshine.exe"));
        assert!(snippet.contains("\"desktop-a\""));
        assert!(snippet.contains("\"workstation-b\""));
        assert!(!snippet.contains("bad\ninjection"));
    }

    #[test]
    fn detects_clash_processes_and_route_hijack() {
        let tasklist_csv = "\"explorer.exe\",\"1234\",\"Console\",\"1\",\"45,000 K\"\n\
                            \"clash-verge.exe\",\"4567\",\"Console\",\"1\",\"80,000 K\"\n\
                            \"verge-mihomo.exe\",\"4568\",\"Console\",\"1\",\"60,000 K\"\n";
        let procs = detect_clash_processes_from_tasklist(tasklist_csv);
        assert_eq!(procs, vec!["clash-verge.exe", "verge-mihomo.exe"]);

        assert_eq!(
            analyze_route_egress(Some("Tailscale"), Some("Tailscale Tunnel"), Some("0.0.0.0")),
            RouteEgressVerdict::TailscaleDirect
        );
        assert_eq!(
            analyze_route_egress(Some("PrismDesk"), Some("Wintun Userspace Tunnel"), Some("0.0.0.0")),
            RouteEgressVerdict::TailscaleDirect
        );
        assert!(matches!(
            analyze_route_egress(Some("Mihomo"), Some("Meta Tunnel"), Some("0.0.0.0")),
            RouteEgressVerdict::ClashOrTunHijack(_)
        ));
        assert!(matches!(
            analyze_route_egress(Some("Ethernet"), Some("Intel"), Some("198.18.0.1")),
            RouteEgressVerdict::ClashOrTunHijack(_)
        ));
    }

    #[test]
    fn audits_unified_host_ipc_vda_and_legacy_port_conflicts() {
        let vda_ok = parse_vda_pnp_json(
            r#"{"FriendlyName":"SudoMaker Virtual Display Adapter","Status":"OK"}"#,
        );
        assert!(vda_ok.found && vda_ok.ok);
        assert_eq!(vda_ok.status_label, "OK");

        let vda_missing = parse_vda_pnp_json("");
        assert!(!vda_missing.found && !vda_missing.ok);
        assert_eq!(vda_missing.status_label, "Not Installed");

        let probe_ready = parse_host_ipc_probe_json(
            r#"{"PipePresent":true,"ServiceInstalled":true,"ServiceRunning":true,"ProcessRunning":true}"#,
        );
        assert!(probe_ready.pipe_present && probe_ready.service_running);

        let no_conflict = parse_legacy_streaming_port_listeners_json(
            r#"[{"LocalPort":47984,"OwningProcess":8888,"ProcessName":"prismdesk-service"},{"LocalPort":47989,"OwningProcess":8888,"ProcessName":"PrismDeskService"}]"#,
        );
        assert!(!no_conflict.has_conflict);

        let ok_item = build_host_ipc_diagnostic_item(&probe_ready, &no_conflict, AppRole::Host);
        assert_eq!(ok_item.category, DiagnosticCategory::HostIpc);
        assert_eq!(ok_item.severity, DiagnosticSeverity::Ok);
        assert!(ok_item.summary.contains(UNIFIED_HOST_PIPE_NAME));

        let legacy_conflict = parse_legacy_streaming_port_listeners_json(
            r#"[{"LocalPort":47984,"OwningProcess":4444,"ProcessName":"sunshine"},{"LocalPort":47989,"OwningProcess":4444,"ProcessName":"sunshine"}]"#,
        );
        assert!(legacy_conflict.has_conflict);
        assert_eq!(legacy_conflict.conflicts.len(), 2);

        let warn_item =
            build_host_ipc_diagnostic_item(&probe_ready, &legacy_conflict, AppRole::Host);
        assert_eq!(warn_item.category, DiagnosticCategory::HostIpc);
        assert_eq!(warn_item.severity, DiagnosticSeverity::Warn);
        assert!(warn_item.summary.contains("47984"));

        let stopped = HostIpcProbe::default();
        let client_info = build_host_ipc_diagnostic_item(&stopped, &no_conflict, AppRole::Client);
        assert_eq!(client_info.severity, DiagnosticSeverity::Info);
        let host_warn = build_host_ipc_diagnostic_item(&stopped, &no_conflict, AppRole::Host);
        assert_eq!(host_warn.severity, DiagnosticSeverity::Warn);
    }
}
