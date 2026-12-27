// SPDX-License-Identifier: GPL-3.0-only
#import "PDControllers.h"
#import "HttpManager.h"

@implementation PDStream {
    UIButton *_tools;
    HttpManager *_privacy;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.view.backgroundColor = UIColor.blackColor;
    _tools = [UIButton buttonWithType:UIButtonTypeSystem];
    _tools.accessibilityLabel = @"远程控制菜单";
    [_tools setImage:[UIImage systemImageNamed:@"ellipsis.circle.fill"] forState:UIControlStateNormal];
    _tools.tintColor = UIColor.whiteColor;
    _tools.backgroundColor = [UIColor colorWithWhite:0.1 alpha:0.55];
    _tools.layer.cornerRadius = 22;
    _tools.translatesAutoresizingMaskIntoConstraints = NO;
    _tools.hidden = YES;
    [self.view addSubview:_tools];
    UILayoutGuide *safe = self.view.safeAreaLayoutGuide;
    [NSLayoutConstraint activateConstraints:@[
        [_tools.topAnchor constraintEqualToAnchor:safe.topAnchor constant:6],
        [_tools.centerXAnchor constraintEqualToAnchor:safe.centerXAnchor],
        [_tools.widthAnchor constraintEqualToConstant:44],
        [_tools.heightAnchor constraintEqualToConstant:44]
    ]];
    __weak typeof(self) weakSelf = self;
    UIAction *black = [UIAction actionWithTitle:@"开启电脑黑屏防窥" image:[UIImage systemImageNamed:@"eye.slash"]
        identifier:nil handler:^(UIAction *a) { [weakSelf blackout:YES]; }];
    UIAction *restore = [UIAction actionWithTitle:@"恢复电脑屏幕" image:[UIImage systemImageNamed:@"eye"]
        identifier:nil handler:^(UIAction *a) { [weakSelf blackout:NO]; }];
    UIAction *exit = [UIAction actionWithTitle:@"断开连接" image:[UIImage systemImageNamed:@"xmark.circle"]
        identifier:nil handler:^(UIAction *a) { [weakSelf.navigationController popToRootViewControllerAnimated:YES]; }];
    exit.attributes = UIMenuElementAttributesDestructive;
    _tools.menu = [UIMenu menuWithTitle:@"PrismDesk" children:@[black, restore, exit]];
    _tools.showsMenuAsPrimaryAction = YES;
}

- (void)connectionStarted {
    [super connectionStarted];
    _tools.hidden = NO;
    [self.view bringSubviewToFront:_tools];
}

- (void)willMoveToParentViewController:(UIViewController *)parent {
    if (!parent) [_privacy cancel];
    [super willMoveToParentViewController:parent];
    if (!parent && self.tailAddress) {
        PDNetwork(@"close", nil, nil);
        self.tailAddress = nil;
    }
}

- (void)blackout:(BOOL)enabled {
    if (_privacy || !self.streamConfig.serverCert.length) return;
    StreamConfiguration *config = self.streamConfig;
    HttpManager *http = [[HttpManager alloc] initWithAddress:config.host httpsPort:config.httpsPort
                                                serverCert:config.serverCert useTrueUid:YES];
    _privacy = http;
    NSString *query = [NSString stringWithFormat:@"blackout=%d&uniqueid=%@&uuid=%@",
                       enabled, http.uniqueId, NSUUID.UUID.UUIDString];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSData *data = [http executeRawRequestWithPath:@"/privacy" query:query useHttps:YES postBody:nil
            contentType:nil timeoutMs:12000 pinnedCert:config.serverCert error:NULL];
        HttpResponse *reply = [HttpResponse new];
        if (data.length) [reply populateWithData:data];
        NSString *active = [reply getStringTag:@"blackout_active"];
        BOOL confirmed = reply.isStatusOk && [active isEqualToString:enabled ? @"1" : @"0"];
        dispatch_async(dispatch_get_main_queue(), ^{
            self->_privacy = nil;
            if (!self.view.window || self.presentedViewController) return;
            NSString *message = confirmed ? (enabled ? @"电脑已报告开启黑屏防窥。" : @"电脑已报告关闭黑屏防窥。")
                : @"未能确认电脑屏幕状态，请检查电脑端。";
            UIAlertController *alert = [UIAlertController alertControllerWithTitle:@"屏幕防窥" message:message
                preferredStyle:UIAlertControllerStyleAlert];
            [alert addAction:[UIAlertAction actionWithTitle:@"好" style:UIAlertActionStyleDefault handler:nil]];
            [self presentViewController:alert animated:YES completion:nil];
        });
    });
}
@end
