# PrismDesk for iPhone

iPhone 是控制端，Windows 电脑需要运行 PrismDesk 和 PrismDeskService。0.2.0 支持 iOS 17 及以上，可在 App 中登录 Tailscale，也能直接连接局域网电脑。手机无需另装 Tailscale 或 Moonlight。内置网络仅供 PrismDesk 使用，不会接管系统 VPN，也不会给 AltStore 续签。

## 从外网连接

1. 在电脑的 PrismDesk 中启用组网并登录 Tailscale。保持电脑开机、联网并允许被控。
2. 手机打开 PrismDesk，点「远程组网 → 登录 Tailscale」。在授权页面登录相同网络，按提示批准名为 prismdesk-iphone 的新设备。请勿分享登录链接。需要管理员批准的网络会显示等待状态。
3. 在设备列表中选择运行 PrismDesk 的电脑。若电脑开启同账号免 PIN 配对，首次连接会尝试自动配对。其他情况需在电脑端输入手机显示的 PIN，建议出门前先验证一次。
4. 下拉可刷新设备。点击「Tailscale 已连接」可退出账号。手机保存的配对证书与账号登录分开管理。移除电脑记录后，仍需在被控端撤销授权。

当前只支持官方 Tailscale 网络中的 IPv4 节点和默认串流端口。手机同时连接一台电脑，切换到后台后可能断开。不要把 100.x 地址当成公网地址，组网只会连接当前账号设备列表中可见的节点。

## 用 Windows 安装到自己的 iPhone

1. 从 [iPhone 构建记录](https://github.com/LionKo/PrismDesk/actions/workflows/iphone.yml?query=branch%3Aios%2Fprismdesk) 选择成功的构建，在 Artifacts 下载 PrismDesk-iPhone。下载需要登录 GitHub。解压后得到未签名的 `PrismDesk.ipa` 和校验文件。这个包无法直接点击安装。
2. 按 [AltStore Classic 的 Windows 指南](https://faq.altstore.io/altstore-classic/how-to-install-altstore-windows) 安装 Apple 官网版 iTunes、iCloud 和 AltServer。用数据线连接已解锁的 iPhone，在手机上选择信任。在 iTunes 中开启 Wi-Fi 同步并应用。
3. 启动 AltServer，从系统托盘选择 Install AltStore，再选择自己的手机。在本机完成 Apple 账号验证。不要把密码、验证码或证书发给他人或写入仓库。
4. 按系统提示在「设置 → 通用 → VPN 与设备管理」信任自己的开发者身份。在「设置 → 隐私与安全性」开启开发者模式，重启并确认。
5. 把 IPA 保存到手机的「文件」中，例如通过 iCloud 云盘。保持 AltServer 运行并连接手机，打开 AltStore Classic，在 My Apps 点 + 选取 IPA。免费签名有效期为 7 天。到期前让手机和电脑连到同一网络，打开 My Apps 点 Refresh All，或连接 USB 续签。详见 [AltStore 续签说明](https://faq.altstore.io/altstore-classic/your-altstore)。

## 第一次连接

- 在电脑上用 `ipconfig` 查看正在使用的网卡的 IPv4 地址。手机连同一路由器的 Wi-Fi，点「添加电脑」输入该地址，允许本地网络访问。仅向你信任的主机发起配对。
- 把手机显示的四位 PIN 输入电脑的 PrismDesk 配对窗口。成功后会自动进入桌面。若电脑重装或更换证书，请先核对电脑身份，再左滑移除旧记录，重新配对。移除手机记录不会撤销电脑上的授权。
- 默认使用 720p 30 帧。可在首页切换到 1080p 或 1440p 60 帧。实际效果取决于电脑编码能力、显示器和网络。
- 默认直接触控，三指轻点切换键盘。从左侧边缘右滑可断开。顶部菜单可切换电脑黑屏防窥或断开连接。电脑端必须支持虚拟屏。未确认黑屏成功前，请按电脑仍显示画面处理。
- 顶部菜单还能切换已有显示器、控制电脑静音、查看连接详情、锁定电脑或发送 Ctrl+Alt+Del。文字剪贴板需要手动发送或读取，只传输 256 KB 以内的纯文本。手机端不会在后台自动读取剪贴板。

## 与 Windows 版的功能差异

| 功能 | iPhone 0.2.0 范围 |
| --- | --- |
| 组网 | 内置 tsnet、设备列表和自动选路。尚无 Headscale 自定义登录、整机 VPN 或其他 App 的网络代理 |
| 画面和输入 | H.264、支持时启用 HEVC、最高预设 1440p60、直接触控和触控板。未提供桌面端的全部高帧率和输入法设置 |
| 显示与隐私 | 现有屏幕切换、黑屏防窥和电脑静音。未提供虚拟屏增删、物理键鼠拦截或断连锁屏设置 |
| 传输 | 手动纯文本剪贴板。尚无图片、富文本、文件传送及 Taildrop |
| 管理 | 远程锁屏和 Ctrl+Alt+Del。尚无关机、重启或手机被控模式 |

## 构建和验证

使用 Intel 或 Apple Silicon Mac、Xcode 26.3、26.6 或 27.1 和 [core-net/go.mod](../core-net/go.mod) 指定的 Go 工具链。在仓库根目录运行 `bash ios/build.sh`，然后运行 `bash ios/smoke.sh`。GitHub Actions 在 ios/prismdesk 分支执行相同步骤，产物位于 `target/iphone`。打包不使用 Apple 账号、签名证书或描述文件。模拟器测试安装 App、启动内置组网、验证登录链接并保存首页截图。不会登录个人账号。仍需真机验证账号授权、配对、画面、声音、触控和断开后的显示器恢复。

[network.sh](network.sh) 将 [Go 网络引擎](../core-net/mobile.go) 编译成静态库，与 Windows 版共用 [TCP 和 UDP 转发器](../core-net/relay.go)。仅在连接期间监听本机回环地址的六个端口。在 core-net 目录执行 `go test -mod=readonly -tags ts_omit_logtail relay.go mobile.go mobile_test.go` 可独立验证设备筛选、授权地址和端口转发。

[PDHome.m](PDHome.m) 和 [PDStream.m](PDStream.m) 实现 PrismDesk 的主页、连接流程和串流菜单。[prepare.py](prepare.py) 在一次性的上游检出目录内接入这些源文件，替换原有首页、设置和导航。配对、音视频、输入及钥匙串组件来自 [Moonlight iOS](https://github.com/moonlight-stream/moonlight-ios)，版本固定在 [upstream.txt](upstream.txt)。上游脚本校验预编译依赖的 SHA-256。许可和来源见 [NOTICE.txt](NOTICE.txt) 及 [GPL v3](../LICENSE)。
