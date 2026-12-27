// SPDX-License-Identifier: GPL-3.0-only
#import "PDControllers.h"
#import "HttpManager.h"

@interface StreamFrameViewController (PrismDeskStats)
- (NSString *)pdStats;
@end

static NSDictionary *readObject(NSData *data) {
    id value = data.length ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
    return [value isKindOfClass:NSDictionary.class] ? value : nil;
}

@implementation PDStream {
    UIButton *_tools;
    HttpManager *_control;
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
    UIAction *(^button)(NSString *, NSString *, void (^)(PDStream *)) =
        ^UIAction *(NSString *name, NSString *icon, void (^run)(PDStream *)) {
        return [UIAction actionWithTitle:name image:[UIImage systemImageNamed:icon] identifier:nil handler:^(UIAction *a) {
            PDStream *stream = weakSelf;
            if (stream) run(stream);
        }];
    };
    UIMenu *privacy = [UIMenu menuWithTitle:@"防窥与声音" children:@[
        button(@"开启电脑黑屏", @"eye.slash", ^(PDStream *s){ [s privacy:@"blackout" enabled:YES]; }),
        button(@"恢复电脑屏幕", @"eye", ^(PDStream *s){ [s privacy:@"blackout" enabled:NO]; }),
        button(@"电脑静音", @"speaker.slash", ^(PDStream *s){ [s privacy:@"mute" enabled:YES]; }),
        button(@"恢复电脑声音", @"speaker.wave.2", ^(PDStream *s){ [s privacy:@"mute" enabled:NO]; })
    ]];
    UIMenu *clipboard = [UIMenu menuWithTitle:@"文字剪贴板" children:@[
        button(@"发送手机剪贴板", @"arrow.up.doc", ^(PDStream *s){ [s clipboard:YES]; }),
        button(@"读取电脑剪贴板", @"arrow.down.doc", ^(PDStream *s){ [s clipboard:NO]; })
    ]];
    UIAction *exit = button(@"断开连接", @"xmark.circle", ^(PDStream *s){
        [s.navigationController popToRootViewControllerAnimated:YES];
    });
    exit.attributes = UIMenuElementAttributesDestructive;
    _tools.menu = [UIMenu menuWithTitle:@"PrismDesk" children:@[
        button(@"切换显示器", @"display.2", ^(PDStream *s){ [s displays:nil]; }),
        privacy, clipboard,
        button(@"连接详情", @"chart.bar", ^(PDStream *s){ [s details]; }),
        button(@"Ctrl + Alt + Del", @"keyboard", ^(PDStream *s){ [s power:@"sas"]; }),
        button(@"锁定电脑", @"lock", ^(PDStream *s){ [s power:@"lock"]; }),
        exit
    ]];
    _tools.showsMenuAsPrimaryAction = YES;
}

- (void)connectionStarted {
    [super connectionStarted];
    _tools.hidden = NO;
    [self.view bringSubviewToFront:_tools];
}

- (void)willMoveToParentViewController:(UIViewController *)parent {
    if (!parent) { [_control cancel]; _control = nil; }
    [super willMoveToParentViewController:parent];
    if (!parent && self.tailAddress) {
        PDNetwork(@"close", nil, nil);
        self.tailAddress = nil;
    }
}

- (void)notice:(NSString *)message {
    if (!self.view.window || self.presentedViewController) return;
    UIAlertController *alert = [UIAlertController alertControllerWithTitle:@"PrismDesk" message:message
        preferredStyle:UIAlertControllerStyleAlert];
    [alert addAction:[UIAlertAction actionWithTitle:@"好" style:UIAlertActionStyleDefault handler:nil]];
    [self presentViewController:alert animated:YES completion:nil];
}

- (void)request:(NSString *)path query:(NSString *)params body:(NSData *)body
          reply:(void (^)(NSData *))reply {
    if (_control || !self.streamConfig.serverCert.length) return;
    StreamConfiguration *config = self.streamConfig;
    HttpManager *http = [[HttpManager alloc] initWithAddress:config.host httpsPort:config.httpsPort
                                                serverCert:config.serverCert useTrueUid:YES];
    _control = http;
    NSString *query = [NSString stringWithFormat:@"uniqueid=%@&uuid=%@&%@", http.uniqueId, NSUUID.UUID.UUIDString, params];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSData *data = [http executeRawRequestWithPath:path query:query useHttps:YES postBody:body
            contentType:@"application/octet-stream" timeoutMs:12000 pinnedCert:config.serverCert error:NULL];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (self->_control != http) return;
            self->_control = nil;
            if (self.view.window) reply(data);
        });
    });
}

- (void)privacy:(NSString *)key enabled:(BOOL)enabled {
    NSString *query = [NSString stringWithFormat:@"%@=%d", key, enabled];
    [self request:@"/privacy" query:query body:nil reply:^(NSData *data) {
        HttpResponse *report = [HttpResponse new];
        if (data.length) [report populateWithData:data];
        NSString *active = [report getStringTag:[key stringByAppendingString:@"_active"]];
        if (!report.isStatusOk || ![active isEqual:(enabled ? @"1" : @"0")]) {
            [self notice:@"未能确认状态，请检查电脑端。"];
        } else if ([key isEqual:@"mute"]) {
            [self notice:enabled ? @"电脑已报告静音。" : @"电脑已报告恢复声音。"];
        } else if (enabled && ![[report getStringTag:@"blackout_ready"] isEqual:@"1"]) {
            [self notice:@"黑屏尚未就绪，请检查电脑屏幕。"];
        } else {
            [self notice:enabled ? @"电脑已报告开启黑屏防窥。" : @"电脑已报告关闭黑屏防窥。"];
        }
    }];
}

- (void)power:(NSString *)action {
    [self request:@"/power" query:[@"action=" stringByAppendingString:action] body:nil reply:^(NSData *data) {
        HttpResponse *report = [HttpResponse new];
        if (data.length) [report populateWithData:data];
        if (!report.isStatusOk || ![[report getStringTag:@"accepted"] isEqual:@"1"])
            [self notice:@"电脑未确认该操作。"];
    }];
}

- (void)clipboard:(BOOL)send {
    NSData *body = send ? [UIPasteboard.generalPasteboard.string dataUsingEncoding:NSUTF8StringEncoding] : nil;
    if (send && (!body.length || body.length > 256 * 1024)) {
        [self notice:@"请先复制不超过 256 KB 的纯文本。"];
        return;
    }
    [self request:@"/prismdesk/clipboard" query:send ? @"kind=text" : @"timeout_ms=0" body:body reply:^(NSData *data) {
        if (send) {
            [self notice:[readObject(data)[@"ok"] boolValue] ? @"已发送到电脑剪贴板。" : @"发送失败。"];
            return;
        }
        NSString *value = data.length ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : nil;
        if (!value.length) { [self notice:@"未读取到文字。仅支持 256 KB 以内的纯文本。"]; return; }
        UIPasteboard.generalPasteboard.string = value;
        [self notice:@"已复制到手机剪贴板。"];
    }];
}

- (void)displays:(NSString *)output {
    NSString *query = output ? [@"output=" stringByAppendingString:
        [output stringByAddingPercentEncodingWithAllowedCharacters:NSCharacterSet.alphanumericCharacterSet]] : @"";
    [self request:@"/prismdesk/displays" query:query body:output ? NSData.data : nil reply:^(NSData *data) {
        NSDictionary *list = readObject(data);
        NSArray *screens = list[@"displays"];
        if (![list[@"ok"] boolValue] || ![screens isKindOfClass:NSArray.class] || !screens.count) {
            [self notice:@"未能获取显示器列表。"]; return;
        }
        if (output) {
            if (![list[@"active_output"] isEqual:output]) [self notice:@"电脑尚未确认切换显示器。"];
            return;
        }
        UIAlertController *sheet = [UIAlertController alertControllerWithTitle:@"切换显示器" message:nil
            preferredStyle:UIAlertControllerStyleActionSheet];
        for (NSDictionary *item in screens) {
            if (![item isKindOfClass:NSDictionary.class]) continue;
            NSString *name = item[@"output_name"];
            if (![name isKindOfClass:NSString.class] || !name.length) continue;
            BOOL active = [list[@"active_output"] isEqual:name];
            NSString *label = [NSString stringWithFormat:@"%@显示器 %@ · %@×%@%@",
                [item[@"is_virtual_display"] boolValue] ? @"虚拟" : @"", item[@"index"],
                item[@"width"], item[@"height"], active ? @"  ✓" : @""];
            [sheet addAction:[UIAlertAction actionWithTitle:label style:UIAlertActionStyleDefault handler:^(UIAlertAction *a) {
                if (!active) [self displays:name];
            }]];
        }
        [sheet addAction:[UIAlertAction actionWithTitle:@"取消" style:UIAlertActionStyleCancel handler:nil]];
        sheet.popoverPresentationController.sourceView = self->_tools;
        sheet.popoverPresentationController.sourceRect = self->_tools.bounds;
        [self presentViewController:sheet animated:YES completion:nil];
    }];
}

- (void)details {
    NSString *stats = [self pdStats] ?: @"正在统计串流数据…";
    if (!self.tailAddress) { [self notice:[@"局域网\n" stringByAppendingString:stats]]; return; }
    PDNetwork(@"status", nil, ^(NSDictionary *result) {
        NSString *route = @"路径待确认";
        if ([result[@"Peers"] isKindOfClass:NSArray.class]) {
            for (NSDictionary *peer in result[@"Peers"])
                if ([peer[@"IP"] isEqual:self.tailAddress] && [peer[@"Route"] length]) route = peer[@"Route"];
        }
        [self notice:[NSString stringWithFormat:@"Tailscale · %@\n%@", route, stats]];
    });
}
@end
