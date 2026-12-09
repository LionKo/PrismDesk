; ============================================================================
; PrismDesk Unified 4-in-1 Single-Product Windows Installer (NSIS 3.x + MUI2)
; License: GPL-3.0 (See LICENSE and installer/BOM.md)
;
; Architecture: True Single-Product Personal Remote Desktop (Tailscale Base)
;   - Packages ONLY PrismDesk's own unified artifacts:
;       1. PrismDesk.exe        (Desktop UI + Native Embedded core-client + System Tray)
;       2. PrismDeskService.exe (Unified Headless core-host Service over Named Pipe)
;       3. driver-vda\          (Integrated PrismDeskVDA / SudoVDA virtual display driver)
;       4. driver-audio\        (Integrated WHQL-signed virtual audio sink for host-mute privacy)
;       5. scripts\             (Ownership-tracked firewall, VDA, virtual audio, and deploy scripts)
;   - ZERO external standalone streaming clients or external WebUI servers bundled.
;   - Tailscale is checked strictly as a read-only external prerequisite (with link/hint if absent).
;   - Supports auto-start minimized to system tray ("$INSTDIR\PrismDesk.exe" --minimized).
;   - Clean uninstaller: drains PrismDeskService -> restores physical display topology ->
;     removes ONLY PrismDesk-owned VDA PnP Instance IDs, INF packages, firewall rules,
;     service, and binaries (zero ghost virtual display residue).
; ============================================================================

Unicode True
SetCompressor /SOLID lzma
ManifestDPIAware true
RequestExecutionLevel admin

!include "MUI2.nsh"
!include "nsDialogs.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"
!include "FileFunc.nsh"

; ----------------------------------------------------------------------------
; Build-time defines (overridden by installer/build-installer.ps1)
; ----------------------------------------------------------------------------
!ifndef PRODUCT_NAME
  !define PRODUCT_NAME "PrismDesk"
!endif
!ifndef PRODUCT_VERSION
  !define PRODUCT_VERSION "0.1.10"
!endif
!ifndef ICON_HASH
  !define ICON_HASH "${PRODUCT_VERSION}"
!endif
!define APP_ICON_FILENAME "prismdesk-${ICON_HASH}.ico"
!ifndef PRODUCT_PUBLISHER
  !define PRODUCT_PUBLISHER "PrismDesk Open Source Contributors"
!endif
!ifndef STAGING_DIR
  !define STAGING_DIR "dist\staging"
!endif
!ifndef OUTPUT_EXE
  !define OUTPUT_EXE "dist\PrismDesk-Setup-${PRODUCT_VERSION}-x64.exe"
!endif
!ifndef WEBVIEW2_MODE
  !define WEBVIEW2_MODE "Online"
!endif

!define UNINST_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCT_NAME}"
!define RUN_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define SERVICE_NAME "PrismDeskService"

Name "${PRODUCT_NAME} ${PRODUCT_VERSION}"
OutFile "${OUTPUT_EXE}"
InstallDir "$PROGRAMFILES64\${PRODUCT_NAME}"
InstallDirRegKey HKLM "Software\${PRODUCT_NAME}" "InstallDir"
BrandingText "${PRODUCT_NAME} ${PRODUCT_VERSION} · Unified 4-in-1 · GPL-3.0"

; ----------------------------------------------------------------------------
; Installer State Variables
; ----------------------------------------------------------------------------
Var RoleHostMode              ; 1 = Unified Client + Host (default for personal PC), 0 = Client-only
Var AutoStartMinimized        ; 1 = Start minimized to system tray on Windows login (default)
Var TailscaleFound            ; 1 = System Tailscale detected (read-only)
Var TailscaleStatusText       ; Human-readable prerequisite hint
Var VdaReuseExisting          ; 1 = Reuse existing healthy SudoVDA if present (default)
Var InstallVirtualAudio       ; 1 = Reuse existing or install bundled WHQL virtual audio sink (default)
Var ProgramDataDir            ; Resolved %ProgramData%\PrismDesk (runtime env lookup)
Var OwnershipJsonPath         ; Resolved %ProgramData%\PrismDesk\ownership.json
Var AudioOwnershipJsonPath    ; Resolved %ProgramData%\PrismDesk\audio-ownership.json
Var IsUpgradeMode             ; 1 = In-place upgrade (/UPDATE=1), preserves existing role/autostart
Var RelaunchAfterInstall      ; 1 = Relaunch PrismDesk.exe de-elevated on install success (/RELAUNCH=1)

; Dialog Control Handles
Var hOptionsDialog
Var hRadioUnified
Var hRadioClientOnly
Var hChkAutoStart
Var hChkReuseVda
Var hChkVirtualAudio
Var hLblTailscale

; ----------------------------------------------------------------------------
; Modern UI 2 Configuration & Pages
; ----------------------------------------------------------------------------
!define MUI_ABORTWARNING
!if /FileExists "${STAGING_DIR}\icon.ico"
  !define MUI_ICON "${STAGING_DIR}\icon.ico"
  !define MUI_UNICON "${STAGING_DIR}\icon.ico"
!endif
!define MUI_WELCOMEPAGE_TITLE "欢迎安装 ${PRODUCT_NAME} ${PRODUCT_VERSION}"
!define MUI_WELCOMEPAGE_TEXT "PrismDesk 是一款四合一原生个人远程桌面（内置原生串流客户端、无 WebUI 后台宿主服务 PrismDeskService、集成虚拟显示器与系统托盘常驻），基于系统级 Tailscale 组网运行。$\r$\n$\r$\n所有配置统一保存在 prismdesk.json，所有日志统一汇总于 prismdesk.log。"

!insertmacro MUI_PAGE_WELCOME
!if /FileExists "${STAGING_DIR}\LICENSE"
  !insertmacro MUI_PAGE_LICENSE "${STAGING_DIR}\LICENSE"
!else
  !insertmacro MUI_PAGE_LICENSE "..\LICENSE"
!endif
Page custom OptionsPageCreate OptionsPageLeave
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES

!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION "LaunchPrismDeskDeElevated"
!define MUI_FINISHPAGE_RUN_TEXT "启动 ${PRODUCT_NAME}"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

; ----------------------------------------------------------------------------
; Initialization & Read-Only Tailscale Prerequisite Check
; ----------------------------------------------------------------------------
Function .onInit
  ${If} ${RunningX64}
    SetRegView 64
  ${Else}
    MessageBox MB_ICONSTOP|MB_OK "PrismDesk 仅支持 64 位 Windows 10/11 系统。"
    Abort
  ${EndIf}

  ; Resolve %ProgramData%\PrismDesk reliably across all shell contexts
  ReadEnvStr $0 "ProgramData"
  ${If} $0 == ""
    StrCpy $0 "C:\ProgramData"
  ${EndIf}
  StrCpy $ProgramDataDir "$0\PrismDesk"
  StrCpy $OwnershipJsonPath "$ProgramDataDir\ownership.json"
  StrCpy $AudioOwnershipJsonPath "$ProgramDataDir\audio-ownership.json"

  ; Defaults for personal multi-PC deployment
  StrCpy $RoleHostMode "1"
  StrCpy $AutoStartMinimized "1"
  StrCpy $VdaReuseExisting "1"
  StrCpy $InstallVirtualAudio "1"
  StrCpy $TailscaleFound "0"
  StrCpy $IsUpgradeMode "0"
  StrCpy $RelaunchAfterInstall "0"

  ; Optional CLI flags for unattended deployment & auto-update
  ${GetParameters} $0

  ${GetOptions} $0 "/UPDATE=" $1
  ${If} $1 == "1"
    StrCpy $IsUpgradeMode "1"
  ${EndIf}

  ${GetOptions} $0 "/RELAUNCH=" $1
  ${If} $1 == "1"
    StrCpy $RelaunchAfterInstall "1"
  ${EndIf}

  ; Preserve existing deployment role & tray auto-start preference on in-place upgrade
  ${If} $IsUpgradeMode == "1"
    ReadRegStr $2 HKLM "Software\${PRODUCT_NAME}" "Role"
    ${If} $2 == "0"
      StrCpy $RoleHostMode "0"
    ${ElseIf} $2 == "1"
      StrCpy $RoleHostMode "1"
    ${EndIf}

    ReadRegStr $2 HKCU "${RUN_REG_KEY}" "${PRODUCT_NAME}"
    ${If} $2 == ""
      StrCpy $AutoStartMinimized "0"
    ${Else}
      StrCpy $AutoStartMinimized "1"
    ${EndIf}
  ${EndIf}

  ${GetOptions} $0 "/ROLE=" $1
  ${If} $1 == "client"
    StrCpy $RoleHostMode "0"
  ${ElseIf} $1 == "host"
    StrCpy $RoleHostMode "1"
  ${EndIf}

  ${GetOptions} $0 "/AUTOSTART=" $1
  ${If} $1 == "0"
    StrCpy $AutoStartMinimized "0"
  ${ElseIf} $1 == "1"
    StrCpy $AutoStartMinimized "1"
  ${EndIf}

  ${GetOptions} $0 "/VDA_POLICY=" $1
  ${If} $1 == "managed"
    StrCpy $VdaReuseExisting "0"
  ${ElseIf} $1 == "keep"
    StrCpy $VdaReuseExisting "1"
  ${EndIf}

  ${GetOptions} $0 "/AUDIO_INSTALL=" $1
  ${If} $1 == "0"
    StrCpy $InstallVirtualAudio "0"
  ${ElseIf} $1 == "1"
    StrCpy $InstallVirtualAudio "1"
  ${EndIf}

  Call CheckTailscalePrerequisite
FunctionEnd

Function CheckTailscalePrerequisite
  StrCpy $TailscaleFound "0"
  ${If} ${FileExists} "$PROGRAMFILES64\Tailscale\tailscale.exe"
    StrCpy $TailscaleFound "1"
  ${ElseIf} ${FileExists} "$PROGRAMFILES32\Tailscale\tailscale.exe"
    StrCpy $TailscaleFound "1"
  ${Else}
    ReadRegStr $0 HKLM "SYSTEM\CurrentControlSet\Services\Tailscale" "ImagePath"
    ${If} $0 != ""
      StrCpy $TailscaleFound "1"
    ${EndIf}
  ${EndIf}

  ${If} $TailscaleFound == "1"
    StrCpy $TailscaleStatusText "已检测到系统级 Tailscale（只读复用，不会改动任何现有路由、DNS 或账号配置）。"
  ${Else}
    StrCpy $TailscaleStatusText "未检测到 Tailscale（外置网络前置）：可先完成 PrismDesk 安装，随后从 https://tailscale.com/download/windows 安装官方 Tailscale。"
  ${EndIf}
FunctionEnd

; ----------------------------------------------------------------------------
; Custom Page: Role, Tray Auto-Start, VDA Reuse & Tailscale Prerequisite Status
; ----------------------------------------------------------------------------
Function OptionsPageCreate
  !insertmacro MUI_HEADER_TEXT "配置 PrismDesk 安装选项" "单一集成产品：按需启用本机被控服务与托盘开机自启"

  nsDialogs::Create 1018
  Pop $hOptionsDialog
  ${If} $hOptionsDialog == error
    Abort
  ${EndIf}

  ${NSD_CreateGroupBox} 0u 0u 100% 58u "部署角色"
  Pop $0

  ${NSD_CreateRadioButton} 10u 11u 280u 12u "完整模式：控制端 + 本机被控服务（推荐个人主机）"
  Pop $hRadioUnified
  ${NSD_CreateLabel} 22u 24u 266u 13u "安装 PrismDesk.exe + PrismDeskService.exe（本地命名管道控管，无 WebUI）+ 精细防火墙。"
  Pop $0

  ${NSD_CreateRadioButton} 10u 40u 280u 12u "仅控制端模式（Client-only，零系统服务 / 零驱动 / 零防火墙改动）"
  Pop $hRadioClientOnly

  ${If} $RoleHostMode == "1"
    ${NSD_Check} $hRadioUnified
  ${Else}
    ${NSD_Check} $hRadioClientOnly
  ${EndIf}

  ${NSD_CreateGroupBox} 0u 61u 100% 52u "常驻与隐私虚拟驱动策略"
  Pop $0

  ${NSD_CreateCheckbox} 10u 72u 280u 12u "开机自启并最小化到系统托盘（PrismDesk.exe --minimized）"
  Pop $hChkAutoStart
  ${If} $AutoStartMinimized == "1"
    ${NSD_Check} $hChkAutoStart
  ${EndIf}

  ${NSD_CreateCheckbox} 10u 85u 280u 12u "优先复用本机已就绪的 SudoMaker 虚拟显示器（KeepExisting）"
  Pop $hChkReuseVda
  ${If} $VdaReuseExisting == "1"
    ${NSD_Check} $hChkReuseVda
  ${EndIf}

  ${NSD_CreateCheckbox} 10u 98u 280u 12u "自动配置隐私静音虚拟声卡（远程静音本机且保留控制端声音）"
  Pop $hChkVirtualAudio
  ${If} $InstallVirtualAudio == "1"
    ${NSD_Check} $hChkVirtualAudio
  ${EndIf}

  ${NSD_CreateGroupBox} 0u 116u 100% 26u "Tailscale 网络前置检测（只读）"
  Pop $0
  ${NSD_CreateLabel} 10u 125u 280u 15u "$TailscaleStatusText"
  Pop $hLblTailscale

  nsDialogs::Show
FunctionEnd

Function OptionsPageLeave
  ${NSD_GetState} $hRadioUnified $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $RoleHostMode "1"
  ${Else}
    StrCpy $RoleHostMode "0"
  ${EndIf}

  ${NSD_GetState} $hChkAutoStart $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $AutoStartMinimized "1"
  ${Else}
    StrCpy $AutoStartMinimized "0"
  ${EndIf}

  ${NSD_GetState} $hChkReuseVda $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $VdaReuseExisting "1"
  ${Else}
    StrCpy $VdaReuseExisting "0"
  ${EndIf}

  ${NSD_GetState} $hChkVirtualAudio $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $InstallVirtualAudio "1"
  ${Else}
    StrCpy $InstallVirtualAudio "0"
  ${EndIf}
FunctionEnd

; ----------------------------------------------------------------------------
; Locked-File-Safe Binary Deployment Macro
; Prevents NSIS /S silent mode from silently skipping an overwritten .exe if
; Windows Defender, kernel image teardown, or a lingering handle momentarily
; holds a sharing lock: renames the old image aside (.old), writes the fresh
; binary cleanly, and deletes (or /REBOOTOK schedules delete of) the .old copy.
; ----------------------------------------------------------------------------
!macro DeployLockedSafeExe STAGING_FILE DEST_NAME
  Delete "$INSTDIR\${DEST_NAME}.old"
  ClearErrors
  File "${STAGING_FILE}"
  ${If} ${Errors}
    DetailPrint "检测到 ${DEST_NAME} 仍被短暂占用，正在执行安全重命名覆盖..."
    ClearErrors
    Rename "$INSTDIR\${DEST_NAME}" "$INSTDIR\${DEST_NAME}.old"
    ClearErrors
    File "${STAGING_FILE}"
    Delete "$INSTDIR\${DEST_NAME}.old"
    IfFileExists "$INSTDIR\${DEST_NAME}.old" 0 +2
      Delete /REBOOTOK "$INSTDIR\${DEST_NAME}.old"
  ${EndIf}
!macroend

; ----------------------------------------------------------------------------
; Main Install Section
; ----------------------------------------------------------------------------
Section "PrismDesk Unified Core" SEC_CORE
  SetOutPath "$INSTDIR"

  ; 0. Stop PrismDeskService cleanly FIRST (so service-hosted prismdesk-net --tun flushes state
  ;    and exits cleanly) and poll until BOTH SCM service & all Session 0/1 PrismDeskService.exe
  ;    processes exit, with taskkill /F /T fallback and explicit file-lock unlock wait.
  DetailPrint "正在停止旧版后台宿主服务 (${SERVICE_NAME}) 并等待 Session 0/1 进程完全退出..."
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$$svc=Get-Service -Name ${SERVICE_NAME} -ErrorAction SilentlyContinue; if($$svc -and $$svc.Status -ne [System.ServiceProcess.ServiceControllerStatus]::Stopped){ try{ Stop-Service -Name ${SERVICE_NAME} -NoWait -ErrorAction SilentlyContinue }catch{}; & sc.exe stop ${SERVICE_NAME} | Out-Null }; $$dl=(Get-Date).AddSeconds(15); while((Get-Date) -lt $$dl){ $$s=Get-Service -Name ${SERVICE_NAME} -ErrorAction SilentlyContinue; $$sa=($$null -ne $$s -and $$s.Status -ne [System.ServiceProcess.ServiceControllerStatus]::Stopped); $$p=Get-Process -Name PrismDeskService,prismdesk-service -ErrorAction SilentlyContinue; if(-not $$sa -and -not $$p){ break }; Start-Sleep -Milliseconds 250 }"'
  Pop $1
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$$rem=Get-Process -Name PrismDeskService,prismdesk-service -ErrorAction SilentlyContinue; if($$rem){ & taskkill.exe /F /IM PrismDeskService.exe /T | Out-Null; $$rem | Stop-Process -Force -ErrorAction SilentlyContinue }; $$dl=(Get-Date).AddSeconds(6); $$exe=\"$INSTDIR\PrismDeskService.exe\"; while((Get-Date) -lt $$dl){ $$p=Get-Process -Name PrismDeskService,prismdesk-service -ErrorAction SilentlyContinue; if(-not $$p){ if(-not (Test-Path -LiteralPath $$exe)){ break }; try{ $$fs=[System.IO.File]::Open($$exe,[System.IO.FileMode]::Open,[System.IO.FileAccess]::ReadWrite,[System.IO.FileShare]::None); $$fs.Dispose(); break }catch{} }; Start-Sleep -Milliseconds 250 }"'
  Pop $1

  ; 0b. Wait for any running PrismDesk.exe / user-space prismdesk-net.exe to exit gracefully
  ;     (attempt graceful IPC shutdown on PrismDeskNetIPC before taskkill /F /T fallback).
  DetailPrint "正在检查并等待旧版 PrismDesk 主程序与内置网络引擎退出..."
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "if(Get-Process -Name prismdesk-net -ErrorAction SilentlyContinue){ try{ $$pipe=New-Object System.IO.Pipes.NamedPipeClientStream(\".\",\"PrismDeskNetIPC\",[System.IO.Pipes.PipeDirection]::InOut); $$pipe.Connect(500); $$sw=New-Object System.IO.StreamWriter($$pipe); $$sw.AutoFlush=$$true; $$sw.WriteLine((@{method=\"shutdown\"}|ConvertTo-Json -Compress)); $$pipe.Dispose() }catch{} }; $$dl=(Get-Date).AddSeconds(8); while((Get-Process -Name PrismDesk,prismdesk-net -ErrorAction SilentlyContinue) -and (Get-Date) -lt $$dl){ Start-Sleep -Milliseconds 250 }"'
  Pop $1
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "if(Get-Process -Name PrismDesk -ErrorAction SilentlyContinue){ & taskkill.exe /F /IM PrismDesk.exe /T | Out-Null }; if(Get-Process -Name prismdesk-net -ErrorAction SilentlyContinue){ & taskkill.exe /F /IM prismdesk-net.exe /T | Out-Null }; Get-Process -Name PrismDesk,prismdesk-net -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 400"'
  Pop $1

  ; 1. Deploy PrismDesk.exe (Desktop UI + Native Embedded core-client + Tray), prismdesk-net.exe & compliance docs
  DetailPrint "正在部署 PrismDesk 主程序 (PrismDesk.exe)、内置组网引擎与开源清单..."
  !insertmacro DeployLockedSafeExe "${STAGING_DIR}\PrismDesk.exe" "PrismDesk.exe"
  !if /FileExists "${STAGING_DIR}\prismdesk-net.exe"
    !insertmacro DeployLockedSafeExe "${STAGING_DIR}\prismdesk-net.exe" "prismdesk-net.exe"
  !endif
  !if /FileExists "${STAGING_DIR}\wintun.dll"
    File "${STAGING_DIR}\wintun.dll"
  !endif
  !if /FileExists "${STAGING_DIR}\WebView2Loader.dll"
    File "${STAGING_DIR}\WebView2Loader.dll"
  !endif
  !if /FileExists "${STAGING_DIR}\LICENSE"
    File "${STAGING_DIR}\LICENSE"
  !else
    File "..\LICENSE"
  !endif
  !if /FileExists "${STAGING_DIR}\BOM.md"
    File "${STAGING_DIR}\BOM.md"
  !else
    File "BOM.md"
  !endif

  ; Deploy ownership-aware management & uninstall scripts
  SetOutPath "$INSTDIR\scripts"
  File "scripts\deploy-personal.ps1"
  File "scripts\configure-firewall.ps1"
  File "scripts\install-sudovda.ps1"
  File "scripts\uninstall-sudovda.ps1"
  File "scripts\install-virtual-audio.ps1"
  File "scripts\uninstall-virtual-audio.ps1"

  ; Ensure unified per-user config & log directories exist (%LOCALAPPDATA%\PrismDesk\logs)
  SetShellVarContext current
  CreateDirectory "$LOCALAPPDATA\PrismDesk"
  CreateDirectory "$LOCALAPPDATA\PrismDesk\logs"

  ; 2. Optional WebView2 Runtime check (Windows 11 includes WebView2 out of the box)
  DetailPrint "正在检查 Microsoft Edge WebView2 Runtime (模式: ${WEBVIEW2_MODE})..."
  ReadRegStr $0 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${If} $0 == ""
    ReadRegStr $0 HKCU "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${EndIf}
  ${If} $0 == ""
    !if "${WEBVIEW2_MODE}" == "Offline"
      !if /FileExists "${STAGING_DIR}\runtime\webview2\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
        SetOutPath "$TEMP\PrismDesk-WebView2"
        File "${STAGING_DIR}\runtime\webview2\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
        ExecWait '"$TEMP\PrismDesk-WebView2\MicrosoftEdgeWebView2RuntimeInstallerX64.exe" /silent /install' $1
      !endif
    !else
      !if /FileExists "${STAGING_DIR}\runtime\webview2\MicrosoftEdgeWebview2Setup.exe"
        SetOutPath "$TEMP\PrismDesk-WebView2"
        File "${STAGING_DIR}\runtime\webview2\MicrosoftEdgeWebview2Setup.exe"
        ExecWait '"$TEMP\PrismDesk-WebView2\MicrosoftEdgeWebview2Setup.exe" /silent /install' $1
      !endif
    !endif
  ${Else}
    DetailPrint "已检测到系统 WebView2 Runtime ($0)，跳过安装。"
  ${EndIf}

  ; 3. Unified Host Service (PrismDeskService.exe) + VDA + Scoped Streaming Firewall
  ;    Skipped completely in Client-only mode.
  ${If} $RoleHostMode == "1"
    DetailPrint "正在部署后台宿主服务 PrismDeskService.exe..."
    SetOutPath "$INSTDIR"
    !insertmacro DeployLockedSafeExe "${STAGING_DIR}\PrismDeskService.exe" "PrismDeskService.exe"

    !if /FileExists "${STAGING_DIR}\driver-vda\SudoVDA.inf"
      SetOutPath "$INSTDIR\driver-vda"
      File /r "${STAGING_DIR}\driver-vda\*.*"
    !endif

    !if /FileExists "${STAGING_DIR}\driver-audio\audio-manifest.json"
      SetOutPath "$INSTDIR\driver-audio"
      File /r "${STAGING_DIR}\driver-audio\*.*"
    !endif

    CreateDirectory "$ProgramDataDir"

    ; Register PrismDeskService (Named Pipe \\.\pipe\PrismDeskHostIPC control plane; zero WebUI)
    ReadRegStr $0 HKLM "SYSTEM\CurrentControlSet\Services\${SERVICE_NAME}" "ImagePath"
    ${If} $0 == ""
      DetailPrint "正在注册 Windows 服务 ${SERVICE_NAME}..."
      nsExec::ExecToLog 'sc.exe create ${SERVICE_NAME} binPath= "\"$INSTDIR\PrismDeskService.exe\" --service" start= auto DisplayName= "PrismDesk Unified Host Service"'
      Pop $1
    ${Else}
      nsExec::ExecToLog 'sc.exe config ${SERVICE_NAME} binPath= "\"$INSTDIR\PrismDeskService.exe\" --service" start= auto'
      Pop $1
    ${EndIf}

    ; Apply tightly scoped GameStream streaming ports (Private LAN + Tailscale only; zero WebUI ports)
    DetailPrint "正在应用 PrismDeskService 精细防火墙规则 (Private + Tailscale)..."
    nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\scripts\configure-firewall.ps1" -Action Apply -ServiceExePath "$INSTDIR\PrismDeskService.exe" -OwnershipManifestPath "$OwnershipJsonPath"'
    Pop $1

    ; Virtual Display handling: reuse existing healthy SudoVDA by default, or install PrismDeskVDA in Managed mode
    ${If} $VdaReuseExisting == "1"
      DetailPrint "正在盘点并复用现有虚拟显示器 (KeepExisting)..."
      nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\scripts\install-sudovda.ps1" -DriverDir "$INSTDIR\driver-vda" -OwnershipManifestPath "$OwnershipJsonPath" -ExistingInventoryPolicy KeepExisting -SignedDriverMode'
      Pop $1
    ${Else}
      DetailPrint "正在以事务化签名策略安装 PrismDeskVDA..."
      nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\scripts\install-sudovda.ps1" -DriverDir "$INSTDIR\driver-vda" -OwnershipManifestPath "$OwnershipJsonPath" -ExistingInventoryPolicy Managed -SignedDriverMode'
      Pop $1
    ${EndIf}

    ; Integrated Virtual Audio Sink handling (reuses existing healthy sink by default,
    ; or installs bundled Microsoft WHQL-signed virtual audio driver on clean PCs)
    ${If} $InstallVirtualAudio == "1"
      DetailPrint "正在检测并配置隐私静音虚拟声卡（优先复用现有虚拟声卡）..."
      nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\scripts\install-virtual-audio.ps1" -DriverDir "$INSTDIR\driver-audio" -OwnershipManifestPath "$AudioOwnershipJsonPath" -ExistingInventoryPolicy KeepExisting'
      Pop $1
    ${Else}
      DetailPrint "已跳过虚拟声卡配置（远程静音将自动回退为系统端点静音模式）。"
    ${EndIf}

    ; Record PrismDeskService ownership in ownership.json
    nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$$p=\"$OwnershipJsonPath\"; $$d=@{}; if(Test-Path $$p){$$j=Get-Content $$p -Raw|ConvertFrom-Json; foreach($$k in $$j.PSObject.Properties){$$d[$$k.Name]=$$k.Value}}; $$d.schema_version=2; $$d.product=\"PrismDesk\"; $$d.role=\"unified_host_and_client\"; $$d.install_dir=\"$INSTDIR\"; $$d.service=@{owned_by_prismdesk=$$true; service_name=\"${SERVICE_NAME}\"; binary_path=\"$INSTDIR\PrismDeskService.exe\"; ipc_pipe=\"\\\\.\\pipe\\PrismDeskHostIPC\"}; ($$d|ConvertTo-Json -Depth 10)|Set-Content $$p -Encoding UTF8"'
    Pop $1

    ; Start PrismDeskService immediately so this PC is ready to accept remote connections
    DetailPrint "正在启动后台宿主服务 ${SERVICE_NAME}..."
    nsExec::ExecToLog 'sc.exe start ${SERVICE_NAME}'
    Pop $1
  ${Else}
    DetailPrint "仅控制端模式：跳过后台服务、虚拟显示器驱动与防火墙规则。"
  ${EndIf}

  ; 4. Auto-start minimized to system tray (UU-style resident UX)
  ${If} $AutoStartMinimized == "1"
    DetailPrint "已启用开机自启并最小化到系统托盘..."
    WriteRegStr HKCU "${RUN_REG_KEY}" "${PRODUCT_NAME}" '"$INSTDIR\PrismDesk.exe" --minimized'
  ${Else}
    DeleteRegValue HKCU "${RUN_REG_KEY}" "${PRODUCT_NAME}"
  ${EndIf}

  ; 5. Log Tailscale prerequisite status cleanly (never downloads or bundles Tailscale MSI)
  DetailPrint "$TailscaleStatusText"

  ; 6. Deploy Content-Hashed Application Icon, Shortcuts & Add/Remove Programs Registration
  SetOutPath "$INSTDIR"
  !if /FileExists "${STAGING_DIR}\icon.ico"
    CreateDirectory "$INSTDIR\icons"
    SetOutPath "$INSTDIR\icons"
    File "/oname=${APP_ICON_FILENAME}" "${STAGING_DIR}\icon.ico"
    SetOutPath "$INSTDIR"
  !endif

  SetShellVarContext all
  CreateDirectory "$SMPROGRAMS\${PRODUCT_NAME}"

  ; Delete existing shortcuts first so Windows Explorer observes fresh .lnk files with the new IconLocation
  Delete "$SMPROGRAMS\${PRODUCT_NAME}\${PRODUCT_NAME}.lnk"
  Delete "$SMPROGRAMS\${PRODUCT_NAME}\卸载 ${PRODUCT_NAME}.lnk"
  Delete "$DESKTOP\${PRODUCT_NAME}.lnk"

  !if /FileExists "${STAGING_DIR}\icon.ico"
    CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}\${PRODUCT_NAME}.lnk" "$INSTDIR\PrismDesk.exe" "" "$INSTDIR\icons\${APP_ICON_FILENAME}" 0
    CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}\卸载 ${PRODUCT_NAME}.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\icons\${APP_ICON_FILENAME}" 0
    CreateShortCut "$DESKTOP\${PRODUCT_NAME}.lnk" "$INSTDIR\PrismDesk.exe" "" "$INSTDIR\icons\${APP_ICON_FILENAME}" 0
  !else
    CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}\${PRODUCT_NAME}.lnk" "$INSTDIR\PrismDesk.exe" "" "$INSTDIR\PrismDesk.exe" 0
    CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}\卸载 ${PRODUCT_NAME}.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0
    CreateShortCut "$DESKTOP\${PRODUCT_NAME}.lnk" "$INSTDIR\PrismDesk.exe" "" "$INSTDIR\PrismDesk.exe" 0
  !endif

  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Remove stale content-hashed icon files from earlier versions AFTER shortcuts point to the new icon
  !if /FileExists "${STAGING_DIR}\icon.ico"
    ClearErrors
    FindFirst $0 $1 "$INSTDIR\icons\prismdesk-*.ico"
    ${DoWhile} $1 != ""
      ${If} $1 != "${APP_ICON_FILENAME}"
        Delete "$INSTDIR\icons\$1"
      ${EndIf}
      FindNext $0 $1
    ${Loop}
    ${If} $0 != ""
      FindClose $0
    ${EndIf}
    ClearErrors
  !endif

  WriteRegStr HKLM "Software\${PRODUCT_NAME}" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "Software\${PRODUCT_NAME}" "Role" "$RoleHostMode"
  WriteRegStr HKLM "${UNINST_REG_KEY}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKLM "${UNINST_REG_KEY}" "DisplayVersion" "${PRODUCT_VERSION}"
  !if /FileExists "${STAGING_DIR}\icon.ico"
    WriteRegStr HKLM "${UNINST_REG_KEY}" "DisplayIcon" "$INSTDIR\icons\${APP_ICON_FILENAME},0"
  !else
    WriteRegStr HKLM "${UNINST_REG_KEY}" "DisplayIcon" "$INSTDIR\PrismDesk.exe,0"
  !endif
  WriteRegStr HKLM "${UNINST_REG_KEY}" "Publisher" "${PRODUCT_PUBLISHER}"
  WriteRegStr HKLM "${UNINST_REG_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKLM "${UNINST_REG_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKLM "${UNINST_REG_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST_REG_KEY}" "NoRepair" 1

  ; Notify Windows Shell to refresh desktop / Start Menu shortcut icons immediately after upgrade
  ; SHCNE_UPDATEITEM (0x00002000) + SHCNF_PATHW|SHCNF_FLUSH (0x1005)
  System::Call 'shell32::SHChangeNotify(i 0x00002000, i 0x1005, w "$DESKTOP\${PRODUCT_NAME}.lnk", p 0)'
  System::Call 'shell32::SHChangeNotify(i 0x00002000, i 0x1005, w "$SMPROGRAMS\${PRODUCT_NAME}\${PRODUCT_NAME}.lnk", p 0)'
  ; SHCNE_UPDATEDIR (0x00001000) + SHCNF_PATHW|SHCNF_FLUSH (0x1005)
  System::Call 'shell32::SHChangeNotify(i 0x00001000, i 0x1005, w "$DESKTOP", p 0)'
  ; SHCNE_ASSOCCHANGED (0x08000000) + SHCNF_IDLIST|SHCNF_FLUSH (0x1000)
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'
SectionEnd

Function LaunchPrismDeskDeElevated
  ; Launch PrismDesk.exe via explorer.exe so the UI runs de-elevated in the user session
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\PrismDesk.exe"'
FunctionEnd

Function .onInstSuccess
  ; In silent mode (/S /UPDATE=1 /RELAUNCH=1), MUI_PAGE_FINISH is skipped so relaunch here once.
  ; In interactive wizard mode, MUI_FINISHPAGE_RUN_FUNCTION handles the single de-elevated launch.
  ${If} ${Silent}
    ${If} $RelaunchAfterInstall == "1"
      Call LaunchPrismDeskDeElevated
    ${EndIf}
  ${EndIf}
FunctionEnd

; ----------------------------------------------------------------------------
; Ownership-Aware Clean Uninstaller (Zero Ghost Virtual Display Residue)
; ----------------------------------------------------------------------------
Function un.onInit
  SetRegView 64
  ReadEnvStr $0 "ProgramData"
  ${If} $0 == ""
    StrCpy $0 "C:\ProgramData"
  ${EndIf}
  StrCpy $ProgramDataDir "$0\PrismDesk"
  StrCpy $OwnershipJsonPath "$ProgramDataDir\ownership.json"
  StrCpy $AudioOwnershipJsonPath "$ProgramDataDir\audio-ownership.json"
FunctionEnd

Section "Uninstall"
  SetRegView 64
  DetailPrint "正在执行 PrismDesk 干净卸载流程..."

  ; 1. Remove tray auto-start entry
  DeleteRegValue HKCU "${RUN_REG_KEY}" "${PRODUCT_NAME}"

  ; 2. Drain PrismDeskService -> restore physical display topology -> remove ONLY PrismDesk-owned
  ;    VDA PnP Instance IDs, INF packages, and experimental certs from ownership.json
  ${If} ${FileExists} "$INSTDIR\scripts\uninstall-sudovda.ps1"
    DetailPrint "正在排空会话、恢复物理显示器并清理 PrismDesk 自有虚拟屏实例..."
    nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\scripts\uninstall-sudovda.ps1" -OwnershipManifestPath "$OwnershipJsonPath" -ServiceName "${SERVICE_NAME}"'
    Pop $1
  ${EndIf}

  ; 2b. Remove ONLY PrismDesk-owned virtual audio sink instances & INFs from audio-ownership.json
  ${If} ${FileExists} "$INSTDIR\scripts\uninstall-virtual-audio.ps1"
    DetailPrint "正在清理 PrismDesk 自有虚拟声卡实例（保留用户原有声卡）..."
    nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\scripts\uninstall-virtual-audio.ps1" -OwnershipManifestPath "$AudioOwnershipJsonPath"'
    Pop $1
  ${EndIf}

  ; 3. Remove ONLY PrismDesk-owned Windows Firewall rules recorded in ownership.json
  ${If} ${FileExists} "$INSTDIR\scripts\configure-firewall.ps1"
    DetailPrint "正在清理 PrismDesk 自有防火墙规则..."
    nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\scripts\configure-firewall.ps1" -Action Remove -OwnershipManifestPath "$OwnershipJsonPath"'
    Pop $1
  ${EndIf}

  ; 4. Stop & delete PrismDeskService ONLY if ownership.json marks service.owned_by_prismdesk == true
  ${If} ${FileExists} "$OwnershipJsonPath"
    DetailPrint "正在清理 PrismDeskService Windows 服务..."
    nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$$j=Get-Content \"$OwnershipJsonPath\" -Raw|ConvertFrom-Json; if($$j.service -and $$j.service.owned_by_prismdesk -eq $$true){ try{ Stop-Service ${SERVICE_NAME} -NoWait -ErrorAction SilentlyContinue }catch{}; & sc.exe stop ${SERVICE_NAME} | Out-Null; $$dl=(Get-Date).AddSeconds(12); while((Get-Date) -lt $$dl){ $$s=Get-Service -Name ${SERVICE_NAME} -ErrorAction SilentlyContinue; $$p=Get-Process -Name PrismDeskService,prismdesk-service -ErrorAction SilentlyContinue; if(($$null -eq $$s -or $$s.Status -eq [System.ServiceProcess.ServiceControllerStatus]::Stopped) -and -not $$p){ break }; Start-Sleep -Milliseconds 250 }; if(Get-Process -Name PrismDeskService -ErrorAction SilentlyContinue){ & taskkill.exe /F /IM PrismDeskService.exe /T | Out-Null }; & sc.exe delete ${SERVICE_NAME} | Out-Null }"'
    Pop $1
  ${EndIf}

  ; 5. Never touch user's system Tailscale or %LOCALAPPDATA%\PrismDesk\prismdesk.json logs/config
  DetailPrint "已保留系统级 Tailscale 与用户配置/日志目录。"

  ; 6. Remove PrismDesk binaries, icons, scripts, VDA files, and shortcuts
  SetShellVarContext all
  Delete "$DESKTOP\${PRODUCT_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${PRODUCT_NAME}"

  ; Stop any running PrismDesk.exe and prismdesk-net.exe gracefully before removing binaries
  DetailPrint "正在停止运行中的 PrismDesk 主程序与内置网络引擎..."
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "if(Get-Process -Name prismdesk-net -ErrorAction SilentlyContinue){ try{ $$pipe=New-Object System.IO.Pipes.NamedPipeClientStream(\".\",\"PrismDeskNetIPC\",[System.IO.Pipes.PipeDirection]::InOut); $$pipe.Connect(500); $$sw=New-Object System.IO.StreamWriter($$pipe); $$sw.AutoFlush=$$true; $$sw.WriteLine((@{method=\"shutdown\"}|ConvertTo-Json -Compress)); $$pipe.Dispose() }catch{} }; Get-Process -Name PrismDesk -ErrorAction SilentlyContinue | ForEach-Object { try{ $$_.CloseMainWindow() | Out-Null }catch{} }; $$dl=(Get-Date).AddSeconds(6); while((Get-Process -Name PrismDesk,prismdesk-net -ErrorAction SilentlyContinue) -and (Get-Date) -lt $$dl){ Start-Sleep -Milliseconds 250 }"'
  Pop $1
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "if(Get-Process -Name PrismDesk -ErrorAction SilentlyContinue){ & taskkill.exe /F /IM PrismDesk.exe /T | Out-Null }; if(Get-Process -Name prismdesk-net -ErrorAction SilentlyContinue){ & taskkill.exe /F /IM prismdesk-net.exe /T | Out-Null }; Get-Process -Name PrismDesk,prismdesk-net -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 400"'
  Pop $1

  Delete "$INSTDIR\PrismDesk.exe"
  Delete "$INSTDIR\PrismDesk.exe.old"
  Delete "$INSTDIR\prismdesk-net.exe"
  Delete "$INSTDIR\prismdesk-net.exe.old"
  Delete "$INSTDIR\wintun.dll"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\PrismDeskService.exe"
  Delete "$INSTDIR\PrismDeskService.exe.old"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\BOM.md"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\icons"
  RMDir /r "$INSTDIR\scripts"
  RMDir /r "$INSTDIR\driver-vda"
  RMDir /r "$INSTDIR\driver-audio"
  RMDir "$INSTDIR"

  System::Call 'shell32::SHChangeNotify(i 0x00001000, i 0x1005, w "$DESKTOP", p 0)'
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'

  DeleteRegKey HKLM "${UNINST_REG_KEY}"
  DeleteRegKey HKLM "Software\${PRODUCT_NAME}"
SectionEnd
