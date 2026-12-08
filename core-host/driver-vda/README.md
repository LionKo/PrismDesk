# PrismDesk Integrated Virtual Display (`driver-vda`)

`core-host/driver-vda/` integrates the **SudoMaker Virtual Display Adapter (SudoVDA / IDD)** interface directly into `PrismDeskService.exe` (`core-host/src/vda.rs`) for personal-use headless and privacy-blackout streaming.

## Design Goals
1. **Zero External Apollo Dependency**: `PrismDeskService.exe` talks directly to the Windows Display Configuration API (`QueryDisplayConfig` / `SetDisplayConfig`) and the SudoVDA device interface via SetupAPI (`SetupDiGetClassDevsW`) and `DeviceIoControl`.
2. **Reuse Existing Healthy SudoVDA**: On PCs where `SudoMaker Virtual Display Adapter` (`Root\SudoVDA`, PnP Status `OK`) is already installed, PrismDesk reuses it without modifying system drivers or certificates.
3. **Strict Personal-Use Certificate Policy**:
   - Production / default deployment verifies Windows-trusted Authenticode / catalog signatures and **never** silently imports self-signed certificates into `Cert:\LocalMachine\Root` or `Cert:\LocalMachine\TrustedPublisher`.
   - Personal-use self-signed VDA installation is strictly opt-in (requiring explicit dual-flag confirmation) and records exact PnP Instance IDs, published `oemXX.inf` names, and certificate thumbprints in `%ProgramData%\PrismDesk\ownership.json`.
4. **Guaranteed Physical Display Recovery**:
   - Before activating exclusive virtual-display / privacy blackout (`ensure_only_display` + `headless_mode`), `vda.rs` captures a `DisplayTopologySnapshot` of all active physical paths and modes.
   - On client disconnect, stream `/cancel`, `StopStreamingHost`, service shutdown (`SERVICE_CONTROL_STOP` / `SERVICE_CONTROL_SHUTDOWN`), or unexpected panic/drop, `VirtualDisplayManager` automatically calls `RestorePhysicalDisplays()` (falling back to `SDC_TOPOLOGY_EXTEND | SDC_APPLY` if the exact saved topology cannot be reapplied).

## Driver Identity & Interface Specification
- **Hardware ID**: `Root\SudoVDA`
- **Compatible Device Friendly Name**: `SudoMaker Virtual Display Adapter`
- **Device Interface Class GUID**: `{946A7B1A-EBBC-422A-A81F-F07C8D41D34F}`
- **Expected Staging Layout** (for personal-use driver packaging):
  ```text
  core-host/driver-vda/
  ├── README.md
  ├── vda-manifest.json
  └── payload/                 # Optional local personal-use binaries (not committed to git)
      ├── SudoVDA.inf
      ├── SudoVDA.cat
      ├── SudoVDA.dll          # UMDF 2.x Indirect Display Driver (IddCx)
      └── nefconc.exe          # Device node installer utility
  ```

## Supported Virtual Display Modes
- `2560x1440 @ 60Hz` (Office Crisp SDR / HDR)
- `2560x1440 @ 120Hz` (Smooth High-Refresh)
- `1920x1080 @ 60Hz / 120Hz` (Low-Bandwidth Saver)
- `3840x2160 @ 60Hz` (4K Desktop)
- Optional custom client-requested resolution clamped to `[800..=7680] x [600..=4320] @ [30..=240]Hz`.
