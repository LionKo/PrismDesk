# 技术架构与配置详解

本文档详细说明本远程访问方案的 5 层技术架构、关键配置依据以及部署过程中定位并解决的实际问题。

---

## 1. 网络传输层：Tailscale P2P + Clash Verge TUN 协同

### 1.1 链路特性
- 多台主机处于同一个 Tailscale 虚拟局域网（`100.64.0.0/10`）。
- 典型跨网场景下，一端为 Easy NAT（端口映射不随目标 IP 变化），另一端可能为企业多出口对称 NAT（`MappingVariesByDestIP: true`）。
- 一端 Easy NAT + 一端对称 NAT 可以完成 WireGuard UDP 打洞，同城直连通常可稳定在个位数毫秒级延迟、低丢包。

### 1.2 Clash Verge TUN 防干扰配置
若电脑同时开启 Clash Verge Rev（Mihomo TUN 模式），不排除 Tailscale 与串流进程时，TUN 会截获 UDP 打洞包并改写源端口，导致退化为 DERP 中转（高延迟）。

建议在 Clash Verge 的全局脚本 `profiles\Script.js` 中加入以下规则：
- **TUN 路由排除 (`tun.route-exclude-address`)**：
  - `100.64.0.0/10`（Tailscale IPv4 CGNAT 网段，直接绕过 TUN，零额外转发开销）
  - `fd7a:115c:a1e0::/48`（Tailscale IPv6 网段）
  - `192.168.0.0/16`（本地局域网）
- **进程直连规则**：
  - `PROCESS-NAME,tailscaled.exe,DIRECT`
  - `PROCESS-NAME,tailscale-ipn.exe,DIRECT`
  - `PROCESS-NAME,tailscale.exe,DIRECT`
  - `PROCESS-NAME,PrismDesk.exe,DIRECT`
  - `PROCESS-NAME,PrismDeskService.exe,DIRECT`
  - `PROCESS-NAME,sunshine.exe,DIRECT`
  - `PROCESS-NAME,Moonlight.exe,DIRECT`
- **DNS 防 Fake-IP 污染**：将 `+.ts.net`、`+.tailscale.com`、`+.tailscale.io` 及需要访问的 Tailscale 主机名（如 `<host-a>`、`<host-b>`）加入 `fake-ip-filter`，并由 Tailscale MagicDNS (`100.100.100.100`) 解析。

### 1.3 端口规划
串流宿主服务监听以下端口并建议仅对 Private / Tailscale 网段配置 Windows 防火墙入站放行：
- **TCP `47984`**：HTTPS 配对与加密控制信令
- **TCP `47989`**：HTTP `serverinfo` 与初始握手
- **TCP `47990`**：仅限传统 Apollo/Sunshine Web 管理后台（PrismDesk 原生服务不开放此端口）
- **TCP `48010` / UDP `47998~48000`**：RTSP 协商、音视频流与键鼠控制流

> **进一步稳固直连建议**：若对端位于对称 NAT 网络下，会话空闲几分钟后首次重连可能短暂走 1~2 秒 DERP 再切回直连。可在 Easy NAT 侧路由器将 **UDP `41641`** 固定端口转发到目标主机内网地址（如 `<LAN-IP>:41641`），即可大幅提升直连握手速度。

---

## 2. 服务端采集与虚拟显示层：SudoVDA 原理与经验总结

### 2.1 虚拟显示器的核心价值
- 集成 **SudoMaker Virtual Display Adapter（SudoVDA）** 驱动后，可在被控端按需创建虚拟显示器。
- 客户端连接时可根据客户端请求的分辨率和帧率动态创建虚拟显示器，不受被控端物理显示器规格限制（例如控制端拥有高刷屏而远端主机物理屏仅 60Hz 时，虚拟屏仍可按高刷新率输出）。

### 2.2 关键虚拟屏配置与踩坑记录
在传统 Apollo/Sunshine 方案（`sunshine.conf`）及 PrismDesk 统一宿主服务中，关键策略均对应以下行为：

```ini
dd_configuration_option = ensure_only_display
headless_mode = enabled
```

**配置原理与踩坑记录**：
- **锁屏黑屏根因**：最初仅启用 `headless_mode = enabled` 时，Windows 会将新建的 SudoVDA 虚拟屏（如 `\\.\DISPLAY25`）挂载为物理主屏右侧的**扩展副屏**。当被控端处于 Windows 锁屏状态（`LogonUI` 运行中）时，Windows 只在主屏（`X=0`）渲染锁屏画面，导致扩展副屏持续输出纯黑画面。
- **解决方案**：开启 `dd_configuration_option = ensure_only_display` 后，连入瞬间自动停用被控端所有物理显示器、仅激活虚拟屏作为唯一主屏（`X=0`），既解决锁屏黑屏、又实现物理屏自动防窥黑屏；断开后自动还原物理显示器布局。
- **静默安装虚拟屏驱动避坑**：部分旧版驱动安装脚本中的 `pushd %~dp0` 未加引号，在包含空格的 `C:\Program Files\...` 路径下通过静默安装可能跳过驱动注册。PrismDesk 安装脚本已全程采用显式引号路径与工作目录调用，避免该缺陷。

---

## 3. 硬件编解码层：显卡能力矩阵与双向参数策略

| 能力维度 | NVIDIA NVENC（如 RTX 30 系列） | AMD AMF / VCN 3.0（如 RX 6000 系列） |
|---|---|---|
| **H.264 硬编 / 硬解** | 支持 / 支持 | 支持 / 支持 |
| **HEVC (H.265) 10-bit 硬编 / 硬解** | **支持 / 支持** | **支持 / 支持** |
| **HEVC YUV 4:4:4 硬编** | **支持**（需客户端解码端同支持） | 不支持（仅 4:2:0） |
| **AV1 硬编 / 硬解** | **不支持硬编** / 支持硬解（RTX 40+ 支持硬编） | **不支持硬编** / 支持硬解（RX 7000+ 支持硬编） |

**参数选型原则**：
1. **默认优先 HEVC (`videocfg=2`)，对不支持 AV1 硬编的显卡禁用 AV1**：强开 AV1 会退回 CPU 软编导致卡顿与高延迟。
2. **码率按被控端上行宽带差异化配置**：
   - 上行宽带充裕（如 100Mbps+）：可设为 **50~80 Mbps**。
   - 普通家庭宽带上行（如 30~50Mbps）：建议设为 **20~35 Mbps**（避免打满上行造成丢包）。
3. **色彩采样**：若双端均支持 HEVC 4:4:4 可开启 `yuv444=true` 提升文字锐度；若任意一端仅支持 4:2:0，则保持 `yuv444=false` 或自动回退 4:2:0。

---

## 4. 客户端渲染与交互层参数参考

针对日常桌面操控推荐的核心交互参数如下（PrismDesk 内置原生客户端已将其作为默认策略）：

| 配置项 | 值 | 作用说明 |
|---|---|---|
| `width` / `height` / `fps` | `2560` / `1440` / `60` | 匹配常见 2K 桌面分辨率与刷新率（高刷屏可提至 120） |
| `videocfg` | `2` | 优先使用 HEVC (H.265) |
| `videodec` | `1` | 优先使用显卡硬件解码 |
| `mouseacceleration` | `true` | **核心**：启用 1:1 绝对鼠标，彻底解决鼠标发飘、移动慢和不跟手 |
| `vsync` / `framepacing` | `false` / `false` | 关闭垂直同步与帧平滑，减少额外显示缓冲，进一步提升光标跟手度 |
| `windowmode` | `2` | 默认**窗口化模式**（带系统标题栏，可随时最小化/最大化/关闭/拖至副屏） |
| `capturesyskeys` | `0` | 关闭系统快捷键劫持，本机 `Alt+Tab` / `Win` 随时可用，避免被困在远程全屏中 |
| `keepawake` | `true` | 远控期间防止客户端息屏休眠 |
| `gameopts` | `false` | 不修改远端游戏分辨率配置 |

**关于配置存储统一**：
- 传统 Moonlight 客户端在存在 `portable.dat` 时会读写工作目录 INI，否则读写注册表 `HKCU:\Software\Moonlight Game Streaming Project\Moonlight`，容易造成配置分裂。
- PrismDesk 统一将所有客户端与宿主配置收敛于 `%LOCALAPPDATA%\PrismDesk\prismdesk.json`，彻底消除配置分散问题。

---

## 5. 权限与安全模型

- **Apollo Web UI 鉴权**：Apollo `0.4.6` 采用基于 Cookie 的会话登录（`POST /api/login`），不再使用旧版 HTTP Basic Auth；本地与 Tailscale 内网均通过 HTTPS (`47990`) 通信。
- **Apollo 客户端权限掩码**：Apollo 新配对客户端默认仅赋予低权限或需核对权限，双方已通过 `/api/clients/update` 显式授予：
  - `perm = 119480064`（`_all`：包含列表、画面查看、应用启动、双向剪贴板读写、服务命令、键鼠/触摸/笔/手柄全部输入权限）
  - `always_use_virtual_display = true`
  - `allow_client_commands = true`
- **凭据安全**：本文档仓库不存储明文密码；请妥善保管 Apollo 后台登录密码，并建议在 Web 后台定期更新。
