# PrismDesk Unified Native Architecture (`v0.1.6`)

> **Product Model**: Single-product, UU/ToDesk-style native personal remote desktop for Windows 11 (`PrismDesk.exe` + `PrismDeskService.exe` + `prismdesk-net.exe` + `PrismDeskVDA` + `driver-audio`), supporting **embedded Tailscale (`tsnet`), system Tailscale, self-hosted Headscale, and Direct LAN**.  
> **License**: GPL-3.0 (`LICENSE` & [`installer/BOM.md`](../installer/BOM.md))  
> **Zero External Aggregation**: No external standalone streaming client, no external WebUI server, no `sunshine.conf`, no `Moonlight.ini`, and no admin web password.

---

## 1. System Topology

```mermaid
flowchart TB
    subgraph APP["prismdesk.exe (Tauri v2 · User Session · Single-Instance Tray Resident)"]
        UI["UU/ToDesk-Style Sidebar UI (Light & Dark Themes)<br/>DevicesView · HostView · DiagnosticsView · SettingsView<br/>NetworkAuthModal · PairingModal · IncomingPairModal · RemotePowerModal · UpdateModal"]
        TRAY["Single-Instance & System Tray Guard<br/>Local\\PrismDeskSingleInstanceMutex<br/>\\\\.\\pipe\\PrismDeskSingleInstanceWake (Local-Only)"]
        CFG["Unified Config, Logs & Updater<br/>%LOCALAPPDATA%\\PrismDesk\\prismdesk.json<br/>%LOCALAPPDATA%\\PrismDesk\\logs\\prismdesk.log<br/>GitHub Releases latest.json + SHA-256 Auto-Updater"]
        CLIENT["core-client (Statically Linked moonlight-common-c + core-opus)<br/>Native Win32 Stream Window · Auto-Hide Compact HUD Pill · Remote Hardware Cursor<br/>D3D11 + Media Foundation D3D11VA HW Decode · libopus/WASAPI · Clipboard/IME/DPI/Files"]
        NETMGR["Unified NetworkProvider (network.rs & tailscale.rs)<br/>Auto · EmbeddedTsnet · SystemTailscale · Headscale · DirectLan"]
        DIAG["Read-Only Preflight Guard<br/>Tailscale / Headscale · Clash Fake-IP/Route · GPU · VDA · Audio Sink · Host IPC"]
    end

    subgraph NETSIDE["prismdesk-net.exe (core-net · Go tailscale.com/tsnet · Optional Isolated Sidecar)"]
        NETIPC["ACL-Protected Local Named Pipe<br/>\\\\.\\pipe\\PrismDeskNetIPC (JSON-RPC)"]
        TSNET["Userspace WireGuard + gVisor Netstack<br/>In-App OAuth / Headscale · Zero Wintun / Zero OS Route Edits<br/>Client Outbound Tunnel · Host Inbound Relay · In-Process WhoIs"]
    end

    subgraph HOST["prismdesk-service.exe (core-host · Session 0 Supervisor -> Session 1 SYSTEM Worker)"]
        BROKER["Session Broker (session_broker.rs)<br/>Session 0 SCM Supervisor + KILL_ON_JOB_CLOSE Job Object<br/>Spawns --worker in Active Console Session (Lock Screen / UAC)"]
        IPC["ACL-Protected Local Named Pipe<br/>\\\\.\\pipe\\PrismDeskHostIPC (Zero WebUI)"]
        PROTO["GameStream + PrismDesk mTLS Host Protocol<br/>TCP 47984/47989/48010 · UDP 47998-48000<br/>/pair · /prismdesk/autopair · /privacy · /power · /prismdesk/{cursor,clipboard,displays,files}"]
        MEDIA["DXGI Desktop Duplication + Async Media Foundation D3D11 HW Encode<br/>(NVENC / AMF / QSV) · WASAPI Loopback + core-opus (libopus) · SendInput"]
        PRIV["Remote Privacy Suite (privacy.rs)<br/>driver-vda Blackout · driver-audio Virtual Sink Mute<br/>input_guard (WH_KEYBOARD_LL/WH_MOUSE_LL + Ctrl+Alt+Esc) · Disconnect Auto-Lock"]
    end

    subgraph SYSNET["Optional System Network Base"]
        SYSTS["System Tailscale (Wintun Kernel Datapath) / Local LAN"]
    end

    UI <-->|"Named Pipe IPC (Lifecycle, Status, Atomic Pairing, Privacy, Logs)"| IPC
    UI --> CFG
    TRAY -->|"Restore & Focus Main Window"| UI
    NETMGR <-->|"Named Pipe IPC (OAuth, Peers, Tunnel, Host Relay)"| NETIPC
    NETMGR -->|"Read-Only Status & Ping"| SYSTS
    CLIENT -->|"Direct Socket or Local Loopback Tunnel"| NETSIDE
    CLIENT -->|"Direct Windows Sockets (TCP/UDP)"| SYSTS
    TSNET <-->|"Encrypted WireGuard P2P / DERP"| PROTO
    SYSTS <-->|"GameStream / RTSP / ENet"| PROTO
    BROKER --> PROTO
    PROTO --> MEDIA
    PROTO --> PRIV
    PROTO -.->|"WhoIs (System CLI or prismdesk-net IPC)"| NETIPC
    DIAG -->|"Read-Only Probes"| NETMGR
```

---

## 2. Monorepo Structure

| Path | Workspace Role | Key Responsibilities |
|---|---|---|
| `Cargo.toml` | Rust Workspace Root | Declares workspace members (`src-tauri`, `core-client`, `core-host`, `core-opus`) with `lto = true`, `opt-level = "s"`, `strip = true`, `panic = "abort"` release profile |
| `src/` | React 18 + Tailwind Frontend | UU/ToDesk-style light/dark UI with persistent `Sidebar`: `DevicesView` (peer cards, LAN add/remove, 3 quality presets, remote power menu), `HostView` (local host toggle, Remote Privacy Suite controls, paired clients, incoming approvals), `DiagnosticsView` (read-only preflight + unified log viewer), `SettingsView` (preferences, version display & updater), plus `NetworkAuthModal`, `PairingModal`, `IncomingPairModal`, `RemotePowerModal`, `UpdateModal`, `ShortcutModal`, and `AdvancedSettingsDrawer` |
| `src-tauri/` | Desktop Shell (`prismdesk.exe`) | Tauri v2 host: `tray.rs` (Windows single-instance guard via `Local\PrismDeskSingleInstanceMutex` & `\\.\pipe\PrismDeskSingleInstanceWake`, minimize-to-tray, `--minimized`), `lib.rs` (auto host lifecycle), `config.rs` (`prismdesk.json`), `logger.rs` (`prismdesk.log`), `network.rs` & `tailscale.rs` (multi-provider networking), `updater.rs` (GitHub Releases `latest.json` + SHA-256 updater), `diagnostics.rs`, `native_client.rs`, `host_ipc.rs` |
| `core-opus/` | Native Opus Audio (`prismdesk-opus`) | Statically compiled vendored Xiph `libopus 1.5.2` (BSD-3-Clause) with safe Rust encoder/decoder bindings shared by `core-host` and `core-client`, zero external audio DLLs |
| `core-client/` | Native Streaming Client (`prismdesk-client`) | Vendored & statically compiled `moonlight-common-c` (C FFI via `build.rs`), RSA/X.509 client cert & GameStream/Keep-Alive mTLS client (`gamestream.rs`), native Win32 streaming window (`window.rs`) + ultra-compact auto-hide HUD pill (`hud.rs`), remote hardware `HCURSOR` cache (`cursor.rs`), bidirectional Win32 clipboard sync (`clipboard.rs`), D3D11 + Media Foundation D3D11VA HW decode (`decoder.rs`), `core-opus` + WASAPI audio (`audio.rs`), 1:1 aspect-fit mouse, blur key-release, IME & chord hotkeys (`input.rs`) |
| `core-host/` | Unified Host Engine (`prismdesk-service.exe`) | Headless Windows Service (`--service` Session 0 Supervisor → `--worker` Session 1 `SYSTEM` worker via `session_broker.rs`) & user background runner; ACL-protected `\\.\pipe\PrismDeskHostIPC`; GameStream + mTLS NVHTTP/RTSP/ENet host (`/pair`, `/prismdesk/autopair`, `/privacy`, `/power`, `/prismdesk/cursor`, `/prismdesk/clipboard`, `/prismdesk/displays`, `/prismdesk/files/*`), Tailscale WhoIs verifier (`tailscale_whois.rs`), DXGI Desktop Duplication + pointer shape capture (`capture.rs`, `cursor.rs`), bidirectional clipboard (`clipboard.rs`), token-scoped streaming file transfer (`files.rs`), async Media Foundation D3D11 HW encoder (`encoder.rs`), WASAPI loopback + `core-opus` (`audio.rs`), `SendInput` (`input.rs`), Remote Privacy Suite & `SendSAS` (`privacy.rs`, `vda.rs`, `audio_privacy.rs`, `input_guard.rs`, `power.rs`), plus `driver-vda/` & `driver-audio/` manifests |
| `core-net/` | Embedded Network Engine (`prismdesk-net.exe`) | Isolated Go `tailscale.com/tsnet` sidecar (`core-net/README.md`) controlled over `\\.\pipe\PrismDeskNetIPC`; provides in-app Tailscale OAuth & Headscale login, client outbound tunnels, host inbound relays, and millisecond in-process WhoIs without Wintun or OS route changes; size-trimmed via `ts_omit_*` (`core-net/build.ps1`) |
| `poc/tsnet-relay/` | Network PoC & Benchmark Suite | Standalone non-invasive `tsnet` relay & 25/50/80 Mbps RTP-style UDP latency/jitter benchmark suite (`poc/tsnet-relay/README.md`) |
| `Start-PrismDesk.cmd` | Quick Launcher | One-click Windows launcher preferring `target\x86_64-pc-windows-gnullvm\release\prismdesk.exe` (falling back to Debug), forwarding CLI flags (e.g., `--minimized`), and triggering single-instance tray wakeup |
| `scripts/dev-env.ps1` | Portable Native Toolchain Helper | User-space activation of `%USERPROFILE%\.cargo\bin` (`stable-x86_64-pc-windows-gnullvm`) + `%LOCALAPPDATA%\PrismDesk-Toolchain\llvm-mingw\bin` (`ucrt-x86_64`, zero UAC, zero global PATH edits) |
| `installer/` | Single-Product Deployment & NSIS Packaging | `scripts/deploy-personal.ps1`, `prismdesk.nsi`, `build-installer.ps1`, `scripts/configure-firewall.ps1`, `scripts/install-sudovda.ps1`, `scripts/uninstall-sudovda.ps1`, `scripts/install-virtual-audio.ps1`, `scripts/uninstall-virtual-audio.ps1`, `scripts/test-installer-scripts.ps1`, `BOM.md` |
| `.github/workflows/` | CI & Automated Releases | `ci.yml` (Node + Rust `gnullvm` workspace tests + Go `core-net` tests + installer dry-run suite) and `release.yml` (tag-driven NSIS installer + `SHA256SUMS.txt` + `latest.json` GitHub Release publishing) |

---

## 3. Key Subsystem Designs

### 3.1 Session 0 Supervisor → Session 1 `SYSTEM` Worker (`core-host/src/session_broker.rs`)
- When installed as a Windows Service (`PrismDeskService.exe --service`), Windows SCM runs the process in Session 0 where `IDXGIOutputDuplication`, WASAPI loopback, and `SendInput` are blocked by OS session isolation.
- The Session 0 supervisor attaches a `KILL_ON_JOB_CLOSE` Job Object and spawns `PrismDeskService.exe --worker` into the active interactive console session (`WTSGetActiveConsoleSessionId`) with the `LocalSystem` token.
- Result: seamless capture and input injection across the normal desktop, Windows Lock Screen (`Winlogon`), and UAC prompts; shared persistent service data lives in `C:\ProgramData\PrismDesk`.

### 3.2 Multi-Provider Networking (`src-tauri/src/network.rs` + `core-net/`)
PrismDesk supports four selectable pathways (plus `Auto` resolution):
1. **Embedded Tailscale (`EmbeddedTsnet`)**: Runs isolated `prismdesk-net.exe` (`tailscale.com/tsnet`) with in-app browser OAuth login. No official Tailscale client installation, no Wintun adapter, and no OS routing-table modifications required.
2. **System Tailscale (`SystemTailscale`)**: Zero-intrusion reuse of pre-installed system Tailscale (Wintun kernel datapath), preserving existing profiles, exit nodes, DNS, and enterprise policies.
3. **Self-Hosted Headscale (`Headscale`)**: Runs `prismdesk-net.exe` against a user-specified Headscale `ControlURL` (supporting browser OAuth or pre-auth key).
4. **Direct LAN (`DirectLan`)**: Account-free manual IP/hostname peer management on trusted local networks using standard 4-digit PIN pairing.

### 3.3 Remote Privacy Suite (`core-host/src/privacy.rs`)
Coordinated end-to-end privacy protection togglable from `HostView`, the streaming HUD, or `Ctrl + Alt + Shift + P` (via mTLS `/privacy`):
- **Display Blackout (`vda.rs` + `driver-vda`)**: Activates exclusive virtual display (`ensure_only_display`) so physical monitors turn off while the remote desktop renders on the virtual adapter; captures a `DisplayTopologySnapshot` beforehand and restores physical monitors automatically on disconnect, service stop, or drop.
- **Virtual Audio Sink Mute (`audio_privacy.rs` + `driver-audio`)**: Switches host default render endpoint to a WHQL-signed virtual audio sink (reusing Steam Streaming Speakers / VB-Cable / VoiceMeeter or installing staged WHQL driver) so local speakers stay silent while the remote client receives full 48 kHz Opus audio.
- **Local Physical Input Guard (`input_guard.rs`)**: Installs low-level `WH_KEYBOARD_LL` & `WH_MOUSE_LL` hooks blocking local physical input while allowing remote `SendInput` tagged with `PRISMDESK_INPUT_EXTRA_INFO`. Local physical users can always break out immediately via **`Ctrl + Alt + Esc`** (restoring displays/audio/input) or Windows **`Ctrl + Alt + Del`**.
- **Disconnect Auto-Lock**: Optional cancellable delay timer (0–60s) that locks the Windows workstation when a remote session ends (never triggered inadvertently during service shutdown).

### 3.4 In-App Auto-Updater & Version Management (`src-tauri/src/updater.rs`)
- Queries GitHub Releases (`LionKo/PrismDesk` by default) via `latest.json` and `SHA256SUMS.txt`, supports custom channel overrides (`PRISMDESK_UPDATE_URL`, `PRISMDESK_UPDATE_REPO`, `PRISMDESK_GITHUB_TOKEN`), emits live download progress over `prismdesk://update-progress`, verifies SHA-256 checksums before launching the NSIS updater, and distinguishes `installed` vs `portable` deployments.

---

## 4. Native Windows Build (Zero UAC Toolchain)

PrismDesk compiles natively on Windows 11 using the portable user-space **LLVM-MinGW (`ucrt-x86_64`) + Rust (`stable-x86_64-pc-windows-gnullvm`) + Go** environment without requiring Visual Studio Build Tools or Administrator rights:

```powershell
# 1. Activate portable Rust + LLVM-MinGW environment in current shell
. .\scripts\dev-env.ps1

# 2. Frontend typecheck & production bundle
npx tsc --noEmit
npm run build

# 3. Run all Rust workspace unit & integration tests
cargo test --workspace

# 4. Build release Rust binaries:
#    - target\x86_64-pc-windows-gnullvm\release\prismdesk.exe
#    - target\x86_64-pc-windows-gnullvm\release\prismdesk-service.exe
cargo build --release --workspace

# 5. Build & test embedded Go tsnet network engine (prismdesk-net.exe)
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\core-net\build.ps1
Push-Location .\core-net; go test -v -count=1 -timeout 90s ./...; Pop-Location
```

One-liner invocation via `scripts/dev-env.ps1 -Run`:

```powershell
.\scripts\dev-env.ps1 -Run "cargo test --workspace"
```

Quick launch after building:

```powershell
# Prefers target\x86_64-pc-windows-gnullvm\release\prismdesk.exe (falls back to debug)
# If PrismDesk is already running in the tray, restores and focuses the existing main window
.\Start-PrismDesk.cmd

# Silent tray-resident start (does not pop up an already-running instance)
.\Start-PrismDesk.cmd --minimized
```

---

## 5. Multi-PC Deployment & Packaging

### 5.1 Dry-Run Verification (Zero Mutation)

Always preview planned changes first:

```powershell
# Run full installer AST, compliance lint, and zero-mutation dry-run test suite
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\test-installer-scripts.ps1

# Preview personal install plan without modifying the host
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -DryRun
```

### 5.2 One-Command Personal Install (Run as Administrator)

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1
```

What `deploy-personal.ps1` does:
1. Installs `PrismDesk.exe`, `PrismDeskService.exe`, and (when built) `prismdesk-net.exe` into `C:\Program Files\PrismDesk\`.
2. Checks external system **Tailscale** (read-only; users may also use embedded `prismdesk-net.exe` without system Tailscale).
3. Registers auto-start minimized to system tray (`HKCU\...\Run\PrismDesk = "C:\Program Files\PrismDesk\PrismDesk.exe" --minimized`; skip with `-NoAutoStart`).
4. Registers `PrismDeskService` (`--service`, controlled strictly via `\\.\pipe\PrismDeskHostIPC`; skip with `-ClientOnly`).
5. Applies tightly scoped Windows Firewall rules bound to `PrismDeskService.exe` for `TCP 47984, 47989, 48010` and `UDP 47998-48000, 48002, 48010` on **Private `LocalSubnet`** and **Tailscale (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`)** only — zero WebUI ports opened.
6. Reuses existing healthy `SudoMaker Virtual Display Adapter` (`KeepExisting`; pass `-InstallVda` for opt-in VDA install) and virtual audio sink (`install-virtual-audio.ps1`; skip with `-SkipVirtualAudio`).
7. Persists exact owned resource IDs in `%ProgramData%\PrismDesk\ownership.json` and `%ProgramData%\PrismDesk\audio-ownership.json`.

### 5.3 Clean Ownership-Verified Uninstall

```powershell
# Preview uninstall plan
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -Uninstall -DryRun

# Execute clean uninstall (drains PrismDeskService -> restores physical displays via DisplaySwitch /extend ->
# removes ONLY PrismDesk-owned VDA & virtual audio PnP Instance IDs, INFs, firewall rules, service, and binaries)
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -Uninstall
```

### 5.4 Single-`.exe` NSIS Installer Build & GitHub Release

When NSIS 3.x (`makensis.exe`) is available (portable `%LOCALAPPDATA%\PrismDesk-Toolchain\nsis` or system install):

```powershell
# Automatically reads version from src-tauri/tauri.conf.json (or override with -Version)
# Generates installer/dist/PrismDesk-Setup-<ver>-x64.exe, SHA256SUMS.txt, and latest.json
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\build-installer.ps1 -WebView2Mode Online
```

Pushing a Git tag `v*` triggers `.github/workflows/release.yml`, which builds `prismdesk.exe`, `prismdesk-service.exe`, `prismdesk-net.exe`, the NSIS installer, `SHA256SUMS.txt`, and `latest.json`, then publishes them to GitHub Releases.

---

## 6. Security & Reliability Invariants

- **Single-Instance Tray Restore**: `prismdesk.exe` holds a per-user Windows Named Mutex (`Local\PrismDeskSingleInstanceMutex`) and listens on a local-only ACL-protected Named Pipe (`\\.\pipe\PrismDeskSingleInstanceWake`, `PIPE_REJECT_REMOTE_CLIENTS` + `D:P(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;BA)`).
- **Zero WebUI Attack Surface**: All host administration flows exclusively over ACL-protected local Named Pipe `\\.\pipe\PrismDeskHostIPC`; embedded network control flows exclusively over `\\.\pipe\PrismDeskNetIPC`. Port `47990` is never opened.
- **Strict Identity & mTLS Controls**:
  - Incoming `/pair` requests pause for explicit atomic in-app approval (certificate SHA-256 fingerprint + 4-digit PIN).
  - Optional `/prismdesk/autopair` strictly requires a verified Tailscale CGNAT/ULA source IP (`100.64.0.0/10` or `fd7a:115c:a1e0::/48`) owned by the exact same Tailscale `UserID`, rejecting `Tagged` and `ShareeNode` peers.
  - Sensitive remote endpoints (`/privacy`, `/power`, `/prismdesk/cursor`, `/prismdesk/clipboard`, `/prismdesk/displays`, `/prismdesk/files/*`) strictly require mutual TLS (`mTLS`) client certificate authentication against paired clients; file uploads sanitize filenames against path traversal and stream directly to disk, while file downloads only serve files explicitly copied to the remote clipboard (`CF_HDROP`) via opaque random tokens.
- **Local-Only Disconnect**: Clicking Disconnect in PrismDesk, the HUD, or pressing `Ctrl+Alt+Shift+Q` calls `LiStopConnection` locally and never terminates remote running applications.
- **Root Certificate Red Line**: `install-sudovda.ps1` never silently imports self-signed certificates into `LocalMachine\Root` or `TrustedPublisher` (personal dev opt-in requires both `-AllowExperimentalSelfSignedCert` and `-ConfirmSelfSignedRisk`); `install-virtual-audio.ps1` only installs Windows-trusted WHQL-signed drivers.
- **Zero Ghost Displays or Stuck Privacy States**: Physical display topology, host audio endpoints, and low-level input hooks are restored in strict teardown order on disconnect, `Ctrl+Alt+Esc` emergency escape, service stop, `Drop`, and uninstall (`DisplaySwitch /extend` runs before removing exact owned PnP Instance IDs).
- **100% Read-Only Network Diagnostics**: Clash/Mihomo Fake-IP (`198.18.0.0/15`) and route-egress checks never rewrite user proxy configs; they surface actionable copyable rule snippets only.
