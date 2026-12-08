# PrismDesk Unified 4-in-1 Bill of Materials (BOM) & GPL-3.0 Compliance

> **Release Version**: `v0.1.6` (`PrismDesk-Setup-0.1.6-x64.exe`)  
> **Architecture**: Unified Single-Product Personal Remote Desktop (`PrismDesk.exe` + `PrismDeskService.exe` + `prismdesk-net.exe` + `PrismDeskVDA`)  
> **Primary License**: GNU General Public License v3.0 (`GPL-3.0-only`, see repository root [`LICENSE`](../LICENSE))  
> **Architecture Reference**: [`docs/UNIFIED_ARCHITECTURE.md`](../docs/UNIFIED_ARCHITECTURE.md)

---

## 1. Component Inventory & Licensing Matrix

PrismDesk packages **ONLY its own unified monorepo artifacts** — zero external standalone streaming client installers, zero external WebUI server installers, and zero bundled Tailscale installers.

| Component | Artifact / Crate | License | Bundled in Installer? | Upstream / Source | Notes & Security Gate |
|---|---|---|---|---|---|
| **PrismDesk Desktop App** (Tauri v2 · Rust + React/Tailwind + System Tray) | `PrismDesk.exe` (`src/`, `src-tauri/`) | **GPL-3.0** | Yes | This repository | Unified config `%LOCALAPPDATA%\PrismDesk\prismdesk.json` + unified logs `%LOCALAPPDATA%\PrismDesk\logs\prismdesk.log`; auto-start minimized to tray (`--minimized`) |
| **Native Embedded Streaming Client** (`core-client` + statically linked `moonlight-common-c`) | Linked inside `PrismDesk.exe` (`core-client/`) | **GPL-3.0** (`moonlight-common-c` + ENet/Reed-Solomon) | Yes (compiled statically into `PrismDesk.exe`) | `core-client/vendor/moonlight-common-c/` (`moonlight-stream/moonlight-common-c`) | Native Win32 stream window + D3D11 + Windows Media Foundation D3D11VA hardware decode (HEVC/H.264) + WASAPI audio + ultra-compact auto-hide HUD pill; zero external client binary spawned |
| **Shared Native Opus Audio Library** (`core-opus` · vendored Xiph `libopus 1.5.2`) | Statically linked inside `PrismDesk.exe` & `PrismDeskService.exe` (`core-opus/`) | **BSD-3-Clause** (Xiph.Org Foundation, GPL-3.0 compatible) | Yes (compiled statically) | `core-opus/vendor/opus/` (`xiph/opus`) | Shared low-latency 48 kHz stereo Opus encoder (host WASAPI loopback) and decoder (client RTP playback); zero external audio DLLs |
| **Unified Headless Host Engine** (`core-host`) | `PrismDeskService.exe` (`core-host/`) | **GPL-3.0** | Yes (Host Mode) | This repository (`core-host/`) | Runs as Windows Service (`PrismDeskService`) or foreground dev process; controlled exclusively over ACL-protected local Named Pipe `\\.\pipe\PrismDeskHostIPC`; **NO WebUI**, zero admin passwords; DXGI Desktop Duplication + Windows Media Foundation D3D11 HW encode (NVENC/AMF/QSV) + WASAPI loopback + `SendInput` |
| **Integrated Virtual Display Driver** (`PrismDeskVDA` / SudoVDA) | `driver-vda\` (`core-host/driver-vda/`) | **GPL-3.0** | Optional / Reuses existing healthy SudoVDA by default | Upstream SudoMaker Virtual Display Adapter | Default `KeepExisting` reuses an already-OK SudoVDA adapter untouched. `install-sudovda.ps1` NEVER silently imports self-signed certificates into `LocalMachine\Root` or `TrustedPublisher` (personal dev opt-in requires explicit `-AllowExperimentalSelfSignedCert -ConfirmSelfSignedRisk` and tracks exact thumbprints in `%ProgramData%\PrismDesk\ownership.json`). Clean uninstall restores physical displays (`DisplaySwitch /extend`) before removing exact owned PnP Instance IDs. |
| **Integrated Virtual Audio Sink** (`driver-audio\`) | `driver-audio\` (`core-host/driver-audio/`) | Microsoft WHQL-signed third-party virtual audio driver (e.g. Steam Streaming Speakers, ~55 KB) | Auto-staged on personal build / Reuses existing virtual sink by default | Local Windows DriverStore or user-supplied `-AudioPayloadDir` (binary payload gitignored) | Enables UU-style remote audio privacy (host speakers muted while remote client preserves full 48 kHz Opus audio). Default `KeepExisting` reuses any healthy virtual audio sink (Steam Streaming Speakers / VB-Cable / VoiceMeeter) untouched. On clean hosts, `install-virtual-audio.ps1` verifies Windows-trusted WHQL signature (zero root cert imports), registers the root `MEDIA` node via native SetupAPI, and tracks exact ownership in `%ProgramData%\PrismDesk\audio-ownership.json` for residue-free uninstallation. |
| **Microsoft Edge WebView2 Runtime** | Evergreen x64 | Microsoft Proprietary Redistributable License | Mode-dependent (see Section 2) | `https://developer.microsoft.com/en-us/microsoft-edge/webview2/` | Built into Windows 11; installer checks registry first and skips if present |
| **Embedded Network Engine** (`core-net` · Go `tailscale.com/tsnet`) | `prismdesk-net.exe` (`core-net/`) | **BSD-3-Clause** (upstream `tailscale.com/tsnet`, GPL-3.0 compatible) | Yes (size-trimmed via `ts_omit_*`) | This repository (`core-net/`) + `tailscale.com/tsnet` | Optional in-app Tailscale / Headscale userspace networking engine controlled strictly over ACL-protected local Named Pipe `\\.\pipe\PrismDeskNetIPC`. Runs isolated from system Tailscale (no Wintun driver, no OS route edits), enabling single-app OAuth login while preserving zero-intrusion system Tailscale reuse. |
| **Tailscale Windows Client** | Optional System Prerequisite | Core: BSD-3-Clause; Official Windows MSI: Tailscale ToS | **NO — External Prerequisite Only** | `https://tailscale.com/download/windows` | Official Tailscale MSI is never bundled; users may either sign in directly via embedded `prismdesk-net.exe` or reuse an already-installed system Tailscale client |

---

## 2. Transparent Installer Size Breakdown

Because PrismDesk eliminates external Qt/FFmpeg/WebUI engine bundles and uses Windows 11 built-in **D3D11 + Media Foundation + WASAPI + WebView2**, the unified footprint stays dramatically smaller:

| Build Variant (`build-installer.ps1 -WebView2Mode`) | WebView2 Payload Included | Approximate Unified Installer Size | Recommended Use Case |
|---|---|---|---|
| **Online Mode (`Online`, Default)** | WebView2 Evergreen Bootstrapper (~1.8 MB; skipped on Windows 11) | **~15 – 30 MB** | Windows 11 personal machines (WebView2 pre-installed) |
| **Offline Mode (`Offline`)** | WebView2 Evergreen Standalone x64 Installer (**~127 MB** for WebView2 runtime alone) | **~145 – 165 MB** | Air-gapped Windows 10/11 machines without internet access |

For direct personal deployment without NSIS, run [`installer/scripts/deploy-personal.ps1`](scripts/deploy-personal.ps1) straight from the compiled workspace output.

---

## 3. GPL-3.0 Source Correspondence & Reproducibility

1. **Corresponding Source**: Full source code for `src/`, `src-tauri/`, `core-client/` (including vendored `moonlight-common-c`), `core-opus/` (including vendored `libopus`), `core-host/`, `core-net/`, and `installer/` is distributed in this monorepo under `GPL-3.0` (with BSD-3-Clause GPL-compatible subcomponents `core-opus` and `core-net`).
2. **Native Build Scripts Included**:
   - Portable user-space LLVM-MinGW + Rust environment setup: [`scripts/dev-env.ps1`](../scripts/dev-env.ps1)
   - Embedded Go `tsnet` network engine build script: [`core-net/build.ps1`](../core-net/build.ps1)
   - Personal one-command deployment: [`installer/scripts/deploy-personal.ps1`](scripts/deploy-personal.ps1)
   - NSIS single-EXE build orchestrator: [`installer/build-installer.ps1`](build-installer.ps1) + [`installer/prismdesk.nsi`](prismdesk.nsi)
   - Automated zero-mutation script & compliance test suite: [`installer/scripts/test-installer-scripts.ps1`](scripts/test-installer-scripts.ps1)
3. **Firewall & Security Surface**:
   - Host streaming ports are scoped strictly to `PrismDeskService.exe` on `Private` (`LocalSubnet`) and Tailscale (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`): `TCP 47984, 47989, 48010` and `UDP 47998-48000, 48002, 48010`.
   - Zero WebUI port is exposed; pairing approval happens exclusively in-app over the ACL-protected local Named Pipe `\\.\pipe\PrismDeskHostIPC`.
