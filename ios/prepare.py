"""Wire PrismDesk sources into a disposable checkout of moonlight-ios."""
import json
import plistlib
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SDK = Path(sys.argv[1]).resolve()
APP = SDK / "Limelight"
BUNDLE = "io.github.lionko.prismdesk"


def change(path, old, new, count=1):
    text = path.read_text(encoding="utf-8")
    if text.count(old) != count:
        raise ValueError(f"Unexpected upstream source in {path}: {old!r}")
    path.write_text(text.replace(old, new), encoding="utf-8")


def guard_new_sdk(path, start_marker, closing, version):
    text = path.read_text(encoding="utf-8")
    start = text.index(start_marker)
    end = text.index(closing, start) + len(closing)
    change(path, text[start:end],
           f"#if __IPHONE_OS_VERSION_MAX_ALLOWED >= {version}\n{text[start:end]}\n#endif")


def configure():
    actual = subprocess.check_output(["git", "-C", SDK, "rev-parse", "HEAD"], text=True).strip()
    if actual != (HERE / "upstream.txt").read_text().strip():
        raise ValueError("Unexpected upstream commit")
    project = SDK / "Moonlight.xcodeproj/project.pbxproj"
    # The runner's default Xcode.app may be a different version from DEVELOPER_DIR.
    # Loading headers from both toolchains defines SwiftBridging twice.
    change(project, "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/include,",
           '"$(TOOLCHAIN_DIR)/usr/include",', 2)
    for old, new in [("MainFrameViewController", "PDHome"), ("SettingsViewController", "PDStream")]:
        change(project, f"path = {old}.m;", f"path = {new}.m;")
        shutil.copyfile(HERE / f"{new}.m", APP / f"ViewControllers/{new}.m")
    shutil.copyfile(HERE / "PDControllers.h", APP / "ViewControllers/PDControllers.h")
    for name, uid in [("iPad", "FB290E7919B37D81004C83CF"), ("iPhone", "FB290E7B19B38036004C83CF")]:
        change(project, f"{uid} /* {name}.storyboard in Resources */,", "")
    change(project, 'PRODUCT_NAME = "$(TARGET_NAME)";', 'PRODUCT_NAME = PrismDesk;', 4)
    change(project, 'MARKETING_VERSION = 9.0.2;', 'MARKETING_VERSION = 0.2.0;', 4)
    change(project, 'INFOPLIST_FILE = "Limelight/Limelight-Info.plist";',
           'INFOPLIST_FILE = "Limelight/Limelight-Info.plist";\n'
           'OTHER_LDFLAGS = ("$(inherited)", "$(PROJECT_DIR)/pd-$(PLATFORM_NAME).a", '
           '"-framework", "Security", "-framework", "SystemConfiguration", "-framework", '
           '"Network", "-framework", "SafariServices", "-lresolv");', 2)
    change(project, 'com.moonlight-stream.Moonlight', BUNDLE, 4)
    change(APP / "Crypto/KeychainManager.m", "com.moonlight-stream.Moonlight", BUNDLE, 3)
    delegate = APP / "AppDelegate.m"
    change(delegate, '#import "AppDelegate.h"', '#import "AppDelegate.h"\n#import "ViewControllers/PDControllers.h"')
    text = delegate.read_text(encoding="utf-8")
    start = text.index("    // Load the same storyboard")
    end = text.index("    self.window = [[UIWindow alloc]", start)
    delegate.write_text(text[:start] + text[end:], encoding="utf-8")
    change(delegate, "[storyboard instantiateInitialViewController]", "[PDHome navigationRoot]")
    settings = APP / "Database/TemporarySettings.m"
    change(settings, "self.onscreenControls = settings.onscreenControls;", "self.onscreenControls = @(OnScreenControlsLevelOff);")
    change(settings, "self.absoluteTouchMode = settings.absoluteTouchMode;",
           'self.absoluteTouchMode = ![NSUserDefaults.standardUserDefaults boolForKey:@"trackpad"];')
    # PrismDesk parses rikeyid as u32. Preserve the full 32-bit bit pattern.
    http = APP / "Network/HttpManager.m"
    change(http, '@"%d", config.riKeyId', '@"%u", (unsigned int)config.riKeyId')
    change(http, 'Log(LOG_D, @"Making raw request: %@", url);', '')
    # The manual clipboard action only accepts text, never binary DIB or rich bundles.
    change(http, '    _requestData = response.expectedContentLength > 0', '''    if ([dataTask.originalRequest.URL.path isEqual:@"/prismdesk/clipboard"] &&
        [dataTask.originalRequest.HTTPMethod isEqual:@"GET"] &&
        ![[(NSHTTPURLResponse *)response valueForHTTPHeaderField:@"X-Clipboard-Kind"] isEqual:@"text"]) {
        _requestError = [NSError errorWithDomain:NSURLErrorDomain code:NSURLErrorCannotDecodeContentData userInfo:nil];
        completionHandler(NSURLSessionResponseCancel);
        return;
    }
    _requestData = response.expectedContentLength > 0''')
    stream = APP / "ViewControllers/StreamFrameViewController.m"
    change(APP / "Stream/Connection.m", "if ([Utils isActiveNetworkVPN])",
           'if ([rawAddress isEqualToString:@"127.0.0.1"] || [Utils isActiveNetworkVPN])')
    change(stream, "Tip: Swipe from the left edge to disconnect from your PC", "三指轻点打开键盘，左侧边缘右滑断开")
    change(stream, "Starting %@...", "正在连接%@…")
    change(stream, "blocking Moonlight", "blocking PrismDesk", 2)
    change(stream, "[[self revealViewController] setPrimaryViewController:self];", "")
    change(stream, "- (void)updateStatsOverlay {",
           "- (NSString *)pdStats { return [_streamMan getStatsOverlayText]; }\n\n- (void)updateStatsOverlay {")
    manager = APP / "Stream/StreamManager.m"
    change(manager, "stats.networkDroppedFrames / interval,",
           "stats.totalFrames > 0 ? 100.0 * stats.networkDroppedFrames / stats.totalFrames : 0.0,")
    change(manager, "stats.totalFrames / interval,", "interval > 0 ? stats.totalFrames / interval : 0.0,")
    change(manager, "Video stream: %dx%d %.2f FPS (Codec: %@)", "画面  %d×%d  %.2f FPS  (%@)")
    change(manager, "Frames dropped by your network connection:", "网络丢帧")
    change(manager, "Average network latency:", "平均网络延迟")
    # Xcode 26 runners have no foldable device API. Retain the upstream fallbacks.
    for source in ("Input/OnScreenControls.m", "Input/StreamView.m", "ViewControllers/SWRevealViewController.m"):
        guard_new_sdk(APP / source, "    if (@available(iOS 27.1, *))", "\n    }", 270100)
    guard_new_sdk(stream, "- (UIVerticalBarBehavior)preferredVerticalBarBehavior", "\n}", 270100)
    guard_new_sdk(APP / "Stream/VideoDecoderRenderer.m", "    if (@available(iOS 27.0,", "\n    }", 270000)
    path = APP / "Limelight-Info.plist"
    info = plistlib.loads(path.read_bytes())
    for key in ("UIMainStoryboardFile", "UIMainStoryboardFile~ipad", "NSBonjourServices", "LSSupportsGameMode",
                "ITSAppUsesNonExemptEncryption"):
        info.pop(key, None)
    info.update(CFBundleDisplayName="PrismDesk", UIRequiredDeviceCapabilities=["arm64"],
                NSLocalNetworkUsageDescription="PrismDesk 需要连接你指定的电脑，以配对并显示远程桌面。",
                NSAppTransportSecurity={"NSAllowsLocalNetworking": True},
                LSApplicationCategoryType="public.app-category.productivity")
    info["UISupportedInterfaceOrientations"].append("UIInterfaceOrientationPortrait")
    path.write_bytes(plistlib.dumps(info))

    for name, entry in [("AppIcon.appiconset", dict(platform="ios", size="1024x1024")),
                        ("Prism.imageset", dict(scale="1x"))]:
        folder = APP / "Images.xcassets" / name
        folder.mkdir(exist_ok=True)
        for old in folder.glob("*.png"):
            old.unlink()
        manifest = {"images": [dict(entry, filename="Prism.png", idiom="universal")],
                    "info": {"author": "xcode", "version": 1}}
        (folder / "Contents.json").write_text(json.dumps(manifest))


if __name__ == "__main__":
    configure()
