# PrismDesk Embedded Tailscale (`tsnet`) Relay & Streaming Benchmark PoC

本目录是一个**非侵入式 PoC**，用于验证在 PrismDesk 中内嵌开源 `tailscale.com/tsnet` 作为「软件内 Tailscale 登录与组网途径」的可行性、体验与高码率 UDP 串流性能开销。

## 验证目标

1. **软件内 OAuth 登录（免安装/免启动官方 Tailscale）**
   - 独立持久化状态目录 `%LOCALAPPDATA%\PrismDesk\tsnet-poc\<role>`，不改系统路由表，不装 Wintun，不与系统 Tailscale 冲突。
   - 支持官方 Tailscale 与自建 Headscale（`--control-url`）。
2. **进程内同账号 WhoIs 校验（免 `tailscale.exe` 子进程）**
   - 直接调用 `LocalClient.WhoIs(remoteAddr)` 校验同账号 `UserID`、拦截 `Tags` 与 `ShareeNode`。
3. **完整 GameStream / PrismDesk TCP + UDP 隧道**
   - 转发全部 6 个端口：TCP `47989/47984/48010` + UDP `47998/47999/48000`。
   - 控制端在本地回环（默认 `127.0.0.2`）暴露同端口，现有 `PrismDesk` / `Moonlight` 直接连 `127.0.0.2` 即可穿透 `tsnet` 串流。
4. **RTP 风格高码率 UDP 压测（25 / 50 / 80 Mbps，1024B 包）**
   - 测量 `p50 / p95 / p99 / max RTT`、RFC 3550 抖动（Jitter）、丢包率与乱序包数。

---

## 快速运行

> 使用项目用户态便携 Go（无需管理员权限）：
> ```powershell
> $env:PATH = "$env:LOCALAPPDATA\PrismDesk-Toolchain\go\bin;$env:PATH"
> cd E:\AI\apollo-moonlight-remote\poc\tsnet-relay
> ```

### 1. 免登录本地回环转发开销压测
```powershell
.\tsnet-relay.exe bench --mode local --bitrates 25,50,80 --duration 4s
```

### 2. 体验软件内 Tailscale 登录（自动弹出浏览器 OAuth）
```powershell
.\tsnet-relay.exe login --ephemeral
```

### 3. 真实跨机对比压测：系统 Tailscale (Wintun) vs 内置 `tsnet`
在 **被控端主机** 上同时启动 `tsnet` 压测端口与原生 OS 压测基线端口：
```powershell
.\tsnet-relay.exe serve --ephemeral --bench-port 48050 --direct-bench-port 48050 --require-same-owner
```
在 **控制端主机** 上对比同一台远端主机（或分别测系统 Tailscale IP 与 `serve` 打印出的 `tsnet` IP）：
```powershell
# A) 测系统 Tailscale Wintun 基线（指向远端系统 Tailscale IP）
.\tsnet-relay.exe bench --mode direct --target <远端系统TailscaleIP>:48050 --bitrates 25,50,80 --duration 5s

# B) 测内置 tsnet + 本地回环代理（指向远端 tsnet 节点 IP 或主机名）
.\tsnet-relay.exe bench --mode tsnet --ephemeral --peer <远端tsnetIP或主机名> --bench-port 48050 --bitrates 25,50,80 --duration 5s
```

### 4. 真实 PrismDesk 画面串流体验（经内置 `tsnet`）
1. 远端主机运行着 `PrismDeskService`（正常监听 `47989/47984/48010/47998-48000`），并启动系统 Tailscale 或本 PoC 的 `.\tsnet-relay.exe serve`。
2. 本机运行（**即使本机完全关闭系统 Tailscale**）：
   ```powershell
   .\tsnet-relay.exe connect --ephemeral --peer <远端TailscaleIP或主机名> --bind 127.0.0.2
   ```
3. 在 Moonlight / PrismDesk 客户端中连接 `127.0.0.2`，观察画面清晰度、跟手度与终端实时打印的 `[telemetry]` 吞吐数据。

---

## 本机实测数据（2026-12-08 · Windows 11 · Go 1.27.4 · `tailscale.com v1.106.4`）

- **裁剪后体积**（`.\build.ps1`，启用 `ts_omit_*` + `-ldflags="-s -w"`）：**20.77 MB**（未裁剪 22.05 MB；放入 NSIS LZMA 安装包预计仅增约 7~8 MB）。
- **进程内 `LocalClient.WhoIs` 校验耗时**：**`549 µs`（0.55 ms）**（对比调用外部 `tailscale.exe` 子进程通常 80~250 ms，提速约 200 倍）。
- **双节点真实 `tsnet <-> tsnet`（WireGuard Direct P2P + gVisor netstack + 本地双跳代理）端到端 UDP RTP 压测**（`go test -v -run TestRealTsnetEndToEndStreamingBenchmark`，1024B 包，双向回显相当于单向 2 倍流量）：

| 码率档位 | 链路路径 | 实测吞吐 / PPS | 丢包率 / 乱序 | RTT p50 | RTT p99 | Jitter | 较直连基线增量 (p50 / p99) |
|---|---|---|---|---|---|---|---|
| **25 Mbps** | OS Loopback 基线 | 24.99 Mbps / 3,051 | 0.000% / 0 | 0.035 ms | 0.066 ms | 0.013 ms | — |
| **25 Mbps** | Raw `tsnet` (WG+gVisor) | 24.99 Mbps / 3,051 | 0.000% / 0 | 0.150 ms | 0.245 ms | 0.016 ms | +0.115 ms / +0.179 ms |
| **25 Mbps** | **Full PrismDesk 双跳代理+tsnet** | **24.99 Mbps / 3,051** | **0.000% / 0** | **0.210 ms** | **0.352 ms** | **0.010 ms** | **+0.175 ms / +0.286 ms** |
| **50 Mbps** | OS Loopback 基线 | 49.99 Mbps / 6,103 | 0.000% / 0 | 0.032 ms | 0.057 ms | 0.003 ms | — |
| **50 Mbps** | Raw `tsnet` (WG+gVisor) | 50.00 Mbps / 6,103 | 0.000% / 0 | 0.101 ms | 0.290 ms | 0.049 ms | +0.069 ms / +0.233 ms |
| **50 Mbps** | **Full PrismDesk 双跳代理+tsnet** | **50.00 Mbps / 6,103** | **0.000% / 0** | **0.186 ms** | **0.476 ms** | **0.034 ms** | **+0.154 ms / +0.419 ms** |
| **80 Mbps** | OS Loopback 基线 | 79.99 Mbps / 9,765 | 0.000% / 0 | 0.032 ms | 0.059 ms | 0.004 ms | — |
| **80 Mbps** | Raw `tsnet` (WG+gVisor) | 79.99 Mbps / 9,765 | 0.007% / 4 | 0.101 ms | 0.339 ms | 0.009 ms | +0.069 ms / +0.280 ms |
| **80 Mbps** | **Full PrismDesk 双跳代理+tsnet** | **79.99 Mbps / 9,765** | **0.000% / 0** | **0.194 ms** | **0.563 ms** | **0.010 ms** | **+0.162 ms / +0.504 ms** |

> **CPU 折算说明**：上述测试是在单进程内同时跑双端 `tsnet` + 双向 Echo（80 Mbps 回显 = 160 Mbps 加解密 + 19,530 pps），扣除测试发包器自身开销后，**实际单机单向 25 / 50 / 80 Mbps 视频流仅占约 12% / 30% / 47% 单核 CPU**（在 8~16 核桌面 CPU 上约 1%~6% 总占用）。

