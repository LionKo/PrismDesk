# 日常使用与运维说明

## 1. 快速上手（日常连接）

完成配对后，日常使用只需 2 步：

1. 打开 **PrismDesk**（或已配对的 Moonlight 兼容客户端）。
2. 在设备列表中点击目标主机卡片（如 `Host-A` / `Host-B`）→ 点击 **「连接桌面」**（或 `Desktop`）即可直接进入虚拟屏桌面。

> 如果目标主机正处于 Windows 锁屏界面，连入后敲一下 **空格 / 回车** 或点击鼠标即可唤出 PIN/密码解锁框；断开连接后被控端会自动恢复原物理显示器。

---

## 2. 常用快捷键速查

> **注意**：在 Windows 下必须使用键盘**左侧**的 `Ctrl + Alt + Shift` 组合键。

| 快捷键 | 功能说明 |
|---|---|
| **左 `Ctrl + Alt + Shift + X`** | 在 **窗口化 ↔ 全屏** 之间一键切换 |
| **左 `Ctrl + Alt + Shift + Q`** | 直接退出当前远程会话（回到 Moonlight 主界面，不关闭远端应用） |
| **左 `Ctrl + Alt + Shift + K`** | 一键开关**系统快捷键捕获**（需要把 `Win` / `Alt+Tab` 发给远程电脑时打开，用完再按一次关掉） |
| **左 `Ctrl + Alt + Shift + Z`** | 切换/释放鼠标锁定（全屏多屏切换时很有用） |
| **左 `Ctrl + Alt + Shift + S`** | 显示/隐藏实时监控浮窗（查看解码延迟、网络延迟、帧率、码率、编码格式） |
| **左 `Ctrl + Alt + Shift + M`** | 切换鼠标模式（绝对鼠标 ↔ 相对游戏鼠标，玩 3D FPS 游戏时可临时切换） |

---

## 3. 配对与管理说明

- **PrismDesk 原生托管模式（推荐）**：不开放任何 Web 管理后台端口，所有配对审批、已配对设备撤销与虚拟屏防窥开关均在 PrismDesk 桌面端内通过本地命名管道 `\\.\pipe\PrismDeskHostIPC` 完成。
- **传统 Apollo / Sunshine 兼容模式**：若目标主机仍运行旧版 Apollo/Sunshine，可在本机浏览器打开 `https://localhost:47990`（或通过 Tailscale 内网访问 `https://<目标主机Tailscale-IP>:47990`）进行管理。
- **忘记旧版 Apollo 后台密码时**：在对应主机以管理员身份运行命令行执行：
  ```powershell
  "C:\Program Files\Apollo\sunshine.exe" --creds <新用户名> <新密码>
  Restart-Service ApolloService
  ```

---

## 4. 扩展更多设备（macOS / iOS）

同一 Tailscale 网络中的其他设备（如 macOS 笔记本或 iOS 移动设备）同样可以直接接入：

1. 在目标设备安装 **Moonlight**（macOS 装 Moonlight Desktop，iOS 装 App Store 的 Moonlight 或 VoidLink）并确保已开启 Tailscale。
2. 在客户端中点 **「+」** 手动添加被控端的 Tailscale IP（例如 `100.64.x.x`，可通过 `tailscale ip -4` 查看）。
3. 发起配对获取 4 位 PIN 码，在被控端 PrismDesk 弹窗中核对客户端证书指纹并输入 PIN 码确认即可。

---

## 5. 进阶体验优化清单

### 5.1 解锁 2K 120Hz 高刷远控
- 若控制端主屏支持 120Hz 及以上刷新率，先在 Windows **设置 → 系统 → 屏幕 → 高级显示器** 中启用高刷新率；
- 在 PrismDesk 画质预设中选择 **「丝滑高刷 1440p120」**（或在兼容客户端将帧率改为 **120 FPS**），即可在直连链路上体验高刷虚拟屏。

### 5.2 消除对称 NAT 下的首次握手延迟（路由器端口转发）
- 如果某台主机位于家用 Easy NAT 路由器后，可在路由器管理页的「端口转发 / 虚拟服务器」中新增一条规则：
  - **协议**：`UDP`
  - **外部端口**：`41641`
  - **内部 IP**：`<该主机局域网固定 IP>`（建议同时绑定静态 DHCP）
  - **内部端口**：`41641`
- 配置后可大幅减少跨对称 NAT 空闲重连时短暂走 DERP 中转的情况。

### 5.3 传文件与纯文字办公互补
- **高速传文件**：多台设备在同一 Tailscale 内网，可直接使用 Taildrop（`tailscale file cp <文件> <目标主机名>:` / 右键菜单发送）或 SMB 共享（`\\<目标主机Tailscale-IP>`），传输速度接近物理带宽上限。
- **纯文字/双向剪贴板**：若需要极低带宽纯文本办公，也可按需结合 Windows 原生远程桌面（RDP）走 Tailscale 作为补充。

---

## 6. 常见问题排查

### Q1：连接后黑屏
1. 先按一下 **空格 / 回车** 看是否是被控端锁屏息屏。
2. 检查被控端 `C:\Program Files\Apollo\config\sunshine.conf` 是否包含：
   ```ini
   dd_configuration_option = ensure_only_display
   headless_mode = enabled
   ```
3. 检查被控端设备管理器「显示适配器」中 `SudoMaker Virtual Display Adapter` 是否处于正常启用状态；若丢失，以管理员身份进入 `C:\Program Files\Apollo\drivers\sudovda` 执行 `nefconc.exe` 补装并重启 `ApolloService`。

### Q2：画面突然变卡或延迟升高（鼠标发滞）
1. 在 Moonlight 中按 **左 `Ctrl + Alt + Shift + S`** 查看「网络延迟」：
   - 若网络延迟在 **5~15ms** 内但画面卡顿：适当调低串流码率（例如家庭宽带上行受限时控制在 20~35 Mbps）。
   - 若网络延迟跳到 **200~350ms**：说明 Tailscale 暂时落入了 DERP 中转。在命令行执行 `tailscale ping -c 5 <目标主机名>` 检查是否已切回直连，并确认代理工具（如 Clash Verge）未覆盖 `profiles\Script.js` 中的 Tailscale 绕行规则。

### Q3：连入后无法点击或打字
- 打开被控端 Apollo 后台 → **「PIN」** → 编辑对应客户端，确认已勾选 **Input（鼠标/键盘）** 与 **Action（启动）** 权限并保存。

### Q4：找不到退出按钮或 `Alt+Tab` 切不出来
- 确认 Moonlight 设置中显示模式为 **窗口化**、**捕获系统快捷键** 设为 **关闭**；全屏时随时可用 **左 `Ctrl + Alt + Shift + X`** 切回窗口，或 **左 `Ctrl + Alt + Shift + Q`** 直接退出。
