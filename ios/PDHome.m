// SPDX-License-Identifier: GPL-3.0-only
#import "PDControllers.h"
#import "CryptoManager.h"
#import "IdManager.h"
#import "PairManager.h"
#import "ServerInfoResponse.h"
#import <Limelight.h>
#import <arpa/inet.h>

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

@interface PDHome () <PairCallback>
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
}

- (void)viewWillAppear:(BOOL)animated {
    [super viewWillAppear:animated];
    // Let the stream's own edge recognizer handle disconnects.
    self.navigationController.interactivePopGestureRecognizer.enabled = NO;
}

- (NSInteger)numberOfSectionsInTableView:(UITableView *)tableView { return 3; }

- (NSInteger)tableView:(UITableView *)tableView numberOfRowsInSection:(NSInteger)section {
    return section == 0 ? (_address ? 1 : _hosts.count + 1) : (section == 1 ? 2 : 1);
}

- (NSString *)tableView:(UITableView *)tableView titleForHeaderInSection:(NSInteger)section {
    return @[@"我的电脑", @"连接偏好", @"帮助"][section];
}

- (NSString *)tableView:(UITableView *)tableView titleForFooterInSection:(NSInteger)section {
    if (section == 0) {
        if (_address) return @"轻点上方卡片取消连接";
        return _hosts.count ? @"轻点电脑即可连接，向左滑动可移除记录。" :
            @"首次连接时，让 iPhone 和电脑连到同一路由器，并在电脑上打开 PrismDesk。";
    }
    if (section == 1) return @"三指轻点打开键盘，从屏幕左边缘向右滑动可断开连接。";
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
        symbol = @"speedometer";
        row.text = @"画质";
        row.secondaryText = @[@"省流量 · 720p 30 帧 · 5 Mbps", @"均衡 · 1080p 60 帧 · 15 Mbps",
                              @"高清 · 1440p 60 帧 · 30 Mbps"][_profile];
        cell.accessoryType = UITableViewCellAccessoryDisclosureIndicator;
    } else if (index.section == 1) {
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
    } else if (index.section == 1 && index.row == 0) {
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
    } else if (index.section == 2) {
        [self tell:@"PrismDesk 0.1.0" message:@"在电脑上用 ipconfig 查看 IPv4 地址。外网连接需先接入同一 Tailscale 网络。\n\n基于 Moonlight iOS 开源组件开发 · GPL v3\n源代码及许可见 github.com/LionKo/PrismDesk 的 ios/prismdesk 分支。"];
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
    [_pair cancel];
    [_request cancel];
    _request = nil;
    _pair = nil;
    _address = nil;
    _pin = nil;
    _status = nil;
    [self.tableView reloadData];
}

- (void)connect:(NSString *)ip {
    if (_address || !validAddress(ip)) return;
    _address = ip;
    _status = @"正在检查电脑…";
    [self.tableView reloadData];
    TemporaryHost *host = [TemporaryHost new];
    host.activeAddress = [Utils addressAndPortToAddressPortString:ip port:47989];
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
            } else if (host.serverCert && host.pairState == PairStatePaired) {
                [self openDesktop:host];
            } else if (host.serverCert) {
                [self pairFailed:@"电脑已解除配对。请向左滑动移除记录，再重新添加。"];
            } else {
                self->_pair = [[PairManager alloc] initWithManager:http host:host clientCert:cert callback:self];
                [self->_queue addOperation:self->_pair];
            }
        });
    }];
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
    config.audioConfiguration = AUDIO_CONFIGURATION_STEREO;
    config.width = (int[]){1280, 1920, 2560}[_profile];
    config.height = (int[]){720, 1080, 1440}[_profile];
    config.frameRate = _profile == 0 ? 30 : 60;
    config.bitRate = (int[]){5000, 15000, 30000}[_profile];
    config.useFramePacing = YES;
    PDStream *stream = [PDStream new];
    stream.streamConfig = config;
    [self reset];
    [self.navigationController pushViewController:stream animated:YES];
}
@end
