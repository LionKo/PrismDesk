# PrismDesk Integrated Virtual Audio Sink (`driver-audio`)

`core-host/driver-audio/` integrates a Windows WHQL-signed virtual audio render sink into PrismDesk's unified installer (`PrismDesk-Setup-*-x64.exe`) so that remote sessions can **mute the host's physical speakers while preserving full 48 kHz Opus audio on the remote client**.

## How It Works
1. **Reuse First (`KeepExisting`)**: During installation, `installer/scripts/install-virtual-audio.ps1` checks for any already-healthy virtual audio render sink (`Steam Streaming Speakers`, `VB-Audio Virtual Cable`, `VoiceMeeter`, etc.). If one is already installed, PrismDesk reuses it untouched and does not install a duplicate driver.
2. **One-Click WHQL Install on Clean Machines**: If no virtual audio sink is present and a Windows-trusted WHQL-signed `.inf/.cat/.sys` payload is staged in `driver-audio/payload/`, the installer:
   - Verifies the Authenticode catalog signature (`Status == Valid`, non-self-signed — NEVER imports self-signed root certificates).
   - Stages the driver via `pnputil.exe /add-driver ... /install`.
   - Creates the root-enumerated `MEDIA` device node (e.g. `ROOT\SteamStreamingSpeakers`) via native Win32 `SetupAPI` + `newdev.dll` (`UpdateDriverForPlugAndPlayDevicesW`) when needed.
   - Records exact created PnP Instance IDs and published `oemXX.inf` names in `%ProgramData%\PrismDesk\audio-ownership.json`.
3. **Guaranteed Runtime & Uninstall Cleanup**:
   - At runtime, `core-host/src/audio_privacy.rs` switches the default render endpoint via Windows `IPolicyConfig` when remote privacy mute is active, and restores the original default endpoint on disconnect, service stop, or `Drop`.
   - On uninstall, `installer/scripts/uninstall-virtual-audio.ps1` removes **only** the exact instances and INFs owned by PrismDesk in `audio-ownership.json`, never touching pre-existing Steam/VB-Cable/VoiceMeeter drivers.

## Staging Layout for Unified Installer Packaging
```text
core-host/driver-audio/
├── README.md
├── audio-manifest.json
└── payload/                        # Local signed binaries (gitignored; auto-harvested by build-installer.ps1)
    ├── SteamStreamingSpeakers.inf
    ├── SteamStreamingSpeakers.cat
    └── SteamStreamingSpeakers.sys
```

When running `installer/build-installer.ps1`, you can either:
- Let the script automatically harvest the WHQL-signed `SteamStreamingSpeakers` driver from the build host's Windows DriverStore (`C:\Windows\System32\DriverStore\FileRepository\steamstreamingspeakers.inf_*`), or
- Pass `-AudioPayloadDir <path>` pointing to any Windows-trusted WHQL-signed virtual audio driver folder.
