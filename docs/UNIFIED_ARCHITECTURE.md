# PrismDesk Unified 4-in-1 Architecture

> **Product Model**: Single-product, UU-style personal remote desktop for Windows 11 (`PrismDesk.exe` + `PrismDeskService.exe` + `PrismDeskVDA`), running on top of existing system **Tailscale**.  
> **License**: GPL-3.0 (`LICENSE` & [`installer/BOM.md`](../installer/BOM.md))  
> **Zero External Aggregation**: No external standalone streaming client, no external WebUI server, no `sunshine.conf`, no `Moonlight.ini`, and no admin web password.

---

## 1. System Topology

```mermaid
flowchart TB
    subgraph APP["prismdesk.exe (Tauri v2 · User Session · Single-Instance Tray Resident)"]
        UI["UU-Style Single-Screen Obsidian Glass UI<br/>ThisPcBar · DeviceGallery · HostSettingsDrawer<br/>In-App Pairing Approval · Unified Log Center"]
        TRAY["Single-Instance & System Tray Guard<br/>Local\\PrismDeskSingleInstanceMutex<br/>\\\\.\\pipe\\PrismDeskSingleInstanceWake (Local-Only)"]
        CFG["Unified Config & Logs<br/>%LOCALAPPDATA%\PrismDesk\prismdesk.json (allow_remote_control)<br/>%LOCALAPPDATA%\PrismDesk\logs\prismdesk.log"]
        CLIENT["core-client (Statically Linked moonlight-common-c + core-opus)<br/>Win32 Stream Window · In-Window HUD Pill<br/>D3D11 + Media Foundation HW Decode · Native libopus/WASAPI · 1:1 Mouse"]
        DIAG["Read-Only Preflight Guard<br/>Tailscale · Clash Fake-IP/Route · GPU · VDA · Host IPC"]
    end

    subgraph HOST["prismdesk-service.exe (core-host · Windows Service / Managed Background)"]
        IPC["ACL-Protected Local Named Pipe<br/>\\.\pipe\PrismDeskHostIPC (Zero WebUI)"]
        PROTO["GameStream-Compatible Host Protocol<br/>TCP 47984/47989/48010 · UDP 47998-48000"]
        MEDIA["DXGI Desktop Duplication + Media Foundation D3D11 HW Encode<br/>(NVENC / AMF / QSV) · WASAPI Loopback + core-opus (libopus) · SendInput"]
        VDA["Integrated Virtual Display Manager (driver-vda)<br/>SudoVDA / PrismDeskVDA · ensure_only_display · Physical Display Recovery"]
    end

    subgraph NET["External Network Base (Prerequisite)"]
        TS["System Tailscale (WireGuard / Wintun Kernel Datapath)<br/>100.64.0.0/10 · Low-Latency P2P Baseline"]
    end

    UI <-->|"Named Pipe IPC (Auto Lifecycle, Status, Atomic Pairing, Logs, Privacy)"| IPC
    UI --> CFG
    TRAY -->|"Restore & Focus Main Window"| UI
    CLIENT -->|"Direct Windows Sockets (TCP/UDP)"| TS
    TS <-->|"GameStream / RTSP / ENet"| PROTO
    PROTO --> MEDIA
    MEDIA --> VDA
    DIAG -->|"Read-Only Status & Route Checks"| TS
```

---

## 2. Monorepo Structure

| Path | Workspace Role | Key Responsibilities |
|---|---|---|
| `Cargo.toml` | Rust Workspace Root | Declares workspace members (`src-tauri`, `core-client`, `core-host`, `core-opus`) with `lto = true`, `opt-level = "s"`, `strip = true` release profile |
| `src/` | React 18 + Tailwind Frontend | UU-style single-screen Obsidian Glass UI (no mode-switcher tabs): `ThisPcBar` (unified local host toggle, privacy blackout, autostart-minimized), `DeviceGallery` ("我的设备" Bento peer cards & 3 quality presets), `HostSettingsDrawer` (paired clients, VDA settings, service details), `IncomingPairModal`, `LogCenterDrawer`, and read-only `DiagnosticsDrawer` |
| `src-tauri/` | Desktop Shell (`prismdesk.exe`) | Tauri v2 host, `tray.rs` (Windows single-instance guard via `Local\PrismDeskSingleInstanceMutex`, local-only wakeup pipe `\\.\pipe\PrismDeskSingleInstanceWake`, minimize-to-tray on close, `--minimized` autostart), `lib.rs` (automatic unified host lifecycle driven by `allow_remote_control`), `config.rs` (`prismdesk.json`), `logger.rs` (`prismdesk.log`), `tailscale.rs`, `diagnostics.rs`, `native_client.rs`, `host_ipc.rs` |
| `core-opus/` | Native Opus Audio (`prismdesk-opus`) | Statically compiled vendored `libopus` C library with safe Rust encoder/decoder bindings shared by `core-host` (WASAPI loopback -> 48kHz stereo Opus packets) and `core-client` (Opus RTP packets -> PCM -> WASAPI playback), zero external audio DLLs |
| `core-client/` | Native Streaming Client (`prismdesk-client`) | Vendored & statically compiled `moonlight-common-c` (C FFI via `build.rs`), RSA/X.509 client cert & GameStream HTTPS/pairing, native Win32 streaming window + HUD pill, D3D11 + Windows Media Foundation D3D11VA hardware decode (HEVC/H.264), `core-opus` (`libopus`) + WASAPI audio, Win32 1:1 absolute mouse & keyboard input |
| `core-host/` | Unified Host Engine (`prismdesk-service.exe`) | Headless Windows Service & managed background runner, ACL-protected `\\.\pipe\PrismDeskHostIPC` control plane, GameStream NVHTTP/RTSP/ENet host (compatible with both `core-client` and mobile/macOS Moonlight clients), DXGI Desktop Duplication, Windows Media Foundation D3D11 HW encoder (NVENC/AMF/QSV), WASAPI loopback + `core-opus` (`libopus`) audio encoding, `SendInput`, and `driver-vda/` virtual display management |
| `Start-PrismDesk.cmd` | Quick Launcher | One-click Windows launcher that prefers `target\x86_64-pc-windows-gnullvm\release\prismdesk.exe` (falling back to Debug), forwards CLI flags (e.g., `--minimized`), and triggers single-instance tray wakeup when PrismDesk is already running |
| `scripts/dev-env.ps1` | Portable Native Toolchain Helper | User-space activation of `%USERPROFILE%\.cargo\bin` (`stable-x86_64-pc-windows-gnullvm`) + `%LOCALAPPDATA%\PrismDesk-Toolchain\llvm-mingw\bin` (`ucrt-x86_64`, zero UAC, zero global PATH edits) |
| `installer/` | Single-Product Deployment & NSIS Packaging | `scripts/deploy-personal.ps1` (one-command personal deploy/uninstall), `prismdesk.nsi` (NSIS MUI2), `build-installer.ps1`, `scripts/configure-firewall.ps1`, `scripts/install-sudovda.ps1`, `scripts/uninstall-sudovda.ps1`, `scripts/test-installer-scripts.ps1`, `BOM.md` |

---

## 3. Native Windows Build (Zero UAC Toolchain)

PrismDesk compiles natively on Windows 11 using the portable user-space **LLVM-MinGW (`ucrt-x86_64`) + Rust (`stable-x86_64-pc-windows-gnullvm`)** environment without requiring Visual Studio Build Tools or Administrator rights:

```powershell
# 1. Activate portable Rust + LLVM-MinGW environment in current shell
. .\scripts\dev-env.ps1

# 2. Frontend typecheck & production bundle
npx tsc --noEmit
npm run build

# 3. Run all Rust workspace unit & integration tests
cargo test --workspace

# 4. Build release binaries:
#    - target\x86_64-pc-windows-gnullvm\release\prismdesk.exe
#    - target\x86_64-pc-windows-gnullvm\release\prismdesk-service.exe
cargo build --release --workspace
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

## 4. Multi-PC Deployment

### 4.1 Dry-Run Verification (Zero Mutation)

Always preview planned changes first:

```powershell
# Run full installer AST, compliance lint, and zero-mutation dry-run test suite
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\test-installer-scripts.ps1

# Preview personal install plan without modifying the host
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -DryRun
```

### 4.2 One-Command Personal Install (Run as Administrator)

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1
```

What `deploy-personal.ps1` does:
1. Installs `PrismDesk.exe` and `PrismDeskService.exe` into `C:\Program Files\PrismDesk\`.
2. Checks external system **Tailscale** (read-only; prints official download link if absent).
3. Registers auto-start minimized to system tray (`HKCU\...\Run\PrismDesk = "C:\Program Files\PrismDesk\PrismDesk.exe" --minimized`; skip with `-NoAutoStart`).
4. Registers `PrismDeskService` (`--service`, controlled strictly via `\\.\pipe\PrismDeskHostIPC`; skip with `-ClientOnly`).
5. Applies tightly scoped Windows Firewall rules bound to `PrismDeskService.exe` for `TCP 47984, 47989, 48010` and `UDP 47998-48000, 48002, 48010` on **Private `LocalSubnet`** and **Tailscale (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`)** only — zero WebUI ports opened.
6. Reuses an existing healthy `SudoMaker Virtual Display Adapter` automatically (`KeepExisting`), or installs `PrismDeskVDA` only when `-InstallVda` is explicitly passed.
7. Persists exact owned resource IDs in `%ProgramData%\PrismDesk\ownership.json`.

### 4.3 Clean Ownership-Verified Uninstall

```powershell
# Preview uninstall plan
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -Uninstall -DryRun

# Execute clean uninstall (drains PrismDeskService -> restores physical displays via DisplaySwitch /extend ->
# removes ONLY PrismDesk-owned VDA PnP Instance IDs, INFs, firewall rules, service, and binaries)
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -Uninstall
```

### 4.4 Single-`.exe` NSIS Installer Build (Optional)

When NSIS 3.x (`makensis.exe`) is installed (`winget install NSIS.NSIS`):

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\build-installer.ps1 -Version 0.2.0 -WebView2Mode Online
```

---

## 5. Security & Reliability Invariants

- **Single-Instance Tray Restore (UU-Style)**: `prismdesk.exe` holds a per-user Windows Named Mutex (`Local\PrismDeskSingleInstanceMutex`) for its process lifetime and listens on a local-only ACL-protected Named Pipe (`\\.\pipe\PrismDeskSingleInstanceWake`, `PIPE_REJECT_REMOTE_CLIENTS` + `D:P(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;BA)`). Duplicate launches never spawn a second tray icon or window — they wake and focus the existing window (unless `--minimized` is specified) and exit cleanly.
- **Unified Automatic Host Lifecycle**: Controlled by `allow_remote_control` in `prismdesk.json` (exposed directly in `ThisPcBar`). On startup, `prismdesk.exe` automatically starts `prismdesk-service.exe` in a non-blocking background thread when enabled, while strictly skipping auto-start if a legacy Apollo/Sunshine service occupies the configured default ports — never modifying or stopping unrelated services.
- **Zero WebUI Attack Surface**: All host administration (service toggle, virtual display blackout, incoming pair approval, client revocation, live logs) flows exclusively over the ACL-protected local Windows Named Pipe `\\.\pipe\PrismDeskHostIPC`.
- **Atomic In-App Pairing**: Incoming GameStream `/pair` requests pause until the host user explicitly approves the client's certificate SHA-256 fingerprint and 4-digit PIN inside PrismDesk UI.
- **Local-Only Disconnect**: Clicking Disconnect in PrismDesk or the in-window HUD calls `LiStopConnection` locally and never sends `/cancel` to terminate remote applications unless explicitly requested.
- **Root Certificate Red Line**: `install-sudovda.ps1` never silently imports self-signed certificates into `LocalMachine\Root` or `TrustedPublisher`. Personal-use self-signed dev mode requires BOTH `-AllowExperimentalSelfSignedCert` and `-ConfirmSelfSignedRisk`, and records exact thumbprints in `ownership.json` for clean removal.
- **Zero Ghost Displays**: `uninstall-sudovda.ps1` drains `PrismDeskService`, restores physical monitor topology (`DisplaySwitch.exe /extend`) *before* removing any virtual adapter, and rejects wildcard PnP Instance IDs.
- **100% Read-Only Network Diagnostics**: Clash/Mihomo Fake-IP (`198.18.0.0/15`) and route-egress checks never rewrite user proxy configs; they surface actionable copyable rule snippets only.
