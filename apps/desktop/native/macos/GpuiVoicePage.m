#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

/*
 CDXC:VoiceMode 2027-01-01 WHY:
 GPT-Live takes video over WebRTC only. WKWebView brings WebRTC with H.264, echo cancellation and macOS's own picker for what to share (getDisplayMedia), so the call's sound and screen live in one small page (live_page.html) instead of a WebRTC stack and a screen capture of our own. CEF cannot do it: an Alloy-style browser refuses getDisplayMedia.
 The page is a child of the call panel. It shows the shared screen's small picture there, takes no clicks and no keyboard, and goes nowhere else: it is the app's own text, and every navigation is refused.
 SEE-ALSO: apps/desktop/src/app/voice_agent/live_page.rs (the Rust side), native/macos/GpuiRemoteScreenWebView.m (the same shape for the remote screen).
*/
typedef void (*GhostexVoicePageHeard)(void *context, const char *message);

static NSString *const GhostexVoicePageChannel = @"voicePage";
/* Only names a secure origin, which the microphone needs; nothing is loaded from it. */
static NSString *const GhostexVoicePageOrigin = @"https://voice.ghostex.invalid/";

@interface GhostexVoicePage : WKWebView <WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler>
@property(nonatomic) GhostexVoicePageHeard heard;
@property(nonatomic) void *context;
@property(nonatomic) BOOL loaded;
@end

@implementation GhostexVoicePage

- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)message {
  if (self.heard != NULL && [message.body isKindOfClass:[NSString class]]) {
    self.heard(self.context, [(NSString *)message.body UTF8String]);
  }
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
  decisionHandler(self.loaded ? WKNavigationActionPolicyCancel : WKNavigationActionPolicyAllow);
  self.loaded = YES;
}

/* WebKit would ask a second time for what macOS already asks for Ghostex. */
- (void)webView:(WKWebView *)webView
    requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
                          initiatedByFrame:(WKFrameInfo *)frame
                                      type:(WKMediaCaptureType)type
                           decisionHandler:(void (^)(WKPermissionDecision))decisionHandler {
  decisionHandler(type == WKMediaCaptureTypeMicrophone ? WKPermissionDecisionGrant
                                                       : WKPermissionDecisionDeny);
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)webView {
  if (self.heard != NULL) {
    self.heard(self.context, "{\"type\":\"failed\",\"message\":\"The call's page stopped.\"}");
  }
}

- (BOOL)acceptsFirstResponder {
  return NO;
}

- (NSView *)hitTest:(NSPoint)point {
  return nil;
}

@end

void *GhostexGpuiVoicePageCreate(void *parentView, const char *html, GhostexVoicePageHeard heard,
                                 void *context) {
  NSView *parent = (__bridge NSView *)parentView;
  NSString *page = html == NULL ? nil : [NSString stringWithUTF8String:html];
  if (parent == nil || page == nil) {
    return NULL;
  }
  WKWebViewConfiguration *configuration = [[WKWebViewConfiguration alloc] init];
  configuration.mediaTypesRequiringUserActionForPlayback = WKAudiovisualMediaTypeNone;
  configuration.websiteDataStore = [WKWebsiteDataStore nonPersistentDataStore];
  // The call goes on while its panel is covered or its app is in the background.
  configuration.preferences.inactiveSchedulingPolicy = WKInactiveSchedulingPolicyNone;
  GhostexVoicePage *view = [[GhostexVoicePage alloc] initWithFrame:NSMakeRect(0, 0, 1, 1)
                                                     configuration:configuration];
  view.heard = heard;
  view.context = context;
  // Kept until Destroy takes it away again.
  [configuration.userContentController addScriptMessageHandler:view name:GhostexVoicePageChannel];
  view.navigationDelegate = view;
  view.UIDelegate = view;
  view.autoresizingMask = NSViewNotSizable;
  [view setValue:@NO forKey:@"drawsBackground"];
  [parent addSubview:view positioned:NSWindowAbove relativeTo:nil];
  [view loadHTMLString:page baseURL:[NSURL URLWithString:GhostexVoicePageOrigin]];
  return (__bridge_retained void *)view;
}

/* evaluateJavaScript counts as the user's own click, which getDisplayMedia asks for. */
void GhostexGpuiVoicePageEvaluate(void *handle, const char *script) {
  GhostexVoicePage *view = (__bridge GhostexVoicePage *)handle;
  [view evaluateJavaScript:[NSString stringWithUTF8String:script] completionHandler:nil];
}

void GhostexGpuiVoicePageSetFrame(void *handle, double x, double y, double width, double height) {
  GhostexVoicePage *view = (__bridge GhostexVoicePage *)handle;
  NSView *parent = view.superview;
  if (parent != nil && !parent.isFlipped) {
    y = NSHeight(parent.bounds) - y - height;
  }
  view.frame = NSMakeRect(x, y, width, height);
}

/* Ends the microphone and the screen capture with it. */
void GhostexGpuiVoicePageDestroy(void *handle) {
  GhostexVoicePage *view = (__bridge_transfer GhostexVoicePage *)handle;
  view.heard = NULL;
  view.navigationDelegate = nil;
  view.UIDelegate = nil;
  [view.configuration.userContentController
      removeScriptMessageHandlerForName:GhostexVoicePageChannel];
  [view setMicrophoneCaptureState:WKMediaCaptureStateNone completionHandler:nil];
  [view closeAllMediaPresentationsWithCompletionHandler:nil];
  [view stopLoading];
  [view removeFromSuperview];
}
