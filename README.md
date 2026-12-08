# PrismDesk — 个人多机四合一原生远程桌面（Windows 11 · Tailscale 底座）

> **开源协议**：GPL-3.0（见 [`LICENSE`](LICENSE) 与 [`installer/BOM.md`](installer/BOM.md)）  
> **架构定位**：面向个人多台 Windows 11 主机的 **UU 远程风格一体化原生远程桌面**——将 **桌面控制壳 + 原生内嵌串流客户端 + 无 WebUI 统一后台宿主服务 + 虚拟显示器** 融合成单一产品，依托现有系统级 **Tailscale** 实现准局域网画质与低延迟（同城 P2P 直连可达个位数毫秒级延迟）。

---

## 核心特性（True 4-in-1 Fusion）

- **UU 远程风格单屏融合交互（无模式切换 Tab）**：主界面取消冗余的「控制端 / 被控端」标签切换，单屏整合 **本机远控状态栏 (`ThisPcBar`) + 我的设备画廊 (`DeviceGallery`) + 本机被控详情抽屉 (`HostSettingsDrawer`)**，一键直连任意 Tailnet 设备，同时就地掌控本机被控状态与物理屏防窥黑屏。
- **单一产品、零外挂拼接**：不启动外部 `Moonlight.exe`，不安装外部 Web 后台，没有 `Moonlight.ini` / `sunshine.conf` / 管理后台密码。
- **原生内嵌串流客户端 (`core-client`) + 原生 `libopus` 音频 (`core-opus`)**：静态链接 `moonlight-common-c` 与 `core-opus`（内置静态编译 `libopus`），自带原生 Win32 串流窗口与顶部悬浮控制药丸（HUD），直接调用 Windows 11 原生 **Direct3D 11 + Media Foundation D3D11VA 硬解（HEVC / H.264）+ `libopus` 音频解码 / WASAPI 播放 + 1:1 绝对鼠标**，零臃肿外置 FFmpeg DLL。
- **统一无头宿主服务 (`prismdesk-service.exe` / `core-host`) 与一体化自动生命周期**：
  - 依据统一配置 `allow_remote_control` 在 PrismDesk 启动时于后台自动拉起 `PrismDeskService`（若检测到旧版 Apollo / Sunshine 占用默认端口则仅告警提示，绝不干预现有服务）。
  - 支持 Windows 服务（锁屏 `LogonUI` 捕获）与用户态前台/后台模式，仅通过带 ACL 保护的本地命名管道 `\\.\pipe\PrismDeskHostIPC` 受 `prismdesk.exe` 控管。
  - **DXGI 桌面复制 + Media Foundation D3D11 硬编**（自动调用 NVIDIA NVENC / AMD AMF / Intel QSV）+ **WASAPI Loopback / `core-opus` 原生 Opus 编码**，同时兼容标准 Moonlight 客户端（iPhone / MacBook 也可直连）。
  - **应用内原子配对审批**：远端配对请求直接弹窗推送至被控端 PrismDesk 界面（展示设备名、Tailscale IP、客户端证书指纹与 4 位 PIN），无需打开任何浏览器后台。
- **Windows 单实例防重 + 系统托盘唤醒 + 统一配置日志中心**：
  - 关闭窗口自动最小化到系统托盘（支持 `--minimized` 开机静默自启）；通过用户级命名互斥锁 `Local\PrismDeskSingleInstanceMutex` 与仅限本机的命名管道 `\\.\pipe\PrismDeskSingleInstanceWake`（`PIPE_REJECT_REMOTE_CLIENTS`）防多开，重复双击 `prismdesk.exe` 或 `Start-PrismDesk.cmd` 时直接唤出并聚焦当前托盘中的主窗口（传 `--minimized` 时保持静默不弹窗）。
  - 全栈配置统一存于 `%LOCALAPPDATA%\PrismDesk\prismdesk.json`，客户端/宿主服务/虚拟屏/网络日志统一汇聚于 `%LOCALAPPDATA%\PrismDesk\logs\prismdesk.log`。
- **硬件诚实协商 + 100% 只读 Clash 诊断**：诚实区分 SDR HEVC 8-bit 与 HDR Main10、依据显卡硬件能力自动协商 AV1 / YUV 4:4:4 编码开关（不支持 AV1 硬编的显卡默认关闭 AV1）；只读检测 Clash/Mihomo `198.18.0.0/15` Fake-IP 与路由出口并提供可复制修复片段，绝不静默改写代理配置。

---

## 快速构建与启动（零管理员权限便携工具链）

仓库内置用户态便携工具链激活脚本 [`scripts/dev-env.ps1`](scripts/dev-env.ps1)（Rust `stable-x86_64-pc-windows-gnullvm` + LLVM-MinGW `ucrt-x86_64`，无需安装 Visual Studio，无需改动系统全局 PATH）：

```powershell
# 1. 激活本地便携编译环境
. .\scripts\dev-env.ps1

# 2. 构建前端静态资源
npx tsc --noEmit
npm run build

# 3. 运行 Rust 工作区全部单元测试与集成测试
cargo test --workspace

# 4. 编译发布版可执行文件：
#    - target\x86_64-pc-windows-gnullvm\release\prismdesk.exe
#    - target\x86_64-pc-windows-gnullvm\release\prismdesk-service.exe
cargo build --release --workspace
```

**一键启动**：直接双击仓库根目录的 [`Start-PrismDesk.cmd`](Start-PrismDesk.cmd)（或在终端执行 `.\Start-PrismDesk.cmd` / `.\Start-PrismDesk.cmd --minimized`），脚本会优先拉起 Release 产物 `target\x86_64-pc-windows-gnullvm\release\prismdesk.exe`（不存在时回退至 Debug 版本）；若 PrismDesk 已在系统托盘常驻，再次启动将直接唤出已有主窗口而不会产生重复图标。

---

## 个人主机一键部署与干净卸载

所有部署脚本均支持零侵入 `-DryRun` 预演（不会改动本机正在运行的服务、驱动或防火墙）：

```powershell
# 运行安装脚本 AST 语法校验 + 安全基线检查 + 零改动 DryRun 套件
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\test-installer-scripts.ps1

# 预演个人主机部署计划（零改动）
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -DryRun

# 一键部署到 C:\Program Files\PrismDesk（管理员终端）
# 自动配置开机托盘自启、PrismDeskService 服务、Private/Tailscale 精细防火墙并复用已有虚拟屏
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1

# 干净卸载（排空服务 -> 恢复物理显示器 -> 仅移除 PrismDesk 自有资源）
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\scripts\deploy-personal.ps1 -Uninstall
```

如需构建单文件 NSIS 安装包（需安装 NSIS 3.x `makensis.exe`）：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\installer\build-installer.ps1 -Version 0.2.0 -WebView2Mode Online
```

---

## 运行环境与硬件能力参考

| 维度 | 说明 |
|---|---|
| **操作系统** | Windows 11 x64（控制端与被控端一体化支持） |
| **网络底座** | 系统级 Tailscale WireGuard P2P（自动识别 Direct / Peer Relay / DERP 链路状态） |
| **显卡硬编 / 硬解** | 支持 NVIDIA NVENC / AMD AMF / Intel QSV（通过 Windows Media Foundation D3D11VA 自动探测并诚实协商 HEVC 8/10-bit、4:4:4 与 AV1 能力） |
| **虚拟显示器** | 兼容 `SudoMaker Virtual Display Adapter`（默认复用已有健康实例，支持独占虚拟屏与断连自动恢复物理显示器） |

---

## 文档索引

- [docs/UNIFIED_ARCHITECTURE.md](docs/UNIFIED_ARCHITECTURE.md)：**PrismDesk 四合一统一单体架构、原生编译与部署手册**。
- [installer/BOM.md](installer/BOM.md)：**组件清单（BOM）、体积透明说明与 GPL-3.0 合规声明**。
- [docs/PRODUCT_DESIGN.md](docs/PRODUCT_DESIGN.md)：架构设计方案与安全红线基线。
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) / [docs/USAGE.md](docs/USAGE.md)：底层网络调优、Clash 分流规则与日常使用说明。
