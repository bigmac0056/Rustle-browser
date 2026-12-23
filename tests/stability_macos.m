// Standalone QA, no Rustle profile, no signed-in pages or hardware access.
// clang -fobjc-arc -framework WebKit -framework Cocoa -framework AVFoundation tests/stability_macos.m -o
// /tmp/reader-qa
#import "../crates/rustle/src/web_panels.m"
// Exercise the link resolver and consent without making an external request.
@interface QANavigation : RustleNavigation
@property(nonatomic, strong) NSURL *requested;
@end
@implementation QANavigation
- (void)save:(NSURL *)url { self.requested = url; }
@end
@interface QAWindow : NSWindow
@end
@implementation QAWindow
- (BOOL)isKeyWindow {
    return YES;
}
@end
static WKWebView *web;
static NSWindow *window;
@interface QAOrigin : NSObject
@end
@implementation QAOrigin
- (BOOL)isMainFrame {
    return YES;
}
- (NSString *)host {
    return @"reader.example";
}
- (NSString *)protocol {
    return @"https";
}
- (NSInteger)port {
    return 443;
}
- (id)securityOrigin {
    return self;
}
@end
static AVAuthorizationStatus status;
static AVAuthorizationStatus mockStatus(id obj, SEL command, AVMediaType type) { return status; }
static NSModalResponse answer = NSAlertFirstButtonReturn;
static int dialogs;
static NSModalResponse mockAlert(id obj, SEL command) {
    ++dialogs;
    return answer;
}
static void until(BOOL (^done)(void)) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:20];
    while (!done() && end.timeIntervalSinceNow > 0)
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.02]];
    NSCAssert(done(), @"Timeout");
}
static id js(NSString *script) {
    __block BOOL finished = NO;
    __block id result;
    [web evaluateJavaScript:script
          completionHandler:^(id x, NSError *e) {
            NSCAssert(!e, @"JavaScript failed %@", e);
            result = x;
            finished = YES;
          }];
    until(^BOOL {
      return finished;
    });
    return result;
}
static void load(NSString *html) {
    [web loadHTMLString:html baseURL:[NSURL URLWithString:@"https://reader.example/"]];
    until(^BOOL {
      return !web.loading;
    });
}
static void reader(NSString *source, NSString *assertions) {
    NSString *script = [NSString stringWithContentsOfFile:@"crates/rustle/assets/reader.js"
                                                 encoding:NSUTF8StringEncoding
                                                    error:nil];
    NSCAssert(script, @"Run from project root");
    load([@"<meta http-equiv='Content-Security-Policy' content=\"default-src 'none'; style-src "
          @"'unsafe-inline'\">" stringByAppendingString:source]);
    js(@"const attach=Element.prototype.attachShadow; "
       @"Element.prototype.attachShadow=function(opts){return window.qa=attach.call(this,opts)}; true");
    js(script);
    if (![js(assertions) boolValue])
        NSLog(@"reader %@",
              js(@"[qa.querySelector('article>p')?.textContent.slice(0,60),qa.querySelectorAll('details "
                 @"table').length,qa.querySelector('article').childElementCount,qa.querySelector('"
                 @"article').textContent.slice(0,120)]"));
    NSCAssert([js(assertions) boolValue], @"Reader assertion failed %@", assertions);
    js(script);
    NSCAssert([js(@"!document.querySelector('dialog[open]')") boolValue], @"exit");
}
int main(int argc, const char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        window = [[QAWindow alloc] initWithContentRect:NSMakeRect(0, 0, 1022, 664)
                                             styleMask:NSWindowStyleMaskTitled
                                               backing:NSBackingStoreBuffered
                                                 defer:NO];
        WKWebViewConfiguration *config = [WKWebViewConfiguration new];
        config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
        web = [[WKWebView alloc] initWithFrame:window.contentView.bounds configuration:config];
        window.contentView = web;
        [window makeKeyAndOrderFront:nil];

        reader(@"<main><h1>Language</h1><table "
               @"class=infobox><tr><th>Creator</th><td><ul><li>Someone</li></ul></td></tr></"
               @"table><p>First <a href='/ref'>reference</a></p></main>",
               @"qa.querySelector('h1 + p a').href==='https://reader.example/ref' && "
               @"qa.querySelector('details th').textContent==='Creator' && qa.querySelector('details "
               @"li').textContent==='Someone'");
        reader(@"<article><h1>Recipe</h1><ol><li>Heat</li><li>Stir</li></ol><h2>Notes</h2><p><a "
               @"href='javascript:bad()'>Link</a></p></article>",
               @"qa.querySelectorAll('ol li').length===2 && !qa.querySelector('a[href]') && "
               @"qa.querySelector('h2').textContent==='Notes'");
        reader(@"<main><table><tr><td>Data</td></tr></table><pre>code</pre><blockquote>A "
               @"quote</blockquote></main>",
               @"qa.querySelector('article > table td').textContent==='Data' && "
               @"qa.querySelector('pre').textContent==='code' && !!qa.querySelector('blockquote')");
        puts("PASS Reader fixtures and exit");
        if (argc == 2) {
            NSString *wiki = [NSString stringWithContentsOfFile:@(argv[1])
                                                       encoding:NSUTF8StringEncoding
                                                          error:nil];
            NSCAssert(wiki.length > 100000, @"Missing fixture");
            reader(wiki, @"qa.querySelector('article > h1 + p')?.textContent.includes('Rust') && "
                         @"!!qa.querySelector('details table') && !qa.querySelector('article > li')");
            puts("PASS Wikipedia snapshot");
        }
        // Substitute only the modal response in this isolated test executable.
        method_setImplementation(class_getInstanceMethod(NSAlert.class, @selector(runModal)),
                                 (IMP)mockAlert);
        RustleUI *ui = [RustleUI new];
        web.UIDelegate = ui;
        load(@"<p>dialogs</p><iframe srcdoc='<p>frame</p>'></iframe>");
        until(^BOOL {
          return window.isKeyWindow;
        });
        for (NSString *target in @[ @"window", @"frames[0]" ]) {
            NSString *script =
                [NSString stringWithFormat:@"(()=>{const w=%@; w.alert('alert'); return w.confirm('ok') "
                                           @"&& w.prompt('text','value')==='value'})()",
                                           target];
            NSCAssert([js(script) boolValue], @"dialog result");
        }
        NSCAssert(dialogs == 6, @"dialog count");
        if (@available(macOS 12.0, *)) {
            method_setImplementation(
                class_getClassMethod(AVCaptureDevice.class, @selector(authorizationStatusForMediaType:)),
                (IMP)mockStatus);
            ui.permitted = ^unsigned char { return 1; };
            id origin = [QAOrigin new];
            for (NSNumber *state in @[
                     @(AVAuthorizationStatusNotDetermined), @(AVAuthorizationStatusAuthorized),
                     @(AVAuthorizationStatusDenied), @(AVAuthorizationStatusRestricted)
                 ]) {
                status = state.integerValue;
                for (NSNumber *choice in @[
                         @(NSAlertFirstButtonReturn), @(NSAlertSecondButtonReturn),
                         @(NSAlertFirstButtonReturn)
                     ]) {
                    answer = choice.integerValue;
                    __block WKPermissionDecision result = WKPermissionDecisionPrompt;
                    [ui webView:web
                        requestMediaCapturePermissionForOrigin:origin
                                              initiatedByFrame:origin
                                                          type:WKMediaCaptureTypeCamera
                                               decisionHandler:^(WKPermissionDecision d) {
                                                 result = d;
                                               }];
                    BOOL grant = answer == NSAlertSecondButtonReturn &&
                                 (status == AVAuthorizationStatusAuthorized ||
                                  status == AVAuthorizationStatusNotDetermined);
                    NSCAssert(result == (grant ? WKPermissionDecisionGrant : WKPermissionDecisionDeny),
                              @"camera");
                }
            }
            NSCAssert(dialogs == 18, @"repeat prompts");
            puts("PASS camera choices and system denials (mock)");
        }
        puts("PASS alert, confirm, prompt in main and child frames");
        QANavigation *navigation = [QANavigation new];
        navigation.view = web;
        navigation.permitted = ^unsigned char { return 1; };
        load(@"<a style='position:fixed;inset:0' href='/domains'><span>Reserved Domains</span></a>");
        NSMenuItem *item = [NSMenuItem new];
        item.representedObject = [NSValue valueWithPoint:NSMakePoint(10,10)];
        int before = dialogs;
        answer = NSAlertFirstButtonReturn;
        [navigation saveLink:item];
        until(^BOOL { return dialogs > before; });
        NSCAssert(!navigation.requested, @"Cancelled download");
        answer = NSAlertSecondButtonReturn;
        [navigation saveLink:item];
        until(^BOOL { return navigation.requested != nil; });
        NSCAssert([navigation.requested.absoluteString isEqual:@"https://reader.example/domains"], @"Link");
        navigation.requested = nil;
        navigation.pdf = web.URL;
        [navigation savePDF:nil];
        NSCAssert([navigation.requested isEqual:web.URL], @"PDF button");
        navigation.requested = nil;
        navigation.pdf = [NSURL URLWithString:@"https://reader.example/old.pdf"];
        [navigation savePDF:nil];
        NSCAssert(!navigation.requested, @"Stale PDF");
        puts("PASS linked file confirmation, cancellation and PDF target (mock transfer)");
    }
    return 0;
}
