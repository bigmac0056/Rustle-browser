#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>

int main(int argc,char **argv) {
    @autoreleasepool {
        if (argc != 2) return 2;
        int port = atoi(argv[1]);
        if (port < 1024 || port > 65535) return 2;
        [NSApplication sharedApplication];
        WKWebViewConfiguration *config = [WKWebViewConfiguration new];
        config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
        WKWebView *view = [[WKWebView alloc] initWithFrame:NSMakeRect(0,0,800,600) configuration:config];
        NSString *url = [NSString stringWithFormat:@"http://localhost:%d/overlap.html",port];
        [view loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:url]]];
        for (int i=0;i<150;i++) {
            [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
            if ([view.title hasPrefix:@"{"]) {
                puts(view.title.UTF8String);
                return 0;
            }
        }
        return 1;
    }
}
