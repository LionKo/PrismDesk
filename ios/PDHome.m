// SPDX-License-Identifier: GPL-3.0-only
#import "PDControllers.h"
#import "CryptoManager.h"
#import "IdManager.h"
#import "PairManager.h"
#import "ServerInfoResponse.h"
#import <Limelight.h>
#import <arpa/inet.h>
#import <SafariServices/SafariServices.h>
#import <VideoToolbox/VideoToolbox.h>

extern char *PDNetRequest(const char *, const char *);
static NSString *const TailKey = @"embeddedNetwork";

static NSDictionary *networkRequest(NSString *op, NSString *arg) {
    if ([op isEqual:@"start"]) {
        NSFileManager *fm = NSFileManager.defaultManager;
        NSURL *base = [fm URLsForDirectory:NSApplicationSupportDirectory inDomains:NSUserDomainMask].firstObject;
        NSURL *folder = [base URLByAppendingPathComponent:@"Tailnet" isDirectory:YES];
        if (![fm createDirectoryAtURL:folder withIntermediateDirectories:YES
                            attributes:@{NSFileProtectionKey:NSFileProtectionCompleteUntilFirstUserAuthentication}
                                 error:nil] ||
            ![folder setResourceValue:@YES forKey:NSURLIsExcludedFromBackupKey error:nil])
            return @{@"Error":@"无法创建受保护的组网目录"};
        arg = folder.path;
    }
    char *raw = PDNetRequest(op.UTF8String, (arg ?: @"").UTF8String);
    if (!raw) return @{@"Error":@"组网引擎没有返回数据"};
    NSData *data = [NSData dataWithBytesNoCopy:raw length:strlen(raw) freeWhenDone:YES];
    NSDictionary *result = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    return result ?: @{@"Error":@"组网引擎响应无效"};
}

void PDNetwork(NSString *op, NSString *arg, void (^completion)(NSDictionary *)) {
    static dispatch_queue_t queue;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ queue = dispatch_queue_create("prismdesk.tsnet", DISPATCH_QUEUE_SERIAL); });
    dispatch_async(queue, ^{
        NSDictionary *result = networkRequest(op, arg);
        if (completion) dispatch_async(dispatch_get_main_queue(), ^{ completion(result); });
    });
}

static NSString *const HostsKey = @"pairedComputers";
static NSString *const ProfileKey = @"streamProfile";
static NSString *const TouchKey = @"trackpad";

static NSString *validAddress(NSString *input) {
    NSString *ip = [input stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    struct in_addr addr;
    if (inet_pton(AF_INET, ip.UTF8String, &addr) != 1) return nil;
    // Only initiate pairing with a private LAN or Tailscale IPv4 address.
    uint32_t value = ntohl(addr.s_addr);
    if (value >> 24 == 10 || value >> 20 == 0xac1 || value >> 16 == 0xc0a8 ||
        value >> 22 == 0x191) return ip;
    return nil;
}

@interface PDHome () <PairCallback, SFSafariViewControllerDelegate>
@end

@implementation PDHome {
    NSMutableArray<NSDictionary *> *_hosts;
    NSOperationQueue *_queue;
    PairManager *_pair;
    HttpManager *_request;
    NSString *_address;
    NSString *_status;
    NSString *_pin;
    NSInteger _profile;
    NSDictionary *_network;
    NSArray<NSDictionary *> *_peers;
    BOOL _busy, _loginRequested, _usingTunnel;
    BOOL _loginStarted;
    NSDate *_loginDeadline;
    NSUInteger _attempt;
    NSTimer *_poll;
    SFSafariViewController *_browser;
}

+ (UINavigationController *)navigationRoot {
    PDHome *home = [[PDHome alloc] initWithStyle:UITableViewStyleInsetGrouped];
    UINavigationController *nav = [[UINavigationController alloc] initWithRootViewController:home];
    nav.navigationBarHidden = YES;
    nav.view.tintColor = [UIColor colorWithRed:0.32 green:0.44 blue:0.98 alpha:1];
    return nav;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    _queue = [NSOperationQueue new];
    _queue.maxConcurrentOperationCount = 1;
    NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
    _hosts = [[defaults arrayForKey:HostsKey] mutableCopy] ?: [NSMutableArray array];
    _profile = MIN(2, MAX(0, [defaults integerForKey:ProfileKey]));
    self.tableView.accessibilityIdentifier = @"PrismDeskHome";
    self.tableView.rowHeight = UITableViewAutomaticDimension;
    self.tableView.estimatedRowHeight = 64;
    self.tableView.sectionHeaderTopPadding = 4;
    UIImageView *icon = [[UIImageView alloc] initWithImage:[UIImage imageNamed:@"Prism"]];
    icon.layer.cornerRadius = 15;
    icon.clipsToBounds = YES;
    [icon.widthAnchor constraintEqualToConstant:60].active = YES;
    [icon.heightAnchor constraintEqualToConstant:60].active = YES;
    UILabel *brand = [UILabel new];
    brand.text = @"PrismDesk";
    brand.font = [UIFont systemFontOfSize:30 weight:UIFontWeightBold];
    UILabel *caption = [UILabel new];
    caption.text = @"随时回到你的电脑";
    caption.font = [UIFont preferredFontForTextStyle:UIFontTextStyleSubheadline];
    caption.textColor = UIColor.secondaryLabelColor;
    UIStackView *title = [[UIStackView alloc] initWithArrangedSubviews:@[brand, caption]];
    title.axis = UILayoutConstraintAxisVertical;
    title.spacing = 3;
    UIStackView *header = [[UIStackView alloc] initWithArrangedSubviews:@[icon, title]];
    header.alignment = UIStackViewAlignmentCenter;
    header.spacing = 15;
    header.layoutMarginsRelativeArrangement = YES;
    header.directionalLayoutMargins = NSDirectionalEdgeInsetsMake(20, 22, 12, 22);
    header.frame = CGRectMake(0, 0, self.view.bounds.size.width, 100);
    self.tableView.tableHeaderView = header;
    self.refreshControl = [UIRefreshControl new];
    [self.refreshControl addTarget:self action:@selector(refreshNetwork) forControlEvents:UIControlEventValueChanged];
    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(becameActive:)
        name:UIApplicationDidBecomeActiveNotification object:nil];
#if TARGET_OS_SIMULATOR
    // Exercise the actual linked Go runtime without opening or logging the sign-in URL.
    if ([NSProcessInfo.processInfo.arguments containsObject:@"--check-network"]) {
        [defaults setBool:YES forKey:TailKey];
    }
#endif
}

- (void)viewWillAppear:(BOOL)animated {
    [super viewWillAppear:animated];
    // Let the stream's own edge recognizer handle disconnects.
    self.navigationController.interactivePopGestureRecognizer.enabled = NO;
    [self refreshNetwork];
}

- (void)becameActive:(NSNotification *)notification {
    if (self.navigationController.topViewController == self) [self refreshNetwork];
}

- (void)viewWillDisappear:(BOOL)animated {
    [super viewWillDisappear:animated];
    if (!_browser) { [_poll invalidate]; _poll = nil; }
}

- (void)refreshNetwork {
    if (![NSUserDefaults.standardUserDefaults boolForKey:TailKey] || _address || _busy) {
        [self.refreshControl endRefreshing];
        return;
    }
    [self fetchNetwork:@"start"];
}

- (void)fetchNetwork:(NSString *)op {
    if (_busy) return;
    _busy = YES;
    [_poll invalidate];
    _poll = nil;
    PDNetwork(op, nil, ^(NSDictionary *result) {
        self->_busy = NO;
        [self.refreshControl endRefreshing];
        NSString *state = result[@"State"];
        NSString *error = result[@"Error"];
#if TARGET_OS_SIMULATOR
        if ([NSProcessInfo.processInfo.arguments containsObject:@"--check-network"]) {
            NSString *check = error.length ? @"error" : ([result[@"AuthURL"] length] ? @"ready" : state);
            [check writeToFile:[NSTemporaryDirectory() stringByAppendingPathComponent:@"network-check"]
                  atomically:YES encoding:NSUTF8StringEncoding error:nil];
        }
#endif
        if ([op isEqual:@"logout"] && !error.length) {
            [NSUserDefaults.standardUserDefaults removeObjectForKey:TailKey];
            self->_loginRequested = NO;
        }
        self->_network = result;
        self->_peers = [result[@"Peers"] isKindOfClass:NSArray.class] ? result[@"Peers"] : @[];
        [self.tableView reloadData];
        if (error.length) { self->_loginRequested = NO; return; }
        BOOL running = [state isEqual:@"Running"];
        if (running || [state isEqual:@"NeedsMachineAuth"]) {
            self->_loginRequested = NO;
            [self->_browser dismissViewControllerAnimated:YES completion:nil];
            self->_browser = nil;
        }
        if (self.navigationController.topViewController != self || self->_address) return;
        if (self->_loginRequested && !self->_browser) {
            NSString *url = result[@"AuthURL"];
            if (self->_loginDeadline.timeIntervalSinceNow < 0) {
                self->_loginRequested = NO;
                [self.tableView reloadData];
                [self tell:@"授权超时" message:@"请检查网络后重新点击登录。"];
                return;
            } else if (url.length && !self.presentedViewController && self.view.window) {
                self->_browser = [[SFSafariViewController alloc] initWithURL:[NSURL URLWithString:url]];
                self->_browser.delegate = self;
                [self presentViewController:self->_browser animated:YES completion:nil];
            } else if (!url.length && !self->_loginStarted && [state isEqual:@"NeedsLogin"]) {
                self->_loginStarted = YES;
                [self fetchNetwork:@"login"];
                return;
            }
        }
        if ([state isEqual:@"Off"] || (!self->_loginRequested && [state isEqual:@"NeedsLogin"] &&
            ![NSProcessInfo.processInfo.arguments containsObject:@"--check-network"])) return;
        __weak typeof(self) weakSelf = self;
        self->_poll = [NSTimer scheduledTimerWithTimeInterval:running ? 12 : 2 repeats:NO
            block:^(NSTimer *timer) { [weakSelf refreshNetwork]; }];
    });
}

- (void)safariViewControllerDidFinish:(SFSafariViewController *)controller {
    _browser = nil;
    _loginRequested = NO;
    [self refreshNetwork];
}

- (void)manageNetwork {
    if (_busy) return;
    if (![_network[@"State"] isEqual:@"Running"] && ![_network[@"State"] isEqual:@"NeedsMachineAuth"]) {
        [NSUserDefaults.standardUserDefaults setBool:YES forKey:TailKey];
        _loginRequested = YES;
        _loginStarted = NO;
        _loginDeadline = [NSDate dateWithTimeIntervalSinceNow:45];
        [self fetchNetwork:@"start"];
        [self.tableView reloadData];
        return;
    }
    UIAlertController *alert = [UIAlertController alertControllerWithTitle:@"内置 Tailscale"
        message:_network[@"Account"] preferredStyle:UIAlertControllerStyleAlert];
    [alert addAction:[UIAlertAction actionWithTitle:@"刷新设备" style:UIAlertActionStyleDefault handler:^(UIAlertAction *a) {
        [self refreshNetwork];
    }]];
    [alert addAction:[UIAlertAction actionWithTitle:@"退出账号" style:UIAlertActionStyleDestructive handler:^(UIAlertAction *a) {
        [self fetchNetwork:@"logout"];
    }]];
    [alert addAction:[UIAlertAction actionWithTitle:@"取消" style:UIAlertActionStyleCancel handler:nil]];
    [self presentViewController:alert animated:YES completion:nil];
}

- (NSInteger)numberOfSectionsInTableView:(UITableView *)tableView { return 4; }

- (NSInteger)tableView:(UITableView *)tableView numberOfRowsInSection:(NSInteger)section {
    if (section == 1) return 1 + _peers.count;
    return section == 0 ? (_address ? 1 : _hosts.count + 1) : (section == 2 ? 2 : 1);
}

- (NSString *)tableView:(UITableView *)tableView titleForHeaderInSection:(NSInteger)section {
    return @[@"我的电脑", @"远程组网", @"连接偏好", @"帮助"][section];
}

- (NSString *)tableView:(UITableView *)tableView titleForFooterInSection:(NSInteger)section {
    if (section == 0) {
        if (_address) return @"轻点上方卡片取消连接";
        return _hosts.count ? @"轻点电脑即可连接，向左滑动可移除记录。" :
            @"在家可输入电脑的局域网地址。外出时，登录下方的 Tailscale 即可选择设备。";
    }
    if (section == 1 && [_network[@"State"] isEqual:@"Running"])
        return @"轻点运行 PrismDesk 的电脑即可连接。下拉刷新设备列表。";
    if (section == 2) return @"三指轻点打开键盘，从屏幕左边缘向右滑动可断开连接。";
    return nil;
}

- (UITableViewCell *)tableView:(UITableView *)tableView cellForRowAtIndexPath:(NSIndexPath *)index {
    UITableViewCell *cell = [[UITableViewCell alloc] initWithStyle:UITableViewCellStyleSubtitle reuseIdentifier:nil];
    UIListContentConfiguration *row = cell.defaultContentConfiguration;
    row.directionalLayoutMargins = NSDirectionalEdgeInsetsMake(15, 17, 15, 17);
    row.secondaryTextProperties.color = UIColor.secondaryLabelColor;
    row.secondaryTextProperties.numberOfLines = 0;
    NSString *symbol;
    if (index.section == 0 && _address) {
        symbol = _pin ? @"lock.shield.fill" : @"network";
        row.text = _pin ?: _address;
        if (_pin) row.textProperties.font = [UIFont monospacedDigitSystemFontOfSize:34 weight:UIFontWeightBold];
        row.secondaryText = _status;
        cell.accessoryType = UITableViewCellAccessoryNone;
    } else if (index.section == 0 && index.row < _hosts.count) {
        NSDictionary *item = _hosts[index.row];
        symbol = @"desktopcomputer";
        row.text = item[@"name"];
        row.secondaryText = item[@"address"];
        cell.accessoryType = UITableViewCellAccessoryDisclosureIndicator;
    } else if (index.section == 0) {
        symbol = @"plus.circle.fill";
        row.text = @"添加电脑";
        row.textProperties.color = self.view.tintColor;
        row.textProperties.font = [UIFont preferredFontForTextStyle:UIFontTextStyleHeadline];
        row.secondaryText = @"输入局域网或 Tailscale 地址";
    } else if (index.section == 1 && index.row == 0) {
        NSString *state = _network[@"State"];
        BOOL online = [state isEqual:@"Running"];
        symbol = online ? @"checkmark.circle.fill" : @"network";
        row.text = online ? @"Tailscale 已连接" : @"登录 Tailscale";
        row.secondaryText = online ? _network[@"Account"] : @"仅供 PrismDesk 使用，无需另装 VPN";
        if ([_network[@"Error"] length]) row.secondaryText = _network[@"Error"];
        else if ([state isEqual:@"NeedsMachineAuth"]) {
            row.text = @"等待管理员批准";
            row.secondaryText = @"请在组网后台批准 prismdesk-iphone";
        } else if (!online && (_busy || _loginRequested || [state isEqual:@"Starting"])) {
            row.secondaryText = @"正在连接 Tailscale…";
        }
        cell.accessoryType = UITableViewCellAccessoryDisclosureIndicator;
    } else if (index.section == 1) {
        NSDictionary *peer = _peers[index.row - 1];
        symbol = [peer[@"Online"] boolValue] ? @"desktopcomputer" : @"moon.zzz";
        row.text = peer[@"Name"];
        NSString *route = [peer[@"Route"] length] ? peer[@"Route"] : ([peer[@"Online"] boolValue] ? @"在线" : @"离线");
        row.secondaryText = [NSString stringWithFormat:@"%@ · %@ · %@", peer[@"IP"], peer[@"OS"], route];
        cell.accessoryType = UITableViewCellAccessoryDisclosureIndicator;
    } else if (index.section == 2 && index.row == 0) {
        symbol = @"speedometer";
        row.text = @"画质";
        row.secondaryText = @[@"省流量 · 720p 30 帧 · 5 Mbps", @"均衡 · 1080p 60 帧 · 15 Mbps",
                              @"高清 · 1440p 60 帧 · 30 Mbps"][_profile];
        cell.accessoryType = UITableViewCellAccessoryDisclosureIndicator;
    } else if (index.section == 2) {
        symbol = @"hand.tap";
        row.text = @"触控板模式";
        row.secondaryText = @"关闭时，手指点哪里，鼠标就点哪里。";
        UISwitch *toggle = [UISwitch new];
        toggle.on = [NSUserDefaults.standardUserDefaults boolForKey:TouchKey];
        [toggle addTarget:self action:@selector(touchChanged:) forControlEvents:UIControlEventValueChanged];
        cell.accessoryView = toggle;
        cell.selectionStyle = UITableViewCellSelectionStyleNone;
    } else {
        symbol = @"info.circle";
        row.text = @"关于 PrismDesk";
        cell.accessoryType = UITableViewCellAccessoryDisclosureIndicator;
    }
    row.image = [UIImage systemImageNamed:symbol];
    row.imageProperties.reservedLayoutSize = CGSizeMake(32, 32);
    cell.contentConfiguration = row;
    return cell;
}

- (void)touchChanged:(UISwitch *)sender {
    [NSUserDefaults.standardUserDefaults setBool:sender.on forKey:TouchKey];
}

- (BOOL)tableView:(UITableView *)tableView canEditRowAtIndexPath:(NSIndexPath *)index {
    return !_address && index.section == 0 && index.row < _hosts.count;
}

- (void)tableView:(UITableView *)tableView commitEditingStyle:(UITableViewCellEditingStyle)style
        forRowAtIndexPath:(NSIndexPath *)index {
    if (style != UITableViewCellEditingStyleDelete) return;
    NSDictionary *item = _hosts[index.row];
    UIAlertController *alert = [UIAlertController alertControllerWithTitle:@"移除这台电脑？"
        message:@"这只会清除手机上的记录。要撤销访问权限，请在电脑上解除配对。" preferredStyle:UIAlertControllerStyleAlert];
    [alert addAction:[UIAlertAction actionWithTitle:@"取消" style:UIAlertActionStyleCancel handler:nil]];
    [alert addAction:[UIAlertAction actionWithTitle:@"移除" style:UIAlertActionStyleDestructive handler:^(UIAlertAction *a) {
        [self->_hosts removeObject:item];
        [NSUserDefaults.standardUserDefaults setObject:self->_hosts forKey:HostsKey];
        [tableView reloadData];
    }]];
    [self presentViewController:alert animated:YES completion:nil];
}

- (void)tableView:(UITableView *)tableView didSelectRowAtIndexPath:(NSIndexPath *)index {
    [tableView deselectRowAtIndexPath:index animated:YES];
    if (_address) {
        if (index.section == 0) [self reset];
        return;
    }
    if (index.section == 0) {
        if (index.row == _hosts.count) [self addComputer];
        else [self connect:_hosts[index.row][@"address"]];
    } else if (index.section == 1) {
        if (!index.row) [self manageNetwork];
        else [self connect:_peers[index.row - 1][@"IP"]];
    } else if (index.section == 2 && index.row == 0) {
        UIAlertController *alert = [UIAlertController alertControllerWithTitle:@"画质" message:nil preferredStyle:UIAlertControllerStyleAlert];
        NSArray *choices = @[@"省流量 · 720p", @"均衡 · 1080p", @"高清 · 1440p"];
        for (NSInteger i = 0; i < choices.count; i++) {
            [alert addAction:[UIAlertAction actionWithTitle:choices[i] style:UIAlertActionStyleDefault handler:^(UIAlertAction *action) {
                self->_profile = i;
                [NSUserDefaults.standardUserDefaults setInteger:i forKey:ProfileKey];
                [tableView reloadData];
            }]];
        }
        [alert addAction:[UIAlertAction actionWithTitle:@"取消" style:UIAlertActionStyleCancel handler:nil]];
        [self presentViewController:alert animated:YES completion:nil];
    } else if (index.section == 3) {
        [self tell:@"PrismDesk 0.2.0" message:@"外网连接时，请在手机和电脑上登录同一 Tailscale 网络。组网仅对本应用生效。\n\n基于 Moonlight iOS 和 Tailscale tsnet 开源组件开发。\n源代码及许可见 github.com/LionKo/PrismDesk 的 ios/prismdesk 分支。"];
    }
}

- (void)tell:(NSString *)title message:(NSString *)message {
    UIAlertController *alert = [UIAlertController alertControllerWithTitle:title message:message preferredStyle:UIAlertControllerStyleAlert];
    [alert addAction:[UIAlertAction actionWithTitle:@"好" style:UIAlertActionStyleDefault handler:nil]];
    [self presentViewController:alert animated:YES completion:nil];
}

- (void)addComputer {
    UIAlertController *alert = [UIAlertController alertControllerWithTitle:@"添加电脑"
        message:@"输入电脑的 IPv4 地址" preferredStyle:UIAlertControllerStyleAlert];
    [alert addTextFieldWithConfigurationHandler:^(UITextField *field) {
        field.placeholder = @"例如 192.168.1.10";
        field.keyboardType = UIKeyboardTypeNumbersAndPunctuation;
        field.clearButtonMode = UITextFieldViewModeWhileEditing;
    }];
    UITextField *field = alert.textFields.firstObject;
    [alert addAction:[UIAlertAction actionWithTitle:@"取消" style:UIAlertActionStyleCancel handler:nil]];
    [alert addAction:[UIAlertAction actionWithTitle:@"连接" style:UIAlertActionStyleDefault handler:^(UIAlertAction *a) {
        NSString *ip = validAddress(field.text);
        if (ip) [self connect:ip];
        else [self tell:@"地址无效" message:@"请填写局域网或 Tailscale 的 IPv4 地址，不需要端口。"];
    }]];
    [self presentViewController:alert animated:YES completion:nil];
}

- (void)reset {
    ++_attempt;
    if (_usingTunnel) PDNetwork(@"close", nil, nil);
    _usingTunnel = NO;
    [_pair cancel];
    [_request cancel];
    _request = nil;
    _pair = nil;
    _address = nil;
    _pin = nil;
    _status = nil;
    [self.tableView reloadData];
    [self refreshNetwork];
}

- (void)connect:(NSString *)ip {
    if (_address || !validAddress(ip)) return;
    struct in_addr addr;
    if (inet_pton(AF_INET, ip.UTF8String, &addr) != 1) return;
    BOOL tail = (ntohl(addr.s_addr) >> 22) == 0x191;
    if (tail && ![NSUserDefaults.standardUserDefaults boolForKey:TailKey]) {
        [self tell:@"请先登录 Tailscale" message:@"在首页的「远程组网」中登录电脑所属的网络，再选择电脑。"];
        return;
    }
    _loginRequested = NO;
    _address = ip;
    _status = tail ? @"正在建立 Tailscale 连接…" : @"正在检查电脑…";
    [self.tableView reloadData];
    if (!tail) { [self probe:ip]; return; }
    _usingTunnel = YES;
    NSUInteger attempt = ++_attempt;
    PDNetwork(@"open", ip, ^(NSDictionary *result) {
        if (self->_attempt != attempt) return;
        if ([result[@"Error"] length]) { [self pairFailed:result[@"Error"]]; return; }
        [self probe:ip];
    });
}

- (void)probe:(NSString *)ip {
    TemporaryHost *host = [TemporaryHost new];
    host.activeAddress = [Utils addressAndPortToAddressPortString:(_usingTunnel ? @"127.0.0.1" : ip) port:47989];
    host.httpsPort = 47984;
    host.isNvidiaServerSoftware = NO;
    for (NSDictionary *item in _hosts) {
        if ([item[@"address"] isEqual:ip]) host.serverCert = item[@"certificate"];
    }
    HttpManager *http = [[HttpManager alloc] initWithHost:host];
    _request = http;
    [_queue addOperationWithBlock:^{
        [CryptoManager generateKeyPairUsingSSL];
        NSData *cert = [CryptoManager readCertFromFile];
        ServerInfoResponse *response = [ServerInfoResponse new];
        [http executeRequestSynchronously:[HttpRequest requestForResponse:response withUrlRequest:[http newServerInfoRequest:NO]]];
        if (response.isStatusOk) [response populateHost:host];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (self->_request != http) return;
            if (!cert.length) {
                [self pairFailed:@"无法读取手机的配对证书，请解锁后重试。"];
            } else if (!response.isStatusOk || ![response getStringTag:@"prismdesk_version"].length) {
                [self pairFailed:host.serverCert ?
                    @"无法验证这台电脑。请检查网络和地址。若已重装主机，核实后再移除记录并重新配对。" :
                    @"没有找到 PrismDesk。请检查地址、电脑上的服务和 iPhone 的本地网络权限。"];
            } else if (self->_usingTunnel && host.httpsPort != 47984) {
                [self pairFailed:@"这台电脑使用非标准串流端口，无法通过内置组网连接。"];
            } else if (host.serverCert && host.pairState == PairStatePaired) {
                [self openDesktop:host];
            } else if (host.serverCert) {
                [self pairFailed:@"电脑已解除配对。请向左滑动移除记录，再重新添加。"];
            } else if (self->_usingTunnel) {
                [self tryOwnerPair:host http:http client:cert];
            } else {
                [self pinPair:host http:http client:cert];
            }
        });
    }];
}

- (void)pinPair:(TemporaryHost *)host http:(HttpManager *)http client:(NSData *)cert {
    _pair = [[PairManager alloc] initWithManager:http host:host clientCert:cert callback:self];
    [_queue addOperation:_pair];
}

// Only the authenticated tsnet peer may supply an initial pin. Existing pins
// never enter this path, including when TLS verification fails on reconnect.
- (void)tryOwnerPair:(TemporaryHost *)host http:(HttpManager *)http client:(NSData *)cert {
    PDNetwork(@"pin", _address, ^(NSDictionary *result) {
        if (self->_request != http) return;
        NSString *encoded = result[@"HostCert"];
        NSData *pin = [encoded isKindOfClass:NSString.class] ?
            [[NSData alloc] initWithBase64EncodedString:encoded options:0] : nil;
        if (!pin.length) { [self pinPair:host http:http client:cert]; return; }
        [self->_queue addOperationWithBlock:^{
            NSString *query = [NSString stringWithFormat:@"uniqueid=%@&clientname=PrismDesk-iPhone", http.uniqueId];
            NSData *data = [http executeRawRequestWithPath:@"/prismdesk/autopair" query:query useHttps:YES
                postBody:nil contentType:nil timeoutMs:8000 pinnedCert:pin error:NULL];
            HttpResponse *reply = [HttpResponse new];
            if (data.length) [reply populateWithData:data];
            NSData *pem = [Utils hexToBytes:[reply getStringTag:@"plaincert"]];
            BOOL matched = reply.isStatusOk && [[reply getStringTag:@"paired"] isEqual:@"1"] &&
                pem.length && [[CryptoManager pemToDer:pem] isEqualToData:pin];
            dispatch_async(dispatch_get_main_queue(), ^{
                if (self->_request != http) return;
                if (matched) [self pairSuccessful:pin forHost:host];
                else [self pinPair:host http:http client:cert];
            });
        }];
    });
}

- (void)startPairing:(NSString *)PIN {
    _pin = PIN;
    _status = [NSString stringWithFormat:@"在 %@ 的 PrismDesk 配对窗口输入上面的验证码。", _address];
    [self.tableView reloadData];
    [self.tableView scrollToRowAtIndexPath:[NSIndexPath indexPathForRow:0 inSection:0]
                         atScrollPosition:UITableViewScrollPositionTop animated:YES];
}

- (void)pairFailed:(NSString *)message {
    [self reset];
    [self tell:@"未能连接" message:message ?: @"请检查电脑上的配对提示，然后重试。"];
}

- (void)alreadyPairedForHost:(TemporaryHost *)host {
    if (host.serverCert.length) [self openDesktop:host];
    else [self pairFailed:@"缺少电脑证书，请在电脑上解除旧配对后重试。"];
}

- (void)pairSuccessful:(NSData *)serverCert forHost:(TemporaryHost *)host {
    if (!serverCert.length) { [self pairFailed:@"配对未返回电脑证书。"]; return; }
    host.serverCert = serverCert;
    [self openDesktop:host];
}

- (void)openDesktop:(TemporaryHost *)host {
    for (NSDictionary *item in _hosts.copy) {
        if ([item[@"address"] isEqual:_address]) [_hosts removeObject:item];
    }
    [_hosts insertObject:@{@"address":_address, @"name":host.name.length ? host.name : _address,
                           @"certificate":host.serverCert} atIndex:0];
    [NSUserDefaults.standardUserDefaults setObject:_hosts forKey:HostsKey];

    StreamConfiguration *config = [StreamConfiguration new];
    config.host = host.activeAddress;
    config.httpsPort = host.httpsPort;
    config.serverCert = host.serverCert;
    config.appID = @"1";
    config.appName = @"桌面";
    config.serverCodecModeSupport = host.serverCodecModeSupport;
    config.supportedVideoFormats = VIDEO_FORMAT_H264;
    if ((host.serverCodecModeSupport & 0x0100) && VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC))
        config.supportedVideoFormats |= VIDEO_FORMAT_H265;
    config.audioConfiguration = AUDIO_CONFIGURATION_STEREO;
    config.width = (int[]){1280, 1920, 2560}[_profile];
    config.height = (int[]){720, 1080, 1440}[_profile];
    config.frameRate = _profile == 0 ? 30 : 60;
    config.bitRate = (int[]){5000, 15000, 30000}[_profile];
    config.useFramePacing = YES;
    PDStream *stream = [PDStream new];
    stream.streamConfig = config;
    if (_usingTunnel) {
        stream.tailAddress = _address;
        _usingTunnel = NO; // The stream now owns the relay until it leaves the stack.
    }
    [self reset];
    [self.navigationController pushViewController:stream animated:YES];
}
@end
