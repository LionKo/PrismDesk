# Changelog

本文件记录 **PrismDesk** 的主要版本演进与重要架构变更。版本号遵循语义化版本规范（Semantic Versioning）。

---

## [v0.1.31] — 2026-12-25

### 修复独占虚拟屏解锁后拓扑漂移与多屏状态同步

- **独占虚拟屏拓扑漂移自愈（防物理屏回弹与主屏偏移）**：被控端在独占虚拟屏模式（防窥黑屏）下持续检测并自愈 Windows / 显卡驱动在解锁后意外重新唤醒物理显示器或将虚拟主屏推离 `(0, 0)` 原点的拓扑漂移；检测到漂移后自动裁剪意外物理路径、将虚拟主屏（含用户手动新增的虚拟扩展屏相对位置）还原至 `(0, 0)` 主屏，虚拟屏被系统停用时自动重建，并内置 `2s` 冷却与 `60s` 最多 `5` 次（持续稳定 `30s` 自动清零）的防震荡限流保护；仅在虚拟屏采集模式下生效，不影响用户主动切回物理屏。
- **防止 GDI 名称复用误采物理屏**：DXGI 指定目标输出采集在启用虚拟屏偏好时，额外校验输出必须为虚拟显示器，避免 Windows 复用 `\\.\DISPLAYx` 名称时误采集到物理显示器。
- **控制端远端显示器列表自动同步**：串流会话在保留连接后 `250ms` / `1s` 快速首查的基础上，改为每 `5s` 轻量增量同步 `/prismdesk/displays`（仅快照变化时刷新标题栏多屏切换列表，窗口关闭或旧版宿主返回 HTTP 404 时立即停止轮询）。

---

## [v0.1.30] — 2026-12-25

### 修复未锁屏熄屏后首次远程黑屏触发重连

- **全场景首帧显示唤醒（覆盖未锁屏熄屏、锁屏与屏保）**：被控端在配对控制端连入且首帧未及时到达时，不再仅限已锁屏状态才唤醒；对于未锁屏但已因电源空闲熄屏（`VIDEOIDLE`）的活跃桌面，以及 `Winlogon` 登录桌面和屏保桌面，均在约 `350ms` 内通过轻量 `1px` 相对鼠标事件（`InputHid`）或安全关闭屏保自动点亮显示并立即出帧，避免黑屏等待 12 秒后才断连重连。
- **静态桌面二次重绘兜底与唤醒防空耗**：采集器尚未就绪前不再提前消耗唤醒机会；若首次微移后桌面仍因完全静态未触发 DWM 合成，在约 `1.8s` 后执行一次有界桌面重绘与 `1px` 回移兜底，首帧到达后立即永久停用；独占虚拟屏模式继续严格校验防窥隔离，并同步支持非独占物理屏采集模式的熄屏唤醒。

---

## [v0.1.29] — 2026-12-19

### 串流连接过渡动画与标题栏按钮悬停说明

- **连接过程过渡动画与首帧平滑淡出（消除连接黑屏）**：串流窗口在握手与等待首帧期间不再因 DXGI SwapChain 覆盖 GDI 而呈现纯黑屏；改为在 DXGI 画面上方叠加独立抗锯齿分层连接卡片，展示旋转光环、PrismDesk 晶体徽标与流光进度条，并实时同步 RTSP 协商、硬件解码器初始化、通道建立与等待首帧等阶段文案；首帧画面到达后在约 `260ms` 内平滑淡出并自动销毁覆盖层与定时器，串流期间零额外开销。
- **窗口化标题栏与全屏 HUD 悬停说明气泡**：为串流窗口自定义标题栏右上角及左侧全部图标按钮（隐私防窥、真全屏、更多操作、断开连接、最小化/最大化/关闭、显示器切换与新增虚拟屏）及全屏悬浮条补齐自适应浅/深色主题的 Fluent 悬停气泡提示；悬停 `240ms` 后显示清晰中文说明与快捷键，相邻按钮间滑动即时切换并自动防屏幕边缘裁切，其中断开按钮明确提示「仅退出串流，不关闭远端电脑」，避免误操作顾虑。

---

## [v0.1.28] — 2026-12-17

### 串流窗口一体化 Fluent 标题栏、内嵌切屏与默认窗口化全屏

- **一体化 Fluent 自定义标题栏（窗口化零浮窗遮挡）**：采用 `WM_NCCALCSIZE` + 顶置贴合抗锯齿矢量渲染方案，在串流窗口顶部 38px 标题栏内原生集成 PrismDesk 品牌图标、精简主机名、内嵌多显示器切换标签与 `+` 新增虚拟扩展屏按钮，右侧集成实时延迟、防窥、真全屏、更多菜单、断开及原生最小化/最大化/关闭按钮；空白区完整支持 Win11 拖拽、Aero Snap 贴边分屏与双击最大化还原，且彻底消除窗口化模式下黑色悬浮条遮挡远端应用顶栏的问题。
- **默认打开即「窗口化全屏」**：所有画质预设默认切换为窗口化全屏（启动即以 `SW_SHOWMAXIMIZED` 铺满桌面工作区并保留本地任务栏），点击标题栏全屏按钮或按 `Ctrl+Alt+Shift+X` 可无缝切至无边框真全屏并返回。
- **真全屏浅/深双色毛玻璃无边框 HUD**：真全屏模式下的顶部悬浮控制条去除多余边框与厚重黑底，升级为跟随主题的半透明毛玻璃紧凑矢量图标胶囊与纤细顶边把手，自动收起不挡画面。
- **真实应用图标与明暗主题实时联动**：串流窗口自动提取并挂载 `PrismDesk.exe` 真实图标，告别系统空白默认图标；主界面切换浅色/深色主题时实时同步刷新当前打开串流窗口的标题栏、DWM 边框与全屏 HUD 配色。

---

## [v0.1.27] — 2026-12-17

### UU 远程风格 Fluent Mica 主界面重构与远端壁纸封面同步

- **Fluent Mica 双层无边界窗口与紧凑尺寸**：重构通顶浅灰 Mica 标题栏与右侧左上圆角纯白画布，右上角精简为刷新、主题、组网账号与窗口控制图标；默认窗口尺寸收紧为 `960×660`（最小 `820×560`），观感更轻盈紧凑。
- **左侧极简树形导航与隐藏本机开关**：侧边栏改为可折叠「我的设备」无边框树形列表（柔灰选中态、左侧细蓝指示条与彩色系统小方标），去除搜索框常驻干扰与延迟文字；「本机被控」收拢为普通轻量入口，不再在首页放置显眼开关，底部仅留「设置」。
- **单设备一体封面卡与横条操作栏**：标题行精简为 `[在线] 设备名 ⋮`，整张桌面封面可直接点击触发「进入桌面 →」（悬停轻缩放与箭头位移），紧贴封面下方融合五格横条操作栏（画质预设、高级画质、实时延迟测速、远程电源与快捷键）。
- **远端真实桌面/锁屏壁纸封面（mTLS + WIC）**：被控端新增 `GET /prismdesk/wallpaper` 鉴权接口，优先读取活动用户实时桌面壁纸（支持 `LocalSystem` 服务会话定位），回退 Windows 聚焦锁屏图与默认壁纸，通过原生 Windows WIC 压缩为 `≤960×540` JPEG 并启用文件指纹与 `ETag` 缓存；控制端异步拉取并持久化缓存，老版本宿主或离线时平滑回退丝绸光影默认封面。

> 建议控制端与被控端均升级至 v0.1.27，以在首页直接预览被控端真实桌面/锁屏壁纸。

---

## [v0.1.26] — 2026-12-17

### 首页极简主从架构重塑（参考 UU 远程交互）

- **左侧设备列表 + 右侧单设备主舞台**：侧边栏在「设备」Tab 下直接内嵌可搜索的单行设备列表（在线主机与离线/不支持设备以细分割线区分），点击任一设备右侧聚焦展示单台主机，去掉多设备卡片阵列与冗余参数卡。
- **单设备视觉舞台与居中主操作**：右侧主舞台以大画幅桌面视觉区为核心，悬浮呈现系统标识、可点击测速的实时延迟/串流指标，以及居中的「进入桌面」与画质预设快捷切换；顶部精简保留设备名与「画质 / 电源 / 更多」按钮。
- **信息极简化与去冗余**：全面移除界面上非必要的解释性文案、本机与远端 IP 地址展示及装饰性状态标签；「本机被控」开关以轻量胶囊融入无边框顶栏，侧边栏底部仅保留「本机」「设置」与账号/组网入口。

---

## [v0.1.25] — 2026-12-17

### 桌面端界面美学与串流悬浮 HUD 全面重构

- **Windows 11 原生无边框一体化窗口**：主窗口采用自定义可拖拽一体化标题栏与原生 Win11 圆角（`DWMWA_WINDOW_CORNER_PREFERENCE`），浅/深色主题切换时自动同步系统边框色调；活跃串流会话在顶栏呈现紧凑实时状态胶囊。
- **统一设计系统与流畅微交互**：重构浅/深双主题表面层级（暗色升级为曜石底与微高光卡片表面），优化 `Segoe UI Variable` / `Cascadia Mono` 字体排版，并为视图切换、抽屉、弹窗、下拉菜单与 Toast 统一补充平滑入场过渡动效。
- **核心视图与设备卡片重塑**：侧边栏融入通顶拖拽区并改用分段式浅/深主题开关；远程设备卡片去除冗余渐变底色与色块图标，改为层次清晰、留白克制的现代桌面设备卡，全量页面与弹层视觉风格保持高度一致。
- **串流窗口抗锯齿半透明玻璃 HUD**：顶部悬浮控制条由传统 Win32 GDI 锯齿裁剪升级为 `WS_EX_LAYERED` + `UpdateLayeredWindow` 32-bit Per-Pixel Alpha 分层合成与 SDF 亚像素抗锯齿绘制，具备半透明磨砂暗夜玻璃质感、1px 玻璃高光描边、柔和发光延迟指示点与极简交互按钮。
- **串流窗口暗色外壳与连接画面升级**：串流主窗口启用 Win11 暗色标题栏（`#0B0D12`）与原生圆角，首帧到达前的等待画面升级为双缓冲居中卡片式加载态。

---

## [v0.1.24] — 2026-12-16

### 画质、弱网流畅度、音频与办公交互全面升级

- **HDR / Win11 ACM 自动归一化（零额外 Pass）**：被控端 DXGI 采集支持 `FP16` 桌面并自动读取系统 SDR 内容亮度，将白电平归一化与 `linear→sRGB` 直接融合进现有 D3D11 NV12 HLSL 着色器，解决开启 Windows HDR 后远控画面过曝或发灰问题。
- **采集、编码与独占虚拟屏稳定性加固**：
  - 独占虚拟屏切入前持久化恢复哨兵，宿主异常断电或崩溃重启后若物理屏仍关闭则自动安全恢复（不覆写用户已手动恢复的拓扑）。
  - 新增 DXGI 10 秒/3 次熔断回退通用 GDI 采集与 15 秒自动探活恢复；硬件 MFT 连续编码失败时秒级拉黑故障编码器并自动切换候选。
  - 串流期间持有防休眠锁（`WakeLock`），Windows 服务接入 `PRESHUTDOWN` 并在停止工作进程前预留优雅退出窗口。
- **弱网双闭环 QoS 与静态画面渐进清晰化**：
  - 依托 ENet 实时 RTT 与 20 样本抗膨胀基线追踪排队延迟增量，提前抑制 Bufferbloat 抖动，静止桌面不再空拉码率，极端拥塞时按“码率优先于降帧”策略平滑降帧并在恢复期防锯齿震荡。
  - 桌面转静态后以 `≤30fps` 有界补编快速收敛清晰文字，随后转入 1.5 秒超低频保活，降低空闲功耗与中继流量。
- **音频质量与无感设备热切换**：
  - 被控端升级为跨包连续相位重采样器（消除 44.1kHz 等声卡边界杂音）与 3~8 声道标准混音下混（保留 5.1/7.1 中置人声）。
  - 控制端主动探测系统默认输出设备变更并采用 Make-before-break 无感热切换，叠加 5ms 线性交叉淡化消除切换/丢包边界爆音。
- **办公交互、零配置局域网直连与更新安全加固**：
  - 双向剪贴板新增 `HTML / RTF / PNG` 富格式支持与私有防回环标记，控制端改用 Win32 `WM_CLIPBOARDUPDATE` 事件驱动唤醒；文件复制支持文件夹安全递归展开、保留最近 4 份历史列表防下载中断，并新增分块范围读取接口。
  - 宿主新增局域网 UDP `47988` 自动发现应答器，控制端自动匹配同证书指纹的局域网主机（经 mTLS 复核后零手输自动升级局域网直连），并内置 Wake-on-LAN 唤醒能力。
  - 硬件光标支持零像素哈希 ID 引用（高频切光标零像素重传）；新增 UTF-16 代理对重组（支持 Emoji 面板）、失焦 `Alt` 菜单中和与宿主卡键超时清理；非服务 UAC 提权更新增加重解析点拦截与隔离只读 ACL 暂存防 TOCTOU / DLL 劫持。

> 建议控制端与被控端均升级至 v0.1.24 以完整启用 HDR 归一化、富格式剪贴板、零像素光标引用与局域网自动直连。

---

## [v0.1.23] — 2026-12-15

### 根治远控文字炫彩与彩边问题

- 被控端 GPU 零拷贝采集转换改用跨显卡确定性 D3D11 HLSL 着色器替代 `ID3D11VideoProcessor`（保留老驱动自动回退），采用中心对齐的 4×2 抗混叠色度滤波，消除 AMD 等显卡驱动 1×1 点采样造成的 ClearType 细笔画混叠（整字发橙/发蓝）和半像素色度偏移，对 AMD / NVIDIA / Intel 显卡均生效。
- 被控端 CPU 回退路径同步升级为 4×2 抗混叠色度滤波，保持与 GPU 路径一致的文字清晰度。
- 控制端渲染着色器补强 2px 宽笔画及白底外溢的微弱残留彩边抑制，同时完整保留彩色文字与图标色彩。

> 建议被控端与控制端均升级至 v0.1.23（核心色度采样修复位于被控端宿主）。

---

## [v0.1.22] — 2026-12-15

### 清理常驻状态圆点与优化 Tailscale 设备名显示

- 侧边栏「本机被控」移除常驻绿点，仅在有待审批配对请求时显示数字徽章；「设置」与「诊断」标签移除常驻警告黄点，仅在出现真正异常或发现新版本时提示。
- 环境体检检测到 Clash / Mihomo 运行但未发生 Fake-IP 污染或路由劫持时，调整为普通信息提示，不再触发误报警告。
- 远程设备列表优先显示在 Tailscale 控制台修改后的设备名称，并将内置网络引擎默认主机名前缀由 `prismdesk-` 缩短为 `pd-`（同步兼容反向远控防护校验）。

---

## [v0.1.21] — 2026-12-15

### 减少远控画面中的文字彩边

- 控制端在显示远程桌面时，会减弱细笔画两侧相反的红蓝色偏，保留笔画亮度，并尽量避免影响彩色文字和图标。
- 该处理在 D3D11 自定义着色器中自动生效，关闭锐化时也可使用。只需更新控制端，无需更改被控电脑的 ClearType 设置。

---

## [v0.1.20] — 2026-12-15

### 远程设备首页更容易操作

- 可远控的电脑优先显示。只有一台时卡片占满一行，多台时按窗口宽度自动分栏。
- 点击设备名称、图标或卡片空白处即可连接或开始配对。复制 IP、测速、调整画质和更多操作仍可单独使用。连接后需明确点击“断开”才能结束会话。
- 离线和暂不支持远控的设备归入“其他设备”，点开可查看原因。搜索、筛选或没有可用电脑时，自动显示相关设备。
- 修复部分 macOS 设备上报 Darwin 时被误判为 Windows 的问题。

---

## [v0.1.19] — 2026-12-14

### 修复内置 Wintun 模式 MagicDNS 超时与独占虚拟屏切换稳定性

- **修复内置虚拟网卡（`prismdesk-net --tun`）MagicDNS 无响应导致的域名访问高延迟**：
  - 对齐上游 `tailscaled` 在 OS 级 Wintun 模式下接入 `netstack` 服务地址拦截，正确响应 `100.100.100.100:53` 与 `fd7a:115c:a1e0::53:53` 的 UDP/TCP MagicDNS 查询（包括浏览器访问短主机名时并发发起的 `AAAA` 与 `HTTPS` 记录查询），消除每次解析触发 7~11 秒超时的问题。
  - 保持 `ProcessLocalIPs = false`，正常对端直连与串流数据面继续走原生 Wintun 内核协议栈，无额外转发开销。
- **增强被控端独占虚拟屏与会话切换稳定性**：
  - 将 `SetDisplayConfig` / `ChangeDisplaySettingsExW` 等显示拓扑切换迁移至独立线程并附着当前活动输入桌面（含锁屏与登录桌面），遇到瞬态权限拒绝或屏保阻挡时自动唤醒显示并退避重试，同时补充完整的会话与桌面诊断上下文。
  - 虚拟屏切换失败回滚时同步重置内存状态，按 `adapter_luid` 与 `target_id` 精确匹配虚拟显示目标，并避免服务进程将工作进程误拉起至非交互的 Session 0。

---

## [v0.1.18] — 2026-12-13

### 修复 Windows 锁屏后远程连接黑屏

- 已配对的控制端连上独占虚拟屏后，如果被控电脑仍处于锁屏状态且迟迟没有画面，PrismDesk 会在符合条件时自动移动一次鼠标，幅度为 1 像素。此操作不会点击、按键或解锁电脑。
- 登录界面没有及时刷新时，尝试从同一块虚拟屏获取画面。指定屏幕暂时消失时，等待它恢复，避免误切到其他显示器。
- 保留原有防窥和断开后自动锁屏设置。远程键鼠仍需等当前桌面画面就绪后才能操作。

请在被控电脑上安装本次更新。已安装 v0.1.18 的用户无需重复安装。

## [v0.1.17] — 2026-12-13

### 锁屏首帧测试
- 在登录桌面请求重绘。指定虚拟屏迟迟没有首帧时，尝试从同一显示设备读取画面，拒绝纯黑和桌面切换期间的结果。正常出帧后继续使用 DXGI。
- 指定显示器暂时消失时等待其恢复，避免在重建采集时误选其他屏幕。

## [v0.1.16] — 2026-12-12

### 锁屏后画面停滞恢复
- 被控端约 4 秒没有有效视频输出或关键帧请求持续未满足时，重新打开采集和编码器。连续约 8 秒仍未恢复时，在确认只有一块受管虚拟屏处于活动状态后，强制重新应用该屏的显示配置。此步骤保留虚拟屏，不切回实体屏。
- 连续约 12 秒仍未恢复时，通过已配对的控制通道通知本次连接。控制端正常断开，被控端按原有断开策略恢复显示和执行自动锁屏，再重启串流监听。控制端最多等待 30 秒，核对原主机证书和配对状态后发起一次自动重连。等待期间可取消。
- 两端均升级后才能使用第三级恢复。主动断开、普通网络中断不会触发视频恢复重连。若画面内容为黑色但仍有有效视频帧，或控制通道已断开，此机制可能无法识别。

## [v0.1.15] — 2026-12-12

### 远程画面与操作
- 改善 Windows 管理员确认、锁屏和解锁时的画面恢复。切换桌面时清理旧帧，核验输入桌面，避免将失败的点击重复发送到另一桌面。
- 修复短时间连续请求关键帧时可能漏掉最后一次请求的问题。丢帧后仍收不到关键帧时，控制端会再次请求。被控端约 4 秒没有有效视频输出或关键帧请求持续未得到满足时，会重建采集和编码器。
- 安装前提示远程连接将中断。收到远端签名更新通知后，控制端最多等待 2 分钟，仅在原配对主机的新版本上线后尝试恢复连接。可以取消等待，手动断开不会触发重连。

### 更新说明
- 新增 PrismDesk 专用的 RSA 签名文件。标准安装的 Windows 服务会独立验证安装包签名和版本，仅接受更新的官方稳定版。验证失败会停止服务安装。该签名与 Windows Authenticode 不同，系统仍可能显示未知发布者。
- **从 v0.1.14 或更早版本升级到本版仍需管理员确认，安装后请手动重连。** 两端都安装 v0.1.15 后，后续带签名的正式更新才支持服务安装和升级后重连。使用安装向导或仅控制端模式时仍可能需要本机确认。

---

## [v0.1.14] — 2026-12-12

### 连接稳定性
- 内置网络引擎启动较慢时会多等一会儿。持续无响应或意外退出时，服务会尝试恢复。开机时串流端口暂时被占用，也会在后台重试。
- 客户端空闲时定期探测最近使用的在线配对设备。连接前优先尝试直连，最长探测 8 秒。直连不可用时仍保留公共 DERP 中继。
- 同一台电脑已通过局域网和 Tailscale 配对时，优先尝试手动添加的同网段局域网地址，并核验主机证书。遇到可恢复的握手故障会自动重试一次。

### 流畅度与画质
- 会话栏显示当前探测到的线路。修正系统版 Tailscale 测速在已转为直连后仍显示中继的问题。
- 使用公共 DERP 时，视频目标码率暂时限制在 12 Mbps 以内，原设置更低时沿用低值。恢复直连后逐步回升，保留分辨率、帧率和画质预设。
- 减少偶发且已纠正的丢包引起的降码率，改善桌面切换后画面采集的恢复。

建议控制端和被控端均升级至 v0.1.14，以启用串流期间的线路联动调码率。安装包未进行代码签名。

---

## [v0.1.13] — 2026-12-09

### 新增与防护
- **反向远控与多跳回环防死锁保护 (`core-host`, `core-client`, `src-tauri`, `src/App.tsx`, `DevicesView`, `DeviceCard`, `HostView`)**：
  - 全链路拦截自连、反向远控（A→B 且 B→A）与多跳回环（A→B→C→A）：主控端发起连接前登记活跃传出会话并传播 `prismdesk_origin_hosts` 链路，被控端按归一化主机名、IP 与链路来源校验并在冲突时返回 HTTP 409，彻底避免双端独占虚拟屏导致黑屏死锁。
  - 设备列表与高级画质抽屉实时标识当前正在远控本机的主控端并禁用反向连接入口。
- **本地一键高速发版脚本与云端防重复覆盖 (`scripts/release-local.ps1`, `.github/workflows/release.yml`, `package.json`)**：
  - 新增 `scripts/release-local.ps1`（及 `npm run release:local`），复用本地便携工具链与 Cargo 增量缓存完成单图编译、NSIS 单文件打包（自动携带本地 WHQL 虚拟声卡驱动）并通过 `gh` 原子发布 GitHub Release；云端 Release 工作流自动检测已发布版本并跳过重复构建。

### 修复
- **修复「原画 1:1」多屏及托盘常驻场景误判 1080p 与画面拉伸发糊 (`core-client/src/window.rs`, `session.rs`, `src-tauri/src/native_client.rs`, `tray.rs`, `src/App.tsx`, `AdvancedSettingsDrawer.tsx`, `lib/tauri.ts`)**：
  - 显示器探测改为通过 `MonitorFromWindow` + `MONITORINFOEXW` + `EnumDisplaySettingsW(szDevice)` + `GetDpiForMonitor` 读取 PrismDesk 主窗口当前所在显示器的真实物理分辨率、刷新率与 DPI，并让串流窗口直接落在同一块屏幕上实现多屏真 1:1 点对点显示。
  - 连接阶段在 `match_local_display = true` 时强制实时重探显示器信息，自动修正启动期陈旧快照导致的分辨率、帧率及默认码率偏差，同时保留用户手动自定义的码率与帧率。
  - 新增 `prismdesk://display-profile-changed` 跨屏/缩放变更事件，并在全局刷新、窗口聚焦、托盘唤醒及打开画质抽屉时实时同步本机显示器信息与画质预设。

---

## [v0.1.12] — 2026-12-09

### 界面精简与美学升级
- **导航结构与整体视觉体系升级 (`Sidebar`, `App`, `globals.css`, `tailwind.config.ts`, `tauri.conf.json`)**：
  - 将主导航精简为 3 项核心入口，并将「网络体检」合并收口至「设置 → 诊断」折叠面板。
  - 重构浅/深双色表面体系（同步窗口初始底色至 `#F7F8FA`），去除多层套娃边框与重背景噪声，统一分组标题与快捷键键帽视觉规范。
- **核心视图聚焦与渐进式披露 (`DevicesView`, `DeviceCard`, `HostView`, `SettingsView`, `DiagnosticsView`)**：
  - **远程设备**：精简设备卡片冗余状态药丸，对不支持串流的设备自动隐藏预设下拉菜单，主操作层次更直观。
  - **本机被控**：将隐私保护 4 项核心开关改为按需展开子配置，移除冗余文档说明块，信息密度更克制。
  - **设置与诊断**：移除只读画质预设展示卡，将浅/深色外观切换与「网络体检 / 诊断」折叠区整合为统一设置流。
- **弹窗与抽屉全面减负 (`AdvancedSettingsDrawer`, `NetworkAuthModal`, `PairingModal`, `IncomingPairModal`, `RemotePowerModal`, `ShortcutModal`, `UpdateModal`)**：
  - 高级画质抽屉采用单表面布局并将低频参数折叠收纳；网络登录弹窗重构为 4 段 Tab 切换并移除科普横幅。
  - 精简配对、远端电源、快捷键与更新检查弹窗中的冗长说明文本，聚焦关键状态与直接操作。

---

## [v0.1.11] — 2026-12-09

### 新增与优化
- **智能独占虚拟屏默认策略与按需新增/移除虚拟扩展屏 (`core-host/src/vda.rs`, `nvhttp.rs`, `core-client/src/gamestream.rs`, `hud.rs`, `window.rs`, `session.rs`)**：
  - 远控连接默认启用**智能独占虚拟屏**（开启「自动匹配控制端分辨率」与无头兼容模式时），自动按控制端分辨率与刷新率创建唯一 1 块独占虚拟主屏并暂时挂起物理显示器：被控端所有窗口自动汇聚至该主屏，彻底避免空虚拟屏割裂与 DP 显示器休眠掉线影响，且远控期间物理屏全程黑屏防窥，断开远控后自动卸载所有虚拟屏并恢复物理显示器布局。
  - 若主动关闭独占策略，在存在物理屏时不再静默追加多余扩展虚拟屏，仅在显式请求虚拟屏或无头（0 物理屏）时挂载虚拟屏。
  - `ActiveSudoVdaSession` 升级支持主虚拟屏 + 最多 3 块可独立移除的扩展虚拟屏；`/prismdesk/displays` 新增 `action=add_virtual` / `action=remove_virtual` mTLS 指令，顶部状态栏菜单支持一键 **`+ 新增虚拟扩展屏`** 与 **`移除虚拟扩展屏`**。
- **顶部状态栏防窥文案优化 (`core-client/src/hud.rs`)**：
  - 将状态栏防窥开关文案优化为更直观的 **`防窥中`** / **`未防窥`**（切换提示 **`防窥开`** / **`防窥关`**），远控期间可随时一键在物理屏黑屏防窥与真实屏幕同步可见之间切换。

### 修复
- **修复升级/启动后「网络体检」残留红色异常误报 (`src-tauri/src/diagnostics.rs`, `src/App.tsx`)**：
  - 内嵌 Wintun / Tailscale 处于 `Starting` / `NoState` 启动握手期时判为 `Info`（初始化中）而非 `Error`；网络状态转为在线就绪或切入「网络体检」页时自动复检，彻底消除升级重启后的陈旧红点。

---

## [v0.1.10] — 2026-12-09

### 修复
- **修复无边框全屏及全屏切换后顶部悬浮状态栏（HUD）不可见的问题 (`core-client/src/window.rs`)**：
  - 移除 `toggle_borderless_fullscreen` 中 `SetWindowPos` 的 `SWP_NOOWNERZORDER` 标志，避免主串流窗口在进入或退出无边框全屏时将 owned `WS_POPUP` 状态栏压到窗口背后。
  - 在 `sync_hud_window` 中新增 `is_hud_above_parent` 与 `hud_insert_after_target` Z-order 自愈逻辑：当状态栏落到主窗口下方时自动恢复至主窗口正上方，同时保持非全局置顶（不遮挡其他前台应用）。
  - 调整串流窗口初始化顺序，确保完成 `GWLP_USERDATA` 绑定、全屏布局与前景激活后再显示状态栏，并补充 `Borderless` / `Windowed` 实测 Z-order 回归测试。
- **修复空闲 Tailscale 节点首次远控连接超时与 Disco 预热跳过问题 (`core-net/manager.go`, `core-net/daemon_test.go`, `src-tauri/src/native_client.rs`, `network.rs`, `tailscale.rs`, `models.rs`, `core-client/src/gamestream.rs`, `src/types/prismdesk.ts`)**：
  - 透传 Tailscale 节点 `active` 活跃状态，仅对同时满足 `Direct` 且 `active=true` 的热节点跳过连接前 Disco 预热；针对存在陈旧缓存 `CurAddr` 的空闲节点提前完成 DERP 唤醒与 NAT 打洞，并将 GameStream TCP 连接与多探针 Disco 超时放宽至更稳健的窗口。

---

## [v0.1.9] — 2026-12-09

### 新增
- **UU 远程风格多屏直切栏与虚/实屏直观区分 (`core-host/src/capture.rs`, `nvhttp.rs`, `core-client/src/hud.rs`, `window.rs`, `session.rs`, `input.rs`)**：
  - **精准识别独立显卡托管的虚拟屏与真实显示器型号**：联合 GDI `EnumDisplayDevicesW` 与 CCD `QueryDisplayConfig` 读取真实适配器名、PnP ID 与 EDID 型号（如 `PrismDesk2K`、`DELL U2414H`），彻底修复 SudoVDA 绑定独显渲染时被误判为普通物理屏的问题；`/prismdesk/displays` 按桌面左右空间顺序稳定编号并自动回填当前 `active_output`。
  - **顶部 HUD 一键直切多屏标签**：2~3 块屏时在顶部悬浮条直接平铺可点击切屏标签（如 `物理1` | `虚拟2`），虚拟屏使用青色高亮+圆点、物理屏使用琥珀色高亮+圆点，一眼分辨当前屏幕类型；单屏时直接展示 `虚拟屏` / `物理屏` 状态徽章，折叠拉条同步保留虚/实屏提示点，串流窗口标题栏同步显示当前屏幕型号与分辨率。
  - **显示器详情弹窗、热键与自动刷新**：点击当前激活屏（或 4 屏及以上）弹出完整型号/分辨率/位置菜单与「刷新显示器列表」；新增 **`Ctrl + Alt + Shift + N`** 循环切屏与 **`Ctrl + Alt + Shift + 1~4`** 直达指定屏幕；开关隐私黑屏后自动刷新远端屏幕拓扑。

### 修复与优化
- **三缓冲无撕裂 DXGI 呈现与 D3D11VA 防闪烁加固 (`core-client/src/decoder.rs`, `window.rs`)**：采用三缓冲 Flip-Discard SwapChain、严格配对等待句柄及 D3D11VA 解码纹理独立复制，消除 Windows 11 MPO / VRR 场景下偶发闪烁。
- **WASAPI 音频输出热插拔自动恢复 (`core-client/src/audio.rs`)**：检测 `AUDCLNT_E_DEVICE_INVALIDATED` 后按节流冷却自动重建默认播放设备，切换耳机/扬声器不断音。
- **内嵌网络与安装包升级稳定性加固 (`core-host/src/net_tun.rs`, `src-tauri/src/network.rs`, `updater.rs`, `installer/prismdesk.nsi`)**：强化服务托管 Wintun 隧道、升级时安全停服与锁文件回退及图标自动刷新。

---

## [v0.1.8] — 2026-12-08

### 修复
- **修复内置 Wintun 整机虚拟网卡模式 Windows 路由与 LocalAPI 初始化失败 (`core-net/tun_engine.go`, `core-net/daemon_test.go`)**：
  - 补全 `_ "tailscale.com/wgengine/router/osrouter"` 导入注册 `router.HookNewUserspaceRouter`，彻底解决开启 Wintun 模式或发起 Tailscale 登录时报 `初始化 Windows 路由管理器失败: unsupported OS "windows"` 的问题，并新增 `TestOSRouterHookRegistered` 单元测试防止回归。
  - 修正 Wintun 内嵌 LocalAPI 的内存监听地址为 `memnet.Listen("local-tailscaled.sock:80")`（与 `local.Client` 拨号地址一致），修复创建网卡后查询状态/登录时报 `invalid address` 的问题；`tun_adapter_name` 改回友好网卡名 `PrismDesk`。
- **修复首次未登录前启用整机虚拟网卡模式状态滞留与假成功 (`core-net/main.go`, `src-tauri/src/network.rs`)**：
  - 修复 `prismdesk-net.exe --tun --autostart` 在尚无历史 `tailscaled.state` 时未立即初始化 Wintun 引擎的问题；委托 `PrismDeskService` 启用 Wintun 后同步调用 `set_tun_mode` 校验，若底层初始化失败则自动回滚并即时展示真实错误。
- **修复系统服务托管 Wintun 模式下 OAuth 登录拉起浏览器失败 (`src-tauri/src/network.rs`)**：
  - 将 Tailscale OAuth 浏览器打开逻辑改由当前用户桌面进程 `PrismDesk.exe` 执行，避免 `LocalSystem` 权限运行的 `prismdesk-net.exe` 无法在用户默认浏览器中打开授权页面。

---

## [v0.1.7] — 2026-12-08

### 重大性能与画质升级（对标超低延迟付费级远控体验）
- **彻底修复最小化 GPU 加速应用（如 Electron/Chromium 类应用 T3code）后出现 5 秒以上高延迟堆积问题**：
  - **控制端独立拉流解码与零堆积追帧 (`core-client/src/session.rs`, `decoder.rs`, `ffi.rs`)**：将视频解码呈现从 UDP 收包线程彻底解耦为独立高优先级 `CAPABILITY_PULL_RENDERER` 线程（`THREAD_PRIORITY_ABOVE_NORMAL` + EcoQoS 退出），引入 `FrameBacklogPolicy` 零堆积追帧策略（排队中间 P 帧仅解码维护参考链、跳过呈现，超限时自动刷新 MFT 并请求 IDR），杜绝任何场景下的多秒 FIFO 延迟滞留。
  - **DXGI 零等待呈现与 MFT 硬解加固 (`core-client/src/decoder.rs`)**：启用 `ALLOW_TEARING` + `FRAME_LATENCY_WAITABLE_OBJECT` + `SetMaximumFrameLatency(1)`、`ICodecAPI` `CODECAPI_AVLowLatencyMode`，修复异步 MFT 超时静默丢帧与 `WM_SIZE` 拖拽锁竞争。
  - **被控端零拷贝 GPU 采集→NV12→硬编管线与防拥塞发送 (`core-host/src/capture.rs`, `encoder.rs`, `stream.rs`, `fec.rs`)**：升级 `IDXGIOutput5::DuplicateOutput1` + D3D11 `ID3D11VideoProcessor` GPU 硬件 BGRA→NV12 色彩转换与缩放 + `IMFDXGIDeviceManager` 零拷贝 MFT 硬编（低延迟 B-frame=0 / 单参考帧 / 长 GOP / 异步队列上限 ≤2），彻底消除同步 CPU 读回与静态桌面光标空转；将 UDP 封包与平滑发包迁出 Tokio 至独立高优先级发送线程，`SO_SNDBUF` 降至 `512 KB`，新增 **Moonlight 兼容 GF(2^8) Reed-Solomon FEC 抗丢包冗余**、250ms IDR 防风暴去抖与基于 `LOSS_STATS` 的自适应码率（ABR）。
  - **Tauri 与内嵌网络热路径去阻塞 (`src-tauri/src/logger.rs`, `host_ipc.rs`, `src/App.tsx`, `core-net/relay.go`)**：日志写入改为独立后台有界缓冲线程（回调线程零磁盘阻塞）；为宿主服务 `sc.exe` 探针引入 45s TTL 缓存并在串流期间自动节流后台轮询；内嵌 UDP 中继缓冲下调至 `512 KB` 并在断连时自动清理本地隧道。
- **清晰度、色彩精度与预设全面升级 (`core-client/src/decoder.rs`, `hud.rs`, `src-tauri/src/native_client.rs`, `src/components/AdvancedSettingsDrawer.tsx`)**：
  - 新增自定义 D3D11 **BT.709 Full (0–255) / Limited (16–235) NV12→BGRA 像素着色器**：1:1 点对点精准采样本机像素、缩放时采用 5-tap Catmull-Rom 双三次插值，并内置 **CAS 文字对比度自适应锐化（0–100%）**；同步升级每显示器 DPI 感知与无锁 `WM_MOUSEMOVE`。
  - 新增本地主屏物理分辨率/刷新率/DPI 自动探测（`get_local_display_profile`）与 6 档预设：**原画 1:1 匹配本机（默认）**、办公极清 2K 60fps、丝滑高刷 2K 120fps、极速电竞 144fps、4K 超清原画 60fps、省流稳连 1080p；高级面板支持自定义分辨率/帧率（60–144Hz）、最高 **150 Mbps** 码率调节、色彩范围与锐化滑块及 DERP 中转高码率预警。
  - **全链路实时性能遥测与 HUD (`Ctrl + Alt + Shift + D`)**：被控端真实写入 `FRAME_HEADER` 采集编码耗时（`hostProcessingLatency`）并暴露 `HostStreamTelemetry`；控制端提供可切换实时性能 HUD 与 `DevicesView` / `DiagnosticsView` 端到端遥测面板（RTT / 宿主采集编码 / 队列 / 解码 / 渲染 / 实时码率 / 丢帧）。

### 新增
- **内嵌 Wintun 整机虚拟网卡模式 (`core-net` + `src-tauri/src/network.rs` + `NetworkAuthModal`)**：支持在未运行官方 Tailscale 服务时通过官方签名 `wintun.dll` 启用内嵌内核态虚拟网卡直通，并自动打包进 NSIS 安装器与 Release 产物。
- **远控桌面交互增强套件（`core-host` + `core-client`）**：
  - **实时远端硬件光标形态同步 (`core-host/src/cursor.rs`, `core-client/src/cursor.rs`)**：DXGI `GetFramePointerShape` 捕获单色 AND/XOR、32-bit 彩色与掩码光标及可见性，经 Keep-Alive mTLS `/prismdesk/cursor` 长轮询推送，客户端按哈希缓存原生 Win32 `HCURSOR` 并在 `WM_SETCURSOR` 零延迟切换（表格列宽拉伸 `↔`、文本 `I`、手型及自定义光标原样还原）。
  - **双向剪贴板同步 (`core-host/src/clipboard.rs`, `core-client/src/clipboard.rs`)**：支持 `CF_UNICODETEXT` 文本与 zlib 压缩 `CF_DIB` 截图图片双向同步（SHA-256 哈希防回环），可在 HUD `···` 菜单随时开关。
  - **中文输入法（IME）兼容与跨屏 DPI 自适应 (`core-client/src/window.rs`, `input.rs`)**：串流窗口默认调用 `ImmAssociateContext(hwnd, 0)` 禁用本机 IME 弹窗冲突并过滤 `VK_PROCESSKEY (0xE5)`，支持在 HUD 菜单一键切换「本地输入法上屏」（`WM_IME_COMPOSITION` + 32 字节 UTF-8 分段经 `LiSendUtf8TextEvent` 直发）；处理 `WM_DPICHANGED` 自动适配跨缩放屏拖动。
  - **多显示器实时热切换与 `Ctrl+Alt+Del`（SAS）**：新增 mTLS `/prismdesk/displays` 与 `/power?action=sas`（`sas.dll!SendSAS`），在 HUD `···` 菜单提供 `切换显示器 ▸` 子菜单与 `发送 Ctrl+Alt+Del`。
  - **双向流式文件传输 (`core-host/src/files.rs`)**：支持文件直接拖放至串流窗口（`WM_DROPFILES`）或经 HUD `发送文件...` 流式上传至远端活动用户桌面 `PrismDesk传输` 目录；支持在远端 `Ctrl+C` 复制文件后经 HUD `接收远端复制的文件` 通过不透明随机 Token 流式下载至本机 `下载\PrismDesk接收`。

### 修复
- **应用内自动更新定时检查修复 (`src/App.tsx`)**：修复启动期自动更新定时器竞态，新增托盘常驻周期性后台检查与窗口唤醒节流复检。
- **黑边鼠标悬停坐标偏移修复 (`core-client/src/window.rs`)**：`WM_MOUSEMOVE` 统一复用 `compute_aspect_fit_rect` 等比视口映射，解决窗口存在黑边时悬停定位与点击定位错位的问题。
- **切窗 / 失焦防卡键与卡拖拽 (`core-client/src/input.rs`, `window.rs`)**：在 `WM_KILLFOCUS`、`WM_CAPTURECHANGED` 与 `WM_CLOSE` 自动向远端补发所有已按下键盘键、修饰键与鼠标键的释放事件。
- **虚拟显示器刷新率校验修复 (`core-host/src/vda.rs`)**：`ensure_gdi_display_mode` 同步校验 `dmDisplayFrequency == refresh_hz`，避免 120/144Hz 模式切换时误判已匹配而停留在 60Hz。

---

## [v0.1.6] — 2026-12-08

### 新增
- **内嵌 Tailscale (`tsnet`) 网络引擎 (`core-net` / `prismdesk-net.exe`)**：
  - 支持免安装系统 Tailscale，直接在 PrismDesk 内完成 OAuth 浏览器登录与设备发现，独立维护状态目录（`%LOCALAPPDATA%\PrismDesk\tsnet-state\`），不安装 Wintun 驱动、不修改操作系统路由表。
  - 通过 ACL 保护的本地命名管道 `\\.\pipe\PrismDeskNetIPC` 提供状态查询、登录/注销、对端测速、客户端出站隧道、被控端入站中继与进程内同账号 WhoIs 校验（`whois_local_port` / `whois_ip`）。
  - 使用 `ts_omit_*` 编译标签裁剪体积，并集成至 CI、Release 工作流、NSIS 安装包与个人部署脚本。
- **多模式网络提供者 (`src-tauri/src/network.rs` + `NetworkAuthModal`)**：
  - 统一支持 **自动选择 (`Auto`)**、**内置 Tailscale (`EmbeddedTsnet`)**、**系统 Tailscale (`SystemTailscale`)**、**自建 Headscale (`Headscale`，支持自定义 ControlURL / AuthKey)** 与 **局域网直连 (`DirectLan`，免账号手动添加局域网主机)**。
- **性能与可行性 PoC (`poc/tsnet-relay/`)**：新增非侵入式 `tsnet` 中继与高码率（25 / 50 / 80 Mbps）UDP 压测工具与基准报告。

---

## [v0.1.5] — 2026-12-08

### 新增
- **版本信息展示与应用内自动更新 (`src-tauri/src/updater.rs` + `UpdateModal`)**：
  - 侧边栏与设置页展示当前版本、构建模式（`release` / `debug`）与安装模式（`installed` / `portable`）。
  - 对接 GitHub Releases（`latest.json` + `SHA256SUMS.txt`）实现应用内更新检查、SHA-256 校验、流式下载进度事件（`prismdesk://update-progress`）与一键触发安装器升级；支持 `PRISMDESK_UPDATE_URL` / `PRISMDESK_UPDATE_REPO` / `PRISMDESK_GITHUB_TOKEN` 覆盖。
- **Release 工作流完善**：自动生成并随 GitHub Release 发布 `latest.json`、`SHA256SUMS.txt` 与单文件 NSIS 安装包。

### 优化
- **极简串流 HUD (`core-client/src/hud.rs`)**：将顶部悬浮药丸精简为实时延迟指示点 + 延迟数值及 4 个核心操作（`全屏/窗口`、`隐私`、`···` 原生菜单、`断开`），减少画面遮挡。

---

## [v0.1.4] — 2026-12-08

### 新增
- **Remote Privacy Suite（远程隐私防窥套件）**：
  - **物理屏黑屏防窥 (`core-host/src/vda.rs`, `privacy.rs`)**：连入时启用独占虚拟屏（`ensure_only_display`），断开/停服务时自动恢复原物理显示器布局，支持严格隐私模式。
  - **虚拟音频黑洞静音 (`core-host/src/audio_privacy.rs` + `core-host/driver-audio/`)**：远控静音被控端物理扬声器的同时保留远端 48 kHz Opus 完整音频；优先复用已有健康虚拟音频设备（Steam Streaming Speakers / VB-Cable / VoiceMeeter），并配套 WHQL 签名驱动安装/卸载脚本与所有权清单（`audio-ownership.json`）。
  - **本地物理键鼠拦截 (`core-host/src/input_guard.rs`)**：基于 `WH_KEYBOARD_LL` / `WH_MOUSE_LL` 拦截被控端本地键鼠输入同时放行远端 `SendInput`（带 `PRISMDESK_INPUT_EXTRA_INFO` 标记），保留物理端 **`Ctrl + Alt + Esc`** 紧急逃生快捷键与不可拦截的 `Ctrl + Alt + Del`。
  - **断连延时自动锁屏**：支持可配置的断连后延时自动锁屏策略（最长 60 秒，可取消），并在服务停止或异常退出时按严格顺序安全清理。
  - **串流期实时切换**：通过 mTLS `/privacy` 端点与客户端快捷键 `Ctrl + Alt + Shift + P` 或 HUD 按钮实现实时一键开关。
- **品牌图标重绘**：全新棱镜风格图标（`src-tauri/icons/`）。

---

## [v0.1.3] — 2026-12-08

### 新增
- **UU / ToDesk 风格界面重构**：引入左侧导航栏（`Sidebar`）与明暗双主题，划分为 **远程设备 (`DevicesView`)**、**本机被控 (`HostView`)**、**网络体检 (`DiagnosticsView`)**、**设置 (`SettingsView`)** 四大视图，并配套 `AdvancedSettingsDrawer` 与独立弹窗体系。
- **顶部自动隐藏悬浮控制条（Auto-Hide HUD）**：连入时展示约 2.5s 后自动收起为顶部居中细拉条（`56×7` 逻辑像素，贴齐 `y = 0`），悬停展开、移开约 1.2s 收起，支持右键菜单固定（`Pinned`）。
- **mTLS 远程电源管理 (`core-host/src/power.rs` + `RemotePowerModal`)**：经已配对客户端 mTLS 证书鉴权调用 `/power` 端点，支持远程锁屏（`lock`）、延时关机（`shutdown`）、延时重启（`reboot`）与取消计划（`cancel_shutdown`），默认保底 5 秒延时以便回包与撤销。

---

## [v0.1.2] — 2026-12-08

### 修复与架构升级
- **Session 0 Supervisor → Session 1 Interactive `SYSTEM` Worker 架构 (`core-host/src/session_broker.rs`)**：
  - 解决 Windows 服务在 Session 0 中无法使用 DXGI 桌面复制、WASAPI Loopback 与 `SendInput` 的系统限制；由 Session 0 监管进程通过 `KILL_ON_JOB_CLOSE` Job Object 在当前活动控制台会话中拉起 `LocalSystem` 权限的 `--worker` 子进程，原生支持锁屏界面（`Winlogon`）与 UAC 弹窗采集和输入。
- **异步硬件 MFT 视频编码器**：优化 `core-host/src/encoder.rs` 硬件编码管线，提升 2K 60/120fps 稳定性。

---

## [v0.1.1] — 2026-12-08

### 新增
- **Tailscale 同账号零 PIN mTLS 自动配对 (`core-host/src/tailscale_whois.rs` + `/prismdesk/autopair`)**：
  - 校验连接来源确为 Tailscale CGNAT/ULA 地址（`100.64.0.0/10` 或 `fd7a:115c:a1e0::/48`）且 `UserID` 与本机一致，严格拒绝 `Tagged` 节点与 `ShareeNode` 共享节点，验证客户端 TLS 证书后自动完成配对写入；非同账号或关闭开关时自动回落标准 4 位 PIN 审批流程。

---

## [v0.1.0] — 2026-12-08

### 初始发布
- **PrismDesk 四合一统一原生架构**：
  - Tauri v2 桌面控制壳（`src-tauri`）+ 原生内嵌串流客户端（`core-client`，静态链接 `moonlight-common-c`，Win32 串流窗口 + D3D11 + Media Foundation D3D11VA 硬解 + 1:1 绝对鼠标）+ 共享静态 `libopus 1.5.2` 音频库（`core-opus`）+ 统一无头宿主服务（`core-host` / `prismdesk-service.exe`，DXGI 采集 + MFT 硬编 + WASAPI Loopback + `\\.\pipe\PrismDeskHostIPC` 本地命名管道控制面 + 集成 SudoVDA 虚拟屏管理）。
  - Windows 单实例防多开与托盘唤醒（`Local\PrismDeskSingleInstanceMutex` + `\\.\pipe\PrismDeskSingleInstanceWake`）、统一配置（`prismdesk.json`）与统一日志中心（`prismdesk.log`）。
  - 只读 Clash / Mihomo 路由与 Fake-IP 体检、零管理员权限便携编译脚本（`scripts/dev-env.ps1`）、一键个人部署脚本与单文件 NSIS 安装器（`installer/`）。
