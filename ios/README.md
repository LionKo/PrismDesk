# PrismDesk for iPhone

iPhone 是控制端，Windows 电脑需要运行 PrismDesk 和 PrismDeskService。第一版支持 iOS 16 及以上，提供手动添加电脑、四位 PIN 配对、保存多台电脑、H.264 串流、立体声、两种触控方式和电脑屏幕防窥。手机端无需另装 Moonlight。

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
- 外网需要另行连接同一 Tailscale 网络，再输入电脑的 100.x 地址。首次版本仅接受私有 IPv4 和 100.64.0.0/10 地址，使用默认端口。未内置 Tailscale 登录、文件传输、剪贴板和 Windows 端的全部管理功能。

## 构建和验证

在包含 Xcode 26.6 或 27.1 的 Apple Silicon Mac 上，从仓库根目录运行 `bash ios/build.sh`，然后运行 `bash ios/smoke.sh`。GitHub Actions 在 ios/prismdesk 分支执行相同步骤，产物位于 `target/iphone`。打包不使用 Apple 账号、签名证书或描述文件。模拟器测试会安装 App、启动并检查进程，保存首页截图。仍需真机验证配对、画面、声音、触控和断开后的显示器恢复。

[PDHome.m](PDHome.m) 和 [PDStream.m](PDStream.m) 实现 PrismDesk 的主页、连接流程和串流菜单。[prepare.py](prepare.py) 在一次性的上游检出目录内接入这些源文件，替换原有首页、设置和导航。配对、音视频、输入及钥匙串组件来自 [Moonlight iOS](https://github.com/moonlight-stream/moonlight-ios)，版本固定在 [upstream.txt](upstream.txt)。上游脚本校验预编译依赖的 SHA-256。许可和来源见 [NOTICE.txt](NOTICE.txt) 及 [GPL v3](../LICENSE)。
