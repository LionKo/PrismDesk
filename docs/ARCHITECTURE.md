# 技术架构与配置详解

本文档详细说明 **PrismDesk (`v0.1.6`)** 的五层技术架构、网络与代理协同规则、虚拟显示与隐私套件机制、显卡编解码策略以及安全权限模型。

---

## 1. 网络传输层：多通道组网 + Clash Verge TUN 协同

### 1.1 四种网络连接模式
PrismDesk 通过统一的 `NetworkProvider`（`src-tauri/src/network.rs`）支持以下 4 种路径（及默认 `Auto` 自动协商）：

| 模式 | 实现方式 | 适用场景 |
|---|---|---|
| **内置 Tailscale (`EmbeddedTsnet`)** | 独立隔离的 Go 用户态引擎 `prismdesk-net.exe`（`tailscale.com/tsnet`），经 `\\.\pipe\PrismDeskNetIPC` 控管 | 免装官方 Tailscale 客户端、软件内直接 OAuth 登录，不装 Wintun、不改系统路由表 |
| **系统 Tailscale (`SystemTailscale`)** | 零侵入复用本机已安装的系统 Tailscale（Wintun 内核态直通） | 本机已运行系统 Tailscale 并希望保留现有 Exit Node / 子网路由 / 企业策略 |
| **自建 Headscale (`Headscale`)** | `prismdesk-net.exe` 连接用户指定的 Headscale `ControlURL`（支持 OAuth 或 AuthKey） | 私有化自建控制面 |
| **局域网直连 (`DirectLan`)** | 免账号手动添加局域网 IP / 主机名，采用标准 4 位 PIN 配对 | 纯内网 / 离线局域网环境 |

> **实测开销参考**：经 [`poc/tsnet-relay/README.md`](../poc/tsnet-relay/README.md) 实测，在 25 / 50 / 80 Mbps RTP 风格 UDP 双跳转发下，`tsnet` 模式相对系统回环基线的 p50 延迟增量仅 **+0.15 ~ +0.18 ms**，0% 丢包。

### 1.2 链路特性与 NAT 打洞
- 多台主机处于同一个 Tailscale 虚拟局域网（`100.64.0.0/10` / `fd7a:115c:a1e0::/48`）。
- 典型跨网场景下，一端为 Easy NAT、另一端为对称 NAT（`MappingVariesByDestIP: true`）时，通常可完成 WireGuard UDP 打洞，同城 P2P 直连可达个位数毫秒级延迟。
- **稳固直连建议**：若对端位于对称 NAT 网络下，可在 Easy NAT 侧路由器将 **UDP `41641`** 固定端口转发到目标主机内网地址（`<LAN-IP>:41641`），可显著减少空闲重连时短暂回落 DERP 的情况。

### 1.3 Clash Verge / Mihomo TUN 防干扰配置（只读体检）
若电脑同时开启 Clash Verge Rev（Mihomo TUN 模式），不排除 Tailscale 与 PrismDesk 进程时，TUN 会截获 UDP 打洞包并改写源端口，导致退化为 DERP 中转。PrismDesk 内置体检保持 **100% 只读**，仅给出可复制修复片段，绝不自动篡改用户配置：

- **TUN 路由排除 (`tun.route-exclude-address`)**：
  - `100.64.0.0/10`（Tailscale IPv4 CGNAT 网段，直接绕过 TUN）
  - `fd7a:115c:a1e0::/48`（Tailscale IPv6 网段）
  - `192.168.0.0/16`（本地局域网）
- **进程与网段直连规则 (`rules`)**：
  - `PROCESS-NAME,tailscaled.exe,DIRECT`
  - `PROCESS-NAME,tailscale-ipn.exe,DIRECT`
  - `PROCESS-NAME,tailscale.exe,DIRECT`
  - `PROCESS-NAME,PrismDeskService.exe,DIRECT`
  - `PROCESS-NAME,prismdesk-net.exe,DIRECT`
  - `IP-CIDR,100.64.0.0/10,DIRECT,no-resolve` / `IP-CIDR6,fd7a:115c:a1e0::/48,DIRECT,no-resolve`
  - *(注：不对 `PrismDesk.exe` 做全局进程直连，避免应用内 GitHub 更新下载绕过代理变慢；若仍兼容旧主机可保留 `sunshine.exe` / `Moonlight.exe`)*
- **DNS 防 Fake-IP 污染 (`dns.fake-ip-filter`)**：将 `+.ts.net`、`+.tailscale.com`、`+.tailscale.io` 与 `100.64.0.0/10` 加入 `fake-ip-filter`，由 Tailscale MagicDNS (`100.100.100.100`) 解析。

### 1.4 端口规划与精细防火墙
`PrismDeskService.exe` 监听以下串流端口，安装脚本仅对 **Private (`LocalSubnet`)** 与 **Tailscale (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`)** 网段放行并绑定至 `PrismDeskService.exe` 进程：
- **TCP `47984`**：HTTPS mTLS 加密配对、`/prismdesk/autopair`、`/privacy`、`/power` 及交互扩展端点（`/prismdesk/cursor`、`/prismdesk/clipboard`、`/prismdesk/displays`、`/prismdesk/files/*`）
- **TCP `47989`**：HTTP `serverinfo` 与初始握手
- **TCP `48010`**：RTSP 串流会话协商
- **UDP `47998~48000`、`48002`、`48010`**：视频 RTP、ENet 键鼠控制与 Opus 音频流
- **零 WebUI 暴露**：PrismDesk 原生宿主服务**从不开放 `47990` Web 管理端口**，所有本机管理均经由本地 ACL 命名管道 `\\.\pipe\PrismDeskHostIPC`。

---

## 2. 服务端采集、Session 隔离与隐私防窥层

### 2.1 Session 0 Supervisor → Session 1 `SYSTEM` Worker (`session_broker.rs`)
- Windows 服务默认运行在隔离的 **Session 0**，无法直接调用 `IDXGIOutputDuplication` 采屏、WASAPI Loopback 采音或 `SendInput` 注入。
- `PrismDeskService.exe --service` 作为 Session 0 监管进程，绑定 `KILL_ON_JOB_CLOSE` Job Object，自动在当前活动控制台会话（`WTSGetActiveConsoleSessionId`）以 `LocalSystem` 令牌拉起 `--worker` 子进程。
- 该机制保证无论是普通桌面、**Windows 锁屏界面 (`Winlogon`)** 还是 **UAC 提权弹窗**，均可无缝采集画面与接收键鼠输入；服务态数据统一存于 `C:\ProgramData\PrismDesk`。

### 2.2 虚拟显示器与锁屏黑屏根因 (`driver-vda` / `vda.rs`)
- 集成 **SudoMaker Virtual Display Adapter（SudoVDA）** 管理能力（默认复用已有健康实例，详细规格见 [`core-host/driver-vda/README.md`](../core-host/driver-vda/README.md)），可按客户端请求的分辨率与刷新率（最高支持 4K / 120Hz+）动态输出，不受物理显示器规格限制。
- **锁屏黑屏根因与解法**：若仅把虚拟屏挂为物理主屏右侧的扩展副屏，被控端处于 `LogonUI` 锁屏时 Windows 仅在主屏（`X=0`）渲染锁屏界面，副屏会持续黑屏。开启独占虚拟屏（`ensure_only_display` + `headless_mode`）后，连入瞬间自动记录 `DisplayTopologySnapshot`、停用物理显示器并将虚拟屏设为唯一主屏（`X=0`），一举解决锁屏黑屏并实现物理屏防窥黑屏；断连或服务退出时自动恢复原物理拓扑（兜底调用 `SDC_TOPOLOGY_EXTEND`）。
- **静默安装避坑**：全部安装脚本采用显式引号路径与 `WorkingDirectory`，杜绝旧版脚本 `pushd %~dp0` 在带空格路径下失败的缺陷。

### 2.3 远程隐私防窥套件 (`privacy.rs` + `audio_privacy.rs` + `input_guard.rs`)
- **虚拟音频黑洞静音 (`driver-audio`)**：通过 Windows `IPolicyConfig` 在隐私静音生效时将默认音频渲染设备切换至 WHQL 签名的虚拟音频接收器（如 `Steam Streaming Speakers` / `VB-Cable` / `VoiceMeeter`，见 [`core-host/driver-audio/README.md`](../core-host/driver-audio/README.md)），实现**被控端物理扬声器完全静音、远端控制机保留完整 48 kHz Opus 立体声音频**；断连或退出时自动恢复原默认播放设备。
- **本地键鼠防窥拦截 (`input_guard.rs`)**：使用低级钩子 `WH_KEYBOARD_LL` + `WH_MOUSE_LL` 拦截被控机本地物理键鼠事件，同时精准放行带有 `PRISMDESK_INPUT_EXTRA_INFO` 标记的远端 `SendInput` 事件。物理机操作者可随时按下 **`Ctrl + Alt + Esc`** 紧急退出隐私防窥并恢复物理屏幕与音频（Windows 原生 `Ctrl + Alt + Del` 亦永不被拦截）。
- **断连延时自动锁屏**：支持 0–60 秒可取消延时自动锁屏（服务正常停止时不误锁）。

---

## 3. 硬件编解码层：异步 MFT 与显卡能力矩阵

`core-host/src/encoder.rs` 通过 Windows Media Foundation D3D11 异步硬件 MFT 自动探测显卡能力，`core-client/src/decoder.rs` 调用 D3D11 + Media Foundation D3D11VA 硬解，音频由静态编译的 `core-opus`（Xiph `libopus 1.5.2`）提供低延迟 48 kHz 编解码。

| 能力维度 | NVIDIA NVENC（如 RTX 30 系列） | AMD AMF / VCN 3.0（如 RX 6000 系列） | 新一代显卡（RTX 40+ / RX 7000+ / Intel Arc） |
|---|---|---|---|
| **H.264 硬编 / 硬解** | 支持 / 支持 | 支持 / 支持 | 支持 / 支持 |
| **HEVC (H.265) 8/10-bit 硬编 / 硬解** | **支持 / 支持** | **支持 / 支持** | **支持 / 支持** |
| **HEVC YUV 4:4:4 硬编** | **支持**（需解码端同支持） | 不支持（自动回退 4:2:0） | 视型号而定 |
| **AV1 硬编 / 硬解** | 不支持硬编 / 支持硬解 | 不支持硬编 / 支持硬解 | **支持 / 支持** |

**参数诚实协商原则**：
1. **默认优先 HEVC**：SDR 模式下诚实使用 **HEVC 8-bit (BT.709)**，仅在开启 HDR 链路时协商 **HEVC Main10 (10-bit)**；不支持 AV1 硬编的显卡默认禁用 AV1，杜绝退回 CPU 软编。
2. **码率匹配上行宽带**：
   - 上行充裕（100 Mbps+）：`40~65 Mbps`（2K 60/120fps）。
   - 普通家宽上行（30~50 Mbps）：建议 `15~35 Mbps`。
   - 弱网 / 移动热点 / DERP 中转：选择「省流 1080p」（`15 Mbps` 起步，可在高级设置下调至 `6~8 Mbps`）。

---

## 4. 客户端渲染、预设与统一配置

### 4.1 内置三档场景画质预设（`src-tauri/src/native_client.rs`）

| 预设名称 | 分辨率与帧率 | 默认码率 | 编码与显示模式 | 适用场景 |
|---|---|---|---|---|
| **办公极清 2K 60fps**（默认） | `2560×1440 @ 60fps` | `40 Mbps` | `HEVC 8-bit (SDR)` · **无边框全屏 (`borderless`)** · 1:1 绝对鼠标 | 2K 桌面办公点对点锐利文字 |
| **丝滑高刷 1440p120** | `2560×1440 @ 120fps` | `65 Mbps` | `HEVC 8-bit (SDR)` · **无边框全屏 (`borderless`)** · 1:1 绝对鼠标 | Direct 直连且本地屏幕 ≥ 120Hz |
| **省流 1080p** | `1920×1080 @ 60fps` | `15 Mbps` | `HEVC / H.264` · **窗口化 (`windowed`)** · 1:1 绝对鼠标 | 弱网、移动热点或 DERP 中转兜底 |

核心交互与桌面增强机制：
- `absolute_mouse = true`：1:1 绝对鼠标映射（移动与点击均统一采用 `compute_aspect_fit_rect` 等比视口换算，消除留黑边时的悬停/点击偏移）。
- **实时本地硬件光标同步（`core-host/src/cursor.rs` + `core-client/src/cursor.rs`）**：DXGI `AcquireNextFrame` 在跳过纯光标帧前先捕获 `GetFramePointerShape`（Monochrome AND/XOR、32-bit Color BGRA、MaskedColor）与可见性，经 SHA-256 去重与 `tokio::sync::watch` 通过 Keep-Alive mTLS `/prismdesk/cursor` 推送；客户端按哈希缓存原生 Win32 `HCURSOR` 并在 `WM_SETCURSOR`（仅限 `HTCLIENT`）瞬时切换，实现零拖拽延迟与完整光标变形体验。
- **失焦防卡键 / IME / DPI 自适应（`core-client/src/input.rs` + `window.rs`）**：追踪已按下键鼠，在 `WM_KILLFOCUS` / `WM_CAPTURECHANGED` / `WM_CLOSE` 自动向远端补发 release；默认通过 `ImmAssociateContext(hwnd, 0)` 禁用串流窗本地 IME 干扰并过滤 `VK_PROCESSKEY (0xE5)`，同时提供 HUD 菜单切换本地 `WM_IME_COMPOSITION` 经 32 字节 UTF-8 分段（`LiSendUtf8TextEvent`）直发远端；响应 `WM_DPICHANGED` 动态调整窗口与 HUD 缩放。
- **双向剪贴板与流式文件传输（`clipboard.rs` + `files.rs`）**：支持 `CF_UNICODETEXT` 与 zlib 压缩 `CF_DIB` 图片双向同步（SHA-256 内容哈希防回环）；支持拖放（`WM_DROPFILES`）与选文件流式上传至活动控制台用户桌面 `PrismDesk传输`（经 `WTSQueryUserToken` + `GetUserProfileDirectoryW` 解析真实用户目录），以及远端 `CF_HDROP` 复制文件的单会话随机 Token 流式下载。
- `vsync = false` / `frame_pacing = false`：优先最低输入延迟（可在高级参数按需开启防撕裂）。
- `capture_sys_keys = false`：默认不劫持本机 `Alt+Tab` / `Win`（可按 `Ctrl+Alt+Shift+K` 或 HUD 菜单按需开关）。
- **顶部极简自动隐藏 HUD（`core-client/src/hud.rs`）**：连入时展示 ~2.5s 后收起为顶部居中细拉条（`56×7` 逻辑 px，贴齐 `y = 0`），悬停展开、移开 ~1.2s 收起，不破坏 D3D11 呈现链路。

### 4.2 统一配置与日志路径
- 全栈用户配置收敛于单一文件：`%LOCALAPPDATA%\PrismDesk\prismdesk.json`（支持 `PRISMDESK_DATA_DIR` 覆盖，再无 `Moonlight.ini` / 注册表 / `sunshine.conf` 分裂问题）。
- 客户端、宿主服务、虚拟屏、网络与更新日志统一汇聚：`%LOCALAPPDATA%\PrismDesk\logs\prismdesk.log`。
- 安装态服务共享数据与资源所有权清单：`%ProgramData%\PrismDesk\`（含 `ownership.json`、`audio-ownership.json`）。

---

## 5. 权限、配对与安全模型

### 5.1 控制面与凭据隔离
- **本地控制面**：`PrismDesk.exe` 仅以普通用户权限运行，通过带严格 DACL 保护的本地命名管道 `\\.\pipe\PrismDeskHostIPC` 管理 `PrismDeskService.exe`，通过 `\\.\pipe\PrismDeskNetIPC` 管理 `prismdesk-net.exe`。
- **单实例防多开**：持有 `Local\PrismDeskSingleInstanceMutex` 与仅限本机的 `\\.\pipe\PrismDeskSingleInstanceWake`（`PIPE_REJECT_REMOTE_CLIENTS`）。

### 5.2 配对与 mTLS 端点安全
- **原子应用内 PIN 审批 (`/pair`)**：远端首次发起配对时，被控端 PrismDesk 弹出审批卡片展示客户端名称、来源 IP、证书 SHA-256 指纹与 4 位 PIN，机主显式确认后原子写入客户端证书。
- **Tailscale 同账号零 PIN 自动配对 (`/prismdesk/autopair`)**：仅在开启 `auto_pair_same_tailnet` 时生效。通过本机系统 Tailscale 或 `prismdesk-net.exe` 进程内 WhoIs 严格验证来源 IP 属于 Tailscale 网段（`100.64.0.0/10` / `fd7a:115c:a1e0::/48`）且 `UserID` 与本机完全一致，**显式拒绝 `Tagged` 节点与 `ShareeNode` 共享节点**。
- **mTLS 强鉴权敏感与扩展接口**（全部严格校验证书指纹已配对，未配对返回 `403`）：
  - `/privacy`：动态查询/切换远程物理屏黑屏、虚拟音频静音、本地键鼠拦截与断连锁屏。
  - `/power`：支持 `lock`、`sas`（`Ctrl+Alt+Del` 安全注意序列）、`shutdown`（保底 ≥ 1s、默认 5s 延时）、`reboot`、`cancel_shutdown`，确保 HTTP 响应先安全回传且支持随时撤销。
  - `/prismdesk/cursor` & `/prismdesk/clipboard`：支持 HTTP/1.1 Keep-Alive 长轮询，同步硬件光标形状与文本/压缩图片剪贴板。
  - `/prismdesk/displays`：查询已挂接 DXGI 显示器并在串流中热切换采集输出及鼠标映射边界。
  - `/prismdesk/files/upload`、`/prismdesk/files/copied`、`/prismdesk/files/download`：上传强制剥离路径穿越与非法字符并限制 2 GiB 流式写盘；下载仅暴露远端剪贴板 `CF_HDROP` 显式复制的文件并绑定随机不透明 Token，绝不开放任意文件系统路径读取。

### 5.3 兼容传统 Apollo / Sunshine 主机说明
若环境中仍有旧版 Apollo / Sunshine 宿主需要临时兼容：
- 端口 `47990` 仅属于旧版 Apollo/Sunshine Web 后台，建议在防火墙封堵外网与非信任网卡访问，并将 `origin_web_ui_allowed` 收紧为 `pc`。
- PrismDesk 检测到旧服务占用 `47984/47989/48010` 时仅只读告警并跳过自启 `PrismDeskService`，绝不静默停用或改动第三方服务。
