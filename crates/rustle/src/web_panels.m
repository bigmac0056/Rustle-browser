// Per-view delegates. Forward all unrelated selectors to the existing Wry
// delegates, in particular navigation policy, downloads and new windows.
#import <AVFoundation/AVFoundation.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

@interface RustleForwarder : NSObject
@property(nonatomic, weak) id base;
@end
@implementation RustleForwarder
- (BOOL)respondsToSelector:(SEL)s {
    return [super respondsToSelector:s] || [self.base respondsToSelector:s];
}
- (id)forwardingTargetForSelector:(SEL)s {
    return self.base;
}
@end

static NSString *bounded(NSString *s) {
    return s.length > 2048 ? [[s substringToIndex:2048] stringByAppendingString:@"…"] : s ?: @"";
}
static NSAlert *panel(WKWebView *view, WKFrameInfo *frame, NSString *message) {
    if (!view.window.isKeyWindow || view.hiddenOrHasHiddenAncestor || NSApp.modalWindow)
        return nil;
    NSAlert *box = [NSAlert new];
    NSString *host = frame.securityOrigin.host;
    box.messageText =
        host.length ? [@"Сообщение сайта " stringByAppendingString:host] : @"Сообщение страницы";
    box.informativeText = bounded(message);
    return box;
}

static BOOL restricted(AVMediaType type) {
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:type];
    return status == AVAuthorizationStatusDenied || status == AVAuthorizationStatusRestricted;
}

@interface RustleUI : RustleForwarder <WKUIDelegate>
@property(nonatomic, copy) unsigned char (^permitted)(void);
@end
@implementation RustleUI
- (void)webView:(WKWebView *)v
    runJavaScriptAlertPanelWithMessage:(NSString *)s
                      initiatedByFrame:(WKFrameInfo *)f
                     completionHandler:(void (^)(void))done {
    NSAlert *box = panel(v, f, s);
    [box addButtonWithTitle:@"OK"];
    [box runModal];
    done();
}
- (void)webView:(WKWebView *)v
    runJavaScriptConfirmPanelWithMessage:(NSString *)s
                        initiatedByFrame:(WKFrameInfo *)f
                       completionHandler:(void (^)(BOOL))done {
    NSAlert *box = panel(v, f, s);
    [box addButtonWithTitle:@"OK"];
    [box addButtonWithTitle:@"Отмена"];
    done([box runModal] == NSAlertFirstButtonReturn);
}
- (void)webView:(WKWebView *)v
    runJavaScriptTextInputPanelWithPrompt:(NSString *)s
                              defaultText:(NSString *)text
                         initiatedByFrame:(WKFrameInfo *)f
                        completionHandler:(void (^)(NSString *))done {
    NSAlert *box = panel(v, f, s);
    NSTextField *input = [[NSTextField alloc] initWithFrame:NSMakeRect(0, 0, 320, 24)];
    input.stringValue = bounded(text);
    box.accessoryView = input;
    [box addButtonWithTitle:@"OK"];
    [box addButtonWithTitle:@"Отмена"];
    box.window.initialFirstResponder = input;
    done([box runModal] == NSAlertFirstButtonReturn ? input.stringValue : nil);
}
- (void)webView:(WKWebView *)v
    requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
                          initiatedByFrame:(WKFrameInfo *)f
                                      type:(WKMediaCaptureType)type
                           decisionHandler:(void (^)(WKPermissionDecision))done
    API_AVAILABLE(macos(12.0)) {
    NSURL *url = v.URL;
    NSInteger port = url.port ? url.port.integerValue : 443;
    if (!self.permitted() || !f.mainFrame || ![url.scheme isEqual:@"https"] || !url.host.length ||
        port != (origin.port ?: 443) || ![origin.protocol isEqual:@"https"] ||
        ![url.host isEqual:origin.host]) {
        done(WKPermissionDecisionDeny);
        return;
    }
    BOOL camera = type != WKMediaCaptureTypeMicrophone;
    BOOL audio = type != WKMediaCaptureTypeCamera;
    BOOL blocked = (camera && restricted(AVMediaTypeVideo)) || (audio && restricted(AVMediaTypeAudio));
    NSString *devices = camera ? (audio ? @"камеру и микрофон" : @"камеру") : @"микрофон";
    NSAlert *box = panel(
        v, f,
        blocked ? @"Доступ ограничен в macOS. Проверьте Системные настройки → Конфиденциальность и "
                  @"безопасность → Камера или Микрофон → Rustle. Затем обновите страницу."
                : [NSString stringWithFormat:@"Разрешить использовать %@ для этого запроса?", devices]);
    [box addButtonWithTitle:blocked ? @"Закрыть" : @"Запретить"];
    if (!blocked)
        [box addButtonWithTitle:@"Разрешить"];
    BOOL allow = [box runModal] == NSAlertSecondButtonReturn && !blocked && self.permitted() &&
                 [v.URL isEqual:url];
    done(allow ? WKPermissionDecisionGrant : WKPermissionDecisionDeny);
}
@end

typedef void * (^RustleStart)(NSString *, NSString *);
typedef void (^RustleFinish)(NSString *, NSString *, unsigned char);

API_AVAILABLE(macos(11.3))
@interface RustleTransfer : NSObject <WKDownloadDelegate>
@property(copy) RustleStart start;
@property(copy) RustleFinish finish;
@property(copy) NSString *source;
@property(copy) NSString *path;
@end

@implementation RustleTransfer
- (void)download:(WKDownload *)download
    decideDestinationUsingResponse:(NSURLResponse *)response
                 suggestedFilename:(NSString *)name
                 completionHandler:(void (^)(NSURL *))done {
    self.path = CFBridgingRelease(self.start(self.source, name.lastPathComponent));
    done(self.path ? [NSURL fileURLWithPath:self.path] : nil);
}
- (void)complete:(BOOL)ok {
    if (self.path)
        self.finish(self.source, self.path, ok);
    self.path = nil;
}
- (void)downloadDidFinish:(WKDownload *)download {
    [self complete:YES];
}
- (void)download:(WKDownload *)download didFailWithError:(NSError *)error resumeData:(NSData *)data {
    [self complete:NO];
}
@end

@interface RustleNavigation : RustleForwarder <WKNavigationDelegate>
@property(nonatomic, strong) NSHTTPURLResponse *failure;
@property(nonatomic, weak) WKWebView *view;
@property(nonatomic, copy) unsigned char (^permitted)(void);
@property(copy) RustleStart start;
@property(copy) RustleFinish finish;
@property(strong) NSURL *pdf;
@property(copy) NSString *normalAgent;
@property(strong) NSButton *saveButton;
@end
@implementation RustleNavigation
- (void)webView:(WKWebView *)v
    decidePolicyForNavigationAction:(WKNavigationAction *)action
                    decisionHandler:(void (^)(WKNavigationActionPolicy))done {
    [self.base webView:v
        decidePolicyForNavigationAction:action
                        decisionHandler:^(WKNavigationActionPolicy policy) {
                          if (policy == WKNavigationActionPolicyAllow && action.targetFrame.mainFrame) {
                              NSString *host = action.request.URL.host.lowercaseString;
                              BOOL canva = [host isEqual:@"canva.com"] || [host hasSuffix:@".canva.com"];
                              v.customUserAgent = canva ? nil : self.normalAgent;
                          }
                          done(policy);
                        }];
}
- (void)save:(NSURL *)url {
    WKWebView *v = self.view;
    if (!v || !self.permitted() || ![@[ @"https", @"http" ] containsObject:url.scheme] || url.user ||
        url.password || !url.host.length)
        return;
    if (@available(macOS 11.3, *)) {
        RustleTransfer *transfer = [RustleTransfer new];
        transfer.source = url.absoluteString;
        transfer.start = self.start;
        transfer.finish = self.finish;
        [v startDownloadUsingRequest:[NSURLRequest requestWithURL:url]
                   completionHandler:^(WKDownload *download) {
                     static char key;
                     objc_setAssociatedObject(download, &key, transfer,
                                              OBJC_ASSOCIATION_RETAIN_NONATOMIC);
                     download.delegate = transfer;
                   }];
    }
}
- (void)savePDF:(id)sender {
    if ([self.pdf isEqual:self.view.URL])
        [self save:self.pdf];
}
- (void)saveLink:(NSMenuItem *)item {
    WKWebView *v = self.view;
    NSURL *page = v.URL;
    if (!page || !self.permitted())
        return;
    NSPoint p = [item.representedObject pointValue];
    // Read in an isolated world and confirm the resolved address before a GET.
    [v callAsyncJavaScript:@"return document.elementFromPoint(x,y)?.closest('a[href]')?.href || ''"
                 arguments:@{@"x" : @(p.x / v.pageZoom), @"y" : @(p.y / v.pageZoom)}
                   inFrame:nil
            inContentWorld:WKContentWorld.defaultClientWorld
         completionHandler:^(id value, NSError *error) {
           if (error || ![page isEqual:v.URL] || ![value isKindOfClass:NSString.class] ||
               [value length] > 16384 || !v.window.isKeyWindow)
               return;
           NSURL *url = [NSURL URLWithString:value];
           if (!url.host || url.user || url.password ||
               ![@[ @"http", @"https" ] containsObject:url.scheme])
               return;
           NSAlert *box = [NSAlert new];
           box.messageText = [@"Скачать файл с " stringByAppendingString:url.host];
           box.informativeText = bounded(url.absoluteString);
           [box addButtonWithTitle:@"Отмена"];
           [box addButtonWithTitle:@"Скачать"];
           if ([box runModal] == NSAlertSecondButtonReturn && [v.URL isEqual:page])
               [self save:url];
         }];
}
- (void)menu:(NSNotification *)note {
    WKWebView *v = self.view;
    NSEvent *event = NSApp.currentEvent;
    if (!v.window.isKeyWindow || event.window != v.window || v.hiddenOrHasHiddenAncestor ||
        !self.permitted())
        return;
    NSPoint p = [v convertPoint:event.locationInWindow fromView:nil];
    if (!NSPointInRect(p, v.bounds))
        return;
    for (NSMenuItem *item in [(NSMenu *)note.object itemArray]) {
        if (![item.identifier isEqualToString:@"WKMenuItemIdentifierDownloadLinkedFile"])
            continue;
        if (!v.flipped)
            p.y = NSHeight(v.bounds) - p.y;
        item.target = self;
        item.action = @selector(saveLink:);
        item.representedObject = [NSValue valueWithPoint:p];
        return;
    }
}
- (void)webView:(WKWebView *)v
    decidePolicyForNavigationResponse:(WKNavigationResponse *)r
                      decisionHandler:(void (^)(WKNavigationResponsePolicy))done {
    if (r.forMainFrame) {
        NSHTTPURLResponse *http =
            [r.response isKindOfClass:NSHTTPURLResponse.class] ? (id)r.response : nil;
        self.pdf = [http.MIMEType isEqual:@"application/pdf"] ? http.URL : nil;
        self.failure = http.statusCode >= 400 && http.statusCode <= 599 ? http : nil;
    }
    [self.base webView:v decidePolicyForNavigationResponse:r decisionHandler:done];
}
- (void)webView:(WKWebView *)v didFinishNavigation:(WKNavigation *)nav {
    [self.base webView:v didFinishNavigation:nav];
    [self.saveButton removeFromSuperview];
    if ([self.pdf isEqual:v.URL] && self.permitted()) {
        NSButton *button = [NSButton buttonWithTitle:@"↓ Скачать PDF"
                                              target:self
                                              action:@selector(savePDF:)];
        [button sizeToFit];
        [button setFrameOrigin:NSMakePoint(
                                   NSWidth(v.bounds) - NSWidth(button.frame) - 16,
                                   v.flipped ? 12 : NSHeight(v.bounds) - NSHeight(button.frame) - 12)];
        button.autoresizingMask = NSViewMinXMargin | (v.flipped ? NSViewMaxYMargin : NSViewMinYMargin);
        self.saveButton = button;
        [v addSubview:button];
    }
    NSHTTPURLResponse *error = self.failure;
    self.failure = nil;
    if (!error || ![error.URL isEqual:v.URL])
        return;
    [v callAsyncJavaScript:
            @"const b=document.body;if(location.href===url && b && !b.children.length && "
            @"!b.textContent.trim()){const h=document.createElement('h1'); h.textContent='HTTP '+code; "
            @"b.append(h,'Сервер вернул ошибку без описания. Проверьте адрес или обновите страницу.');}"
                 arguments:@{@"url" : v.URL.absoluteString, @"code" : @(error.statusCode)}
                   inFrame:nil
            inContentWorld:WKContentWorld.defaultClientWorld
         completionHandler:nil];
}
@end

void rustle_panels(WKWebView *view, unsigned char (^permitted)(void), RustleStart start,
                   RustleFinish finish) {
    static char key;
    RustleUI *ui = [RustleUI new];
    ui.base = view.UIDelegate;
    ui.permitted = permitted;
    RustleNavigation *navigation = [RustleNavigation new];
    navigation.base = view.navigationDelegate;
    navigation.normalAgent = view.customUserAgent;
    navigation.view = view;
    navigation.permitted = permitted;
    navigation.start = start;
    navigation.finish = finish;
    [NSNotificationCenter.defaultCenter addObserver:navigation
                                           selector:@selector(menu:)
                                               name:NSMenuDidBeginTrackingNotification
                                             object:nil];
    objc_setAssociatedObject(view, &key, @[ ui, navigation ], OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    view.UIDelegate = ui;
    view.navigationDelegate = navigation;
}
