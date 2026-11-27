#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#include <stdlib.h>

@interface RIBrowser : NSObject <WKNavigationDelegate, WKUIDelegate>
@property WKWebView *view;
/// The GPUI view the page lives in, and the window's keyboard owner: it is the
/// responder that turns keystrokes into composer text.
@property NSView *parent;
@property NSMutableArray *results;
@property NSString *pending;
@property WKNavigation *navigation;
@property BOOL alive;
@property BOOL htmlPreview;
/// The local monitors that keep the keyboard with the composer; see
/// `watchKeyboard`.
@property id keyMonitor;
@property id clickMonitor;
@end

/// Whether `view` is `container` or sits inside it. WebKit keeps its content in
/// a scroll view below the `WKWebView`, and the first responder is that inner
/// view, never the one this bridge holds.
static BOOL RIContains(NSView *container, NSView *view) {
    for (NSView *candidate = view; candidate; candidate = candidate.superview) {
        if (candidate == container) return YES;
    }
    return NO;
}

static BOOL RIAllowed(NSString *address) {
    if ([address isEqualToString:@"about:blank"]) return YES;
    NSURL *url = [NSURL URLWithString:address];
    return url.host.length && ( [url.scheme.lowercaseString isEqualToString:@"https"] || [url.scheme.lowercaseString isEqualToString:@"http"] );
}

@implementation RIBrowser
/// Give the keyboard back to the GPUI view. A no-op when the page does not hold
/// it, so every path may call this without asking who owns the keyboard first.
- (void)returnKeyboard {
    NSWindow *window = self.view.window;
    if (!window || !self.parent) return;
    NSResponder *responder = window.firstResponder;
    if ([responder isKindOfClass:NSView.class] && RIContains(self.view, (NSView *)responder)) {
        [window makeFirstResponder:self.parent];
    }
}
/// Keep the keyboard with the composer, the only surface in this window where
/// the reader writes.
///
/// AppKit sends key events to the window's first responder, and GPUI makes its
/// view first responder only when the window opens. A page that claims first
/// responder — the reader clicking a link, an autofocused field, a script, an
/// agent `fill` — therefore keeps every later keystroke: the composer stops
/// taking text, space stops reaching the app, and a prompt that needs Enter to
/// send never leaves, which reads as the run never continuing. Nothing on
/// either side notices by itself, so the bridge does: a key press moves the
/// keyboard back before AppKit dispatches it, so the keystroke lands in the
/// composer rather than nowhere, and a click outside the page does the same.
///
/// The page is still clickable and scrollable with the pointer; only typing
/// belongs to the app. A reader who needs to type into a page opens it with
/// `Open`, which leaves the panel and gives them a real browser.
- (void)watchKeyboard {
    __weak RIBrowser *weak = self;
    self.keyMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown | NSEventMaskKeyUp handler:^NSEvent *(NSEvent *event) {
        RIBrowser *host = weak;
        if (host && event.window && event.window == host.view.window) [host returnKeyboard];
        return event;
    }];
    self.clickMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown handler:^NSEvent *(NSEvent *event) {
        RIBrowser *host = weak;
        NSWindow *window = event.window;
        if (!host || host.view.hidden || !window || window != host.view.window) return event;
        NSView *page = host.view;
        // The page fills its rectangle and covers nothing else. A click on it
        // is WebKit's to handle, and it may focus a field; a click anywhere
        // else is the reader coming back to the app, so hand the keyboard over
        // before GPUI sees it.
        NSPoint local = [page convertPoint:event.locationInWindow fromView:nil];
        if (page.hidden || !NSPointInRect(local, page.bounds)) [host returnKeyboard];
        return event;
    }];
}
- (void)finish:(NSString *)request result:(NSDictionary *)result error:(NSString *)error {
    // A command is done: the page no longer holds the keyboard, whether the
    // command focused a field, failed, or was answered without running.
    [self returnKeyboard];
    if (!self.alive || ![self.pending isEqualToString:request]) return;
    NSMutableDictionary *reply = [NSMutableDictionary dictionaryWithDictionary:result ?: @{}];
    reply[@"request_id"] = request;
    if (error) reply[@"error"] = error;
    [self.results addObject:reply];
    self.pending = nil;
    self.navigation = nil;
}
- (void)webView:(WKWebView *)view decidePolicyForNavigationAction:(WKNavigationAction *)action decisionHandler:(void (^)(WKNavigationActionPolicy))decision {
    BOOL allowed = RIAllowed(action.request.URL.absoluteString) && !action.shouldPerformDownload;
    if (self.htmlPreview && ![action.request.URL.absoluteString isEqualToString:@"about:blank"]) allowed = NO;
    if (!allowed && self.pending) [self finish:self.pending result:nil error:@"Navigation blocked: only HTTP(S) pages are allowed; downloads are disabled"];
    decision(allowed ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}
- (void)webView:(WKWebView *)view decidePolicyForNavigationResponse:(WKNavigationResponse *)response decisionHandler:(void (^)(WKNavigationResponsePolicy))decision {
    decision(response.canShowMIMEType ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
}
- (WKWebView *)webView:(WKWebView *)view createWebViewWithConfiguration:(WKWebViewConfiguration *)config forNavigationAction:(WKNavigationAction *)action windowFeatures:(WKWindowFeatures *)features {
    // Links targeting a new window stay in this panel. No separate windows.
    if (!self.htmlPreview && !action.targetFrame && RIAllowed(action.request.URL.absoluteString)) [view loadRequest:action.request];
    return nil;
}
- (void)webView:(WKWebView *)view didFinishNavigation:(WKNavigation *)navigation {
    if (navigation == self.navigation && self.pending) [self finish:self.pending result:@{@"ok": @YES} error:nil];
    if (self.alive) [self.results addObject:@{
        @"event": @"location", @"url": view.URL.absoluteString ?: @"about:blank",
        @"can_go_back": @(view.canGoBack), @"can_go_forward": @(view.canGoForward)
    }];
    // The page may autofocus a field while it loads. The reader is reading it,
    // not typing in it, so the composer keeps the keyboard.
    [self returnKeyboard];
}
- (void)webView:(WKWebView *)view didFailNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    if (navigation == self.navigation && self.pending) [self finish:self.pending result:nil error:error.localizedDescription];
}
- (void)webView:(WKWebView *)view didFailProvisionalNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    [self webView:view didFailNavigation:navigation withError:error];
}
// WebKit restarted the web content process: the view survives, the document in
// it does not. Queue the loss as its own event so the host can put back the page
// it was showing instead of leaving a blank view behind, and answer any command
// that was in flight rather than letting it run out its deadline.
- (void)webViewWebContentProcessDidTerminate:(WKWebView *)view {
    if (self.alive) [self.results addObject:@{@"event": @"terminated"}];
    if (self.pending) [self finish:self.pending result:nil error:@"Web content process terminated; the page is being restored, retry the command"];
    [self returnKeyboard];
}
// Never leave a remote-page dialog blocking agent commands.
- (void)webView:(WKWebView *)view runJavaScriptAlertPanelWithMessage:(NSString *)message initiatedByFrame:(WKFrameInfo *)frame completionHandler:(void (^)(void))completion { completion(); }
- (void)webView:(WKWebView *)view runJavaScriptConfirmPanelWithMessage:(NSString *)message initiatedByFrame:(WKFrameInfo *)frame completionHandler:(void (^)(BOOL))completion { completion(NO); }
- (void)webView:(WKWebView *)view runJavaScriptTextInputPanelWithPrompt:(NSString *)prompt defaultText:(NSString *)text initiatedByFrame:(WKFrameInfo *)frame completionHandler:(void (^)(NSString *))completion { completion(nil); }
@end

void *ri_browser_create(void *parent) {
    RIBrowser *host = [RIBrowser new];
    host.alive = YES;
    host.results = [NSMutableArray new];
    WKWebViewConfiguration *config = [WKWebViewConfiguration new];
    config.websiteDataStore = [WKWebsiteDataStore nonPersistentDataStore];
    config.preferences.javaScriptCanOpenWindowsAutomatically = NO;
    host.view = [[WKWebView alloc] initWithFrame:NSZeroRect configuration:config];
    host.view.hidden = YES;
    host.view.navigationDelegate = host;
    host.view.UIDelegate = host;
    host.parent = (__bridge NSView *)parent;
    [(__bridge NSView *)parent addSubview:host.view];
    [host watchKeyboard];
    [host returnKeyboard];
    return (__bridge_retained void *)host;
}
void ri_browser_destroy(void *pointer) {
    RIBrowser *host = (__bridge_transfer RIBrowser *)pointer;
    host.alive = NO;
    host.pending = nil;
    if (host.keyMonitor) [NSEvent removeMonitor:host.keyMonitor];
    if (host.clickMonitor) [NSEvent removeMonitor:host.clickMonitor];
    host.keyMonitor = nil;
    host.clickMonitor = nil;
    // Removing the first responder with the page would leave the window with no
    // view that accepts keys: the page must hand the keyboard back first.
    [host returnKeyboard];
    [host.view stopLoading];
    host.view.navigationDelegate = nil;
    host.view.UIDelegate = nil;
    [host.view removeFromSuperview];
}
void ri_browser_hide(void *pointer, bool hidden) {
    RIBrowser *host = (__bridge RIBrowser *)pointer;
    host.view.hidden = hidden;
    // A page hidden under a covered or closed panel keeps first responder
    // unless it resigns, and then every keystroke goes to a view nobody sees.
    if (hidden) [host returnKeyboard];
}
void ri_browser_frame(void *pointer, void *parent, double x, double top, double width, double height) {
    NSView *container = (__bridge NSView *)parent;
    double y = container.isFlipped ? top : container.bounds.size.height - top - height;
    ((__bridge RIBrowser *)pointer).view.frame = NSMakeRect(x, y, width, height);
}
void ri_browser_history(void *pointer, bool forward) {
    RIBrowser *host = (__bridge RIBrowser *)pointer;
    if (host.pending) return;
    host.htmlPreview = NO;
    if (forward && host.view.canGoForward) [host.view goForward];
    else if (!forward && host.view.canGoBack) [host.view goBack];
}
void ri_browser_load(void *pointer, const char *address) {
    NSString *url = [NSString stringWithUTF8String:address];
    if (RIAllowed(url)) [((__bridge RIBrowser *)pointer).view loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:url]]];
}
void ri_browser_cancel(void *pointer) {
    RIBrowser *host = (__bridge RIBrowser *)pointer;
    host.pending = nil;
    host.navigation = nil;
    [host.view stopLoading];
}
void ri_browser_command(void *pointer, const char *json, const char *source) {
    RIBrowser *host = (__bridge RIBrowser *)pointer;
    NSData *data = [[NSString stringWithUTF8String:json] dataUsingEncoding:NSUTF8StringEncoding];
    NSDictionary *command = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    NSString *request = command[@"request_id"];
    host.pending = request;
    NSString *action = command[@"action"];
    if ([action isEqualToString:@"navigate"]) {
        if (!RIAllowed(command[@"url"])) { [host finish:request result:nil error:@"Invalid URL"]; return; }
        host.htmlPreview = NO;
        host.navigation = [host.view loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:command[@"url"]]]];
    } else if ([action isEqualToString:@"render_html"]) {
        NSString *html = command[@"value"];
        if (![html isKindOfClass:NSString.class] || [html lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > 512 * 1024 || [html rangeOfString:[NSString stringWithFormat:@"%C", (unichar)0]].location != NSNotFound) {
            [host finish:request result:nil error:@"HTML is missing, too large or contains NUL"]; return;
        }
        // The first policy cannot be loosened by later markup. No host URL,
        // filesystem base, network resources, forms, frames or plugins.
        NSString *prefix = @"<!doctype html><meta charset='utf-8'><meta http-equiv='Content-Security-Policy' content=\"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'\">";
        host.htmlPreview = YES;
        host.navigation = [host.view loadHTMLString:[prefix stringByAppendingString:html] baseURL:nil];
    } else if ([action isEqualToString:@"screenshot"]) {
        [host.view takeSnapshotWithConfiguration:nil completionHandler:^(NSImage *image, NSError *error) {
            if (error || !image) { [host finish:request result:nil error:error.localizedDescription ?: @"Snapshot failed"]; return; }
            NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithData:image.TIFFRepresentation];
            NSData *png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
            if (!png || png.length > 8 * 1024 * 1024) { [host finish:request result:nil error:@"Screenshot exceeds 8 MiB or could not be encoded"]; return; }
            [host finish:request result:@{@"image": @{@"name": [NSString stringWithFormat:@"browser-%@.png", request], @"mime": @"image/png", @"data_b64": [png base64EncodedStringWithOptions:0]}} error:nil];
        }];
    } else {
        NSString *script = [NSString stringWithFormat:@"(%@)(%@)", [NSString stringWithUTF8String:source], [NSString stringWithUTF8String:json]];
        [host.view evaluateJavaScript:script completionHandler:^(id result, NSError *error) {
            if (error) { [host finish:request result:nil error:error.localizedDescription]; return; }
            NSData *encoded = [result isKindOfClass:NSString.class] ? [result dataUsingEncoding:NSUTF8StringEncoding] : nil;
            NSDictionary *reply = encoded ? [NSJSONSerialization JSONObjectWithData:encoded options:0 error:nil] : nil;
            [host finish:request result:reply error:reply ? nil : @"Page returned an invalid result"];
        }];
    }
}
char *ri_browser_poll(void *pointer) {
    RIBrowser *host = (__bridge RIBrowser *)pointer;
    if (!host.results.count) return NULL;
    NSDictionary *result = host.results.firstObject;
    [host.results removeObjectAtIndex:0];
    NSData *data = [NSJSONSerialization dataWithJSONObject:result options:0 error:nil];
    return data ? strdup([[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding].UTF8String) : NULL;
}
void ri_browser_free(char *pointer) { free(pointer); }
