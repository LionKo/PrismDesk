# PrismDesk Embedded Network Engine (`core-net` / `prismdesk-net.exe`)

`core-net` 是 PrismDesk 内置的 Go 用户态网络引擎（基于 `tailscale.com/tsnet`，BSD-3-Clause 开源协议），用于为 PrismDesk 提供**免安装官方系统 Tailscale 的软件内 OAuth 登录、设备发现、点对点加密隧道与进程内同账号 WhoIs 校验**，同时支持自建 **Headscale** 控制面。

---

## 核心特性

1. **零侵入隔离运行**：
   - 使用纯用户态 WireGuard + gVisor netstack，不安装 Wintun 内核网卡，不修改 Windows 路由表或 DNS 设置，与系统级 Tailscale 客户端完全共存、互不干扰。
   - 独立持久化状态目录：`%LOCALAPPDATA%\PrismDesk\tsnet-state\tailscale\`（官方 Tailscale）或 `...\tsnet-state\headscale\`（自建 Headscale）。
2. **ACL 保护本地命名管道控制面**：
   - 仅监听本机命名管道 `\\.\pipe\PrismDeskNetIPC`，采用逐行 JSON-RPC 协议与 `PrismDesk.exe`（`src-tauri/src/network.rs`）及 `PrismDeskService.exe`（`core-host/src/tailscale_whois.rs`）通信。
3. **透明 GameStream TCP + UDP 双端中继**：
   - **客户端出站隧道 (`open_tunnel` / `close_tunnel`)**：在本地回环地址映射远端主机全部 6 个串流端口（TCP `47989/47984/48010` + UDP `47998/47999/48000`），原生 `core-client` 透明穿透 `tsnet` 建连。
   - **被控端入站中继 (`set_host_relay`)**：当本机开启被控时，在 `tsnet` 节点监听上述 6 个端口并转发至本机 `PrismDeskService.exe`，同时记录入站源端口与远端 `tsnet` 节点映射以支撑同账号免 PIN 自动配对。
4. **毫秒级进程内同账号 WhoIs 校验**：
   - 通过 `whois_local_port` 与 `whois_ip` 直接调用 `tsnet.LocalClient.WhoIs`，无需拉起外部 `tailscale.exe` 子进程，严格校验同 `UserID` 并拦截 `Tags` / `ShareeNode`。
5. **体积裁剪 (`ts_omit_*`)**：
   - 默认构建通过 Tailscale `ts_omit_*` build tags 剔除无关模块（AWS/Kube/SSH/Serve/Taildrop/WebClient 等），结合 `-ldflags="-s -w"` 显著减小二进制体积。

---

## 命令行参数 (`prismdesk-net.exe`)

| 参数 | 默认值 | 说明 |
|---|---|---|
| `--pipe` | `\\.\pipe\PrismDeskNetIPC` | ACL 保护的本地 IPC 命名管道路径 |
| `--state-dir` | `%LOCALAPPDATA%\PrismDesk\tsnet-state` | `tsnet` 持久化状态根目录 |
| `--hostname` | 本机主机名 | 覆盖内嵌 Tailscale 节点主机名 |
| `--control-url` | 空（官方 Tailscale） | 可选：自建 Headscale 的 ControlURL |
| `--autostart` | `false` | 若目标模式已存在 `tailscaled.state`，启动时自动拉起 `tsnet` 节点 |
| `--host-relay` | `false` | 节点就绪后自动启用被控端入站串流转发 |
| `--verbose` | `false` | 开启 `tsnet` 内部详细日志 |

---

## IPC 协议方法 (`ipc.go`)

通信格式为换行分隔 JSON：`{"method":"...","params":{...}}` → `{"ok":true,"data":...,"error":"..."}`。

| Method | 用途 |
|---|---|
| `ping` | 探活，返回 `{"service":"prismdesk-net"}` |
| `get_status` | 返回运行状态、登录态、OAuth `auth_url`、账号邮箱、Tailnet 名称、本机节点与在线/离线 Peer 列表 |
| `start_login` | 启动内置 Tailscale 或 Headscale 登录流程（支持浏览器 OAuth 或 `auth_key`） |
| `logout` | 注销当前内嵌节点并清理登录态 |
| `ping_peer` | 对指定 Peer IP/主机名执行链路探针，返回 `direct` / `peer_relay` / `derp` 与 RTT |
| `open_tunnel` | 为目标 `peer_ip` 建立本地回环出站转发隧道，返回本地绑定 IP 与映射端口 |
| `close_tunnel` | 关闭指定 `peer_ip` 的出站转发隧道 |
| `set_host_relay` | 开启或关闭被控端入站串流中继 |
| `whois_local_port` | 根据入站本地转发源端口反查远端 `tsnet` 身份与同账号归属（供 `core-host` 自动配对调用） |
| `whois_ip` | 按远端 Tailscale IP 执行同账号归属校验 |
| `shutdown` | 优雅关闭所有隧道、`tsnet` 节点与守护进程 |

---

## 构建与测试

依赖用户态便携 Go（`%LOCALAPPDATA%\PrismDesk-Toolchain\go\bin`）或系统 `PATH` 中的 Go（版本要求见 `go.mod`）：

```powershell
# 构建体积裁剪版 prismdesk-net.exe，并自动同步至已存在的 Rust target 输出目录
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\core-net\build.ps1

# 如需完整未裁剪版
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\core-net\build.ps1 -Full

# 运行单元测试
Push-Location .\core-net
go test -v -count=1 -timeout 90s ./...
Pop-Location
```

> 相关性能实测数据（25 / 50 / 80 Mbps UDP RTP 双跳压测与延迟开销分析）详见 [`poc/tsnet-relay/README.md`](../poc/tsnet-relay/README.md)。
