# PrismDesk — 个人多机一体化原生远程桌面（Windows 11）

> **当前版本**：`v0.1.6`（见 [`CHANGELOG.md`](CHANGELOG.md)）  
> **开源协议**：GPL-3.0（见 [`LICENSE`](LICENSE) 与 [`installer/BOM.md`](installer/BOM.md)）  
> **架构定位**：面向个人多台 Windows 11 主机的 **UU / ToDesk 风格一体化原生远程桌面**——将 **现代桌面控制壳 + 原生内嵌串流客户端 + 无 WebUI 统一后台宿主服务 + 虚拟显示/虚拟音频隐私套件 + 内嵌 Tailscale/Headscale 网络引擎** 融合成单一开源产品，实现准局域网画质与个位数毫秒级 P2P 低延迟。

---

## 核心特性

- **UU / ToDesk 风格现代界面（明暗双主题）**：左侧持久化导航栏整合 **远程设备 (`DevicesView`) · 本机被控 (`HostView`) · 网络体检 (`DiagnosticsView`) · 设置 (`SettingsView`)**，0 广告、0 会员诱导、零外部 Web 后台密码。
- **四通道自由组网（免装 Tailscale 也可直接登录）**：
  - **内置 Tailscale (`core-net` / `prismdesk-net.exe`)**：基于隔离用户态 `tailscale.com/tsnet`，软件内直接浏览器 OAuth 登录，不装 Wintun、不改系统路由表，80 Mbps 双跳转发 p50 延迟增量仅 `+0.16 ms`（见 [`poc/tsnet-relay/README.md`](poc/tsnet-relay/README.md)）。
  - **系统 Tailscale 零侵入复用**：自动识别本机已装系统 Tailscale，完整保留现有配置与企业策略。
  - **自建 Headscale**：支持填写自定义 `ControlURL` 与 OAuth / AuthKey 登录。
  - **局域网直连 (`DirectLan`)**：免账号手动添加局域网主机，直接 4 位 PIN 配对。
- **原生内嵌串流客户端 (`core-client`) + 原生 `libopus` (`core-opus`)**：
  - 静态链接 `moonlight-common-c` 与 Xiph `libopus 1.5.2`，零外部 `Moonlight.exe`、零臃肿 FFmpeg/Qt DLL。
  - 原生 Win32 串流窗口 + **Windows 11 D3D11 + Media Foundation D3D11VA 硬解（HEVC / H.264）** + **WASAPI 48 kHz 立体声** + **1:1 绝对鼠标（等比缩放黑边精准对齐）**。
  - **商业级远控交互体验**：实时远端硬件光标形态同步（单色/彩色/掩码光标本地零延迟切换，表格拉伸/文本/自定义光标原样呈现）、双向剪贴板同步（文本 + zlib 压缩图片，SHA-256 防回环）、中英文输入法兼容（默认禁用本机 IME 防冲突，支持一键切换本地 IME 上屏）、切窗失焦自动释放键鼠防卡键、跨屏拖动 DPI 自适应（`WM_DPICHANGED`），以及拖放上传 + 远端复制文件一键拉取的双向文件传输。
  - **极简自动隐藏顶部悬浮条（Auto-Hide HUD）**：连入后 ~2.5s 自动收起为贴顶细拉条（`56×7` px），不遮挡标签栏；悬停展开显示实时 RTT 与 `全屏/窗口 · 隐私 · ··· 菜单（多屏切换 / Ctrl+Alt+Del / 文件收发 / 剪贴板 / IME / 锁屏关机）· 断开`。
- **统一无头宿主服务 (`PrismDeskService.exe` / `core-host`)**：
  - **Session 0 Supervisor → Session 1 Interactive `SYSTEM` Worker**：原生支持 **Windows 锁屏 (`Winlogon`) 与 UAC 界面** 画面采集与键鼠输入；采用 DXGI 桌面复制（含硬件光标形状实时捕获）+ **异步硬件 MFT 编码**（NVENC / AMF / QSV）+ WASAPI Loopback + `libopus`，兼容 macOS / iOS 版 Moonlight 客户端。
  - **零 WebUI 暴露**：不开放 `47990` 端口，本机管理仅通过带 ACL 保护的本地命名管道 `\\.\pipe\PrismDeskHostIPC`。
  - **同账号零 PIN mTLS 自动配对 + 应用内原子 PIN 审批**：同一 Tailscale 账号设备（拒绝 Tagged/Shared 节点）自动免 PIN 完成 mTLS 配对；跨账号或局域网直接在被控端弹窗核对 SHA-256 指纹与 4 位 PIN。
  - **mTLS 远程控制与扩展通道**：支持远程锁屏、发送 `Ctrl+Alt+Del`（SAS）、延时关机/重启、多显示器实时热切换、光标/剪贴板 Keep-Alive 长轮询与流式文件传输。
- **Remote Privacy Suite（远程隐私防窥套件）**：
  - **物理屏黑屏防窥 (`driver-vda`)**：独占虚拟屏（`ensure_only_display`），断连/停服自动恢复原物理显示器拓扑。
  - **虚拟音频黑洞静音 (`driver-audio`)**：自动复用或安装 WHQL 签名虚拟音频接收器，静音被控端物理扬声器同时保留远端 48 kHz Opus 完整音频。
  - **本地物理键鼠拦截 (`input_guard`)**：低级钩子拦截物理端键鼠误触，保留物理键盘 **`Ctrl + Alt + Esc`** 紧急逃生快捷键。
  - **断连延时自动锁屏**：可配置 0–60 秒断连自动锁屏；支持串流中 `Ctrl + Alt + Shift + P` 或 HUD 一键实时切换。
- **单实例托盘常驻、应用内自动更新与只读 Clash 体检**：
  - 单实例防多开（`Local\PrismDeskSingleInstanceMutex` + `\\.\pipe\PrismDeskSingleInstanceWake`）、关窗最小化托盘与 `--minimized` 开机自启；配置与日志统一收敛于 `%LOCALAPPDATA%\PrismDesk\prismdesk.json` 与 `logs\prismdesk.log`。
  - 内置 GitHub Releases 自动更新器（`latest.json` + **SHA-256 摘要校验** + 自定义更新源支持）。
  - 100% 只读检测 Clash/Mihomo `198.18.0.0/15` Fake-IP 与路由出口并提供可复制修复片段，绝不静默篡改代理配置。

---

## 快速构建与启动（零管理员权限便携工具链）

仓库内置用户态便携工具链激活脚本 [`scripts/dev-env.ps1`](scripts/dev-env.ps1)（Rust `stable-x86_64-pc-windows-gnullvm` + LLVM-MinGW `ucrt-x86_64`，无需安装 Visual Studio，无需改动系统全局 PATH），并搭配便携 Go 工具链构建内置网络引擎 [`core-net/build.ps1`](core-net/build.ps1)：

```powershell
# 1. 激活本地便携 Rust + LLVM-MinGW 编译环境
. .\scripts\dev-env.ps1

# 2. 构建前端静态资源与类型检查
npx tsc --noEmit
npm run build

# 3. 运行 Rust 工作区全部单元测试与集成测试
cargo test --workspace

# 4. 编译 Rust 发布版可执行文件：
#    - target\x86_64-pc-windows-gnullvm\release\prismdesk.exe
#    - target\x86_64-pc-windows-gnullvm\release\prismdesk-service.exe
cargo build --release --workspace

# 5. 编译并测试内置 Go tsnet 网络引擎（core-net\prismdesk-net.exe，自动同步至 target 目录）
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\core-net\build.ps1
Push-Location .\core-net; go test -v -count=1 -timeout 90s ./...; Pop-Location
```

**一键启动**：直接双击仓库根目录的 [`Start-PrismDesk.cmd`](Start-PrismDesk.cmd)（或执行 `.\Start-PrismDesk.cmd` / `.\Start-PrismDesk.cmd --minimized`），优先拉起 Release 产物（不存在时回退至 Debug）；若已在系统托盘常驻，再次启动将直接唤出并聚焦已有主窗口。

---

## 个人主机一键部署、NSIS 打包与干净卸载

所有部署脚本均支持零侵入 `-DryRun` 预演（不会改动本机正在运行的服务、驱动或防火墙）：

```powershell
# 运行安装脚本 AST 语法校验 + 安全基线检查 + 零改动 DryRun 套件
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\test-installer-scripts.ps1

# 预演个人主机部署计划（零改动）
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -DryRun

# 一键部署到 C:\Program Files\PrismDesk（管理员终端）
# 自动部署 PrismDesk.exe / PrismDeskService.exe / prismdesk-net.exe、开机托盘自启、
# PrismDeskService 服务、Private/Tailscale 精细防火墙，并复用已有健康虚拟屏与虚拟音频
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1

# 干净卸载（排空服务 -> 恢复物理显示器 -> 仅移除 ownership.json / audio-ownership.json 中自有资源）
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -Uninstall
```

如需构建单文件 NSIS 安装包（自动读取 `src-tauri/tauri.conf.json` 版本并生成 `SHA256SUMS.txt` 与 `latest.json`）：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\build-installer.ps1 -WebView2Mode Online
```

> **CI / 自动发布**：每次推送至 `main` 会触发 [`.github/workflows/ci.yml`](.github/workflows/ci.yml) 全量构建与测试；推送 `v*` 标签会触发 [`.github/workflows/release.yml`](.github/workflows/release.yml) 自动构建单文件 NSIS 安装包并发布 GitHub Release。

---

## 运行环境与硬件能力参考

| 维度 | 说明 |
|---|---|
| **操作系统** | Windows 11 x64（控制端与被控端一体化支持；支持锁屏与 UAC 采集） |
| **网络底座** | 内置 Tailscale (`prismdesk-net.exe`) / 系统 Tailscale / 自建 Headscale / 局域网直连（自动识别 `Direct` / `Peer relay` / `DERP`） |
| **显卡硬编 / 硬解** | 支持 NVIDIA NVENC / AMD AMF / Intel QSV（Windows Media Foundation D3D11VA 自动探测并诚实协商 HEVC 8/10-bit、4:4:4 与 AV1 能力） |
| **虚拟显示 / 音频隐私** | 兼容 `SudoMaker Virtual Display Adapter`（物理屏防窥与断连恢复）与 WHQL 签名虚拟音频接收器（如 Steam Streaming Speakers / VB-Cable） |

---

## 文档索引

| 文档 | 说明 |
|---|---|
| [`CHANGELOG.md`](CHANGELOG.md) | **版本变更记录（`v0.1.0` – `v0.1.6` 演进历史）** |
| [`docs/UNIFIED_ARCHITECTURE.md`](docs/UNIFIED_ARCHITECTURE.md) | **统一原生架构总览、Monorepo 结构、构建与部署手册** |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | **五层技术架构详解：多通道网络、Clash 分流、Session 0→1、隐私套件、编解码与 mTLS 安全模型** |
| [`docs/USAGE.md`](docs/USAGE.md) | **日常使用与运维手册：网络登录、配对、HUD 与快捷键、远程隐私/电源、自动更新与故障排查** |
| [`installer/BOM.md`](installer/BOM.md) | **组件清单（BOM）、安装包体积说明与 GPL-3.0 合规声明** |
| [`core-net/README.md`](core-net/README.md) | **内置 `tsnet` 网络引擎 (`prismdesk-net.exe`) 架构、CLI 与 IPC 协议说明** |
| [`core-host/driver-vda/README.md`](core-host/driver-vda/README.md) | **集成虚拟显示器 (`SudoVDA`) 规格、签名策略与拓扑恢复说明** |
| [`core-host/driver-audio/README.md`](core-host/driver-audio/README.md) | **集成虚拟音频接收器 (`driver-audio`) WHQL 策略与安装说明** |
| [`poc/tsnet-relay/README.md`](poc/tsnet-relay/README.md) | **内置 `tsnet` 高码率（25/50/80 Mbps）UDP 压测基准与可行性验证报告** |
| [`docs/PRODUCT_DESIGN.md`](docs/PRODUCT_DESIGN.md) | **早期架构联合评审档案与设计红线推导记录** |
