// Standalone macOS WebKit auxiliary surface process for Kettu (plugin marketplace views,
// HTML GenUI cards, and interactive/captured Artifacts).
//
// Build (owned by the desktop build script):
//   clang -fobjc-arc -fblocks -framework AppKit -framework WebKit -framework Foundation \
//     native/desktop/web-surface/macos.m -o <out>
//
// Protocol invariants:
// - stdout is written exclusively through kettu_write().
// - Never log titles, HTML documents, bootstrap scripts, or JS messages.
// - Isolated ephemeral WKWebsiteDataStore, DFA WKContentRuleList offline firewall,
//   strict navigation/subframe allowlist (about:blank, about:srcdoc, data:, blob:),
//   all-frame lockdown script, and main-frame-only bootstrap + message bridge.

#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>

#include <dispatch/dispatch.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "surface.h"

enum {
  KETTU_FRAME_MESSAGE = 1,
  KETTU_FRAME_READY = 2,
  KETTU_FRAME_ERROR = 3,
  KETTU_FRAME_PNG = 4,
  KETTU_FRAME_CLOSED = 5,
};

enum {
  KETTU_CMD_EOF = 0,
  KETTU_CMD_FOCUS = 1,
  KETTU_CMD_EVAL = 2,
  KETTU_CMD_RELOAD = 3,
};

static const uint32_t KETTU_DEFAULT_WIDTH = 1120;
static const uint32_t KETTU_DEFAULT_HEIGHT = 760;
static const uint32_t KETTU_MIN_WIDTH = 480;
static const uint32_t KETTU_MIN_HEIGHT = 340;
static const uint32_t KETTU_MAX_WINDOW_DIM = 4096;
static const uint32_t KETTU_CAPTURE_MIN_DIM = 120;
static const uint32_t KETTU_CAPTURE_MAX_WIDTH = 1600;
static const uint32_t KETTU_CAPTURE_MAX_HEIGHT = 2400;

static const size_t KETTU_MAX_DOCUMENT_BYTES = 12U * 1024U * 1024U;
static const size_t KETTU_MAX_WEB_MESSAGE_BYTES = 2U * 1024U * 1024U;
static const size_t KETTU_MAX_CAPTURE_PNG_BYTES = 6U * 1024U * 1024U;
static const NSUInteger KETTU_MAX_QUEUED_EVALS = 128;

static const NSTimeInterval KETTU_CAPTURE_TOTAL_TIMEOUT_SEC = 12.0;
static const NSTimeInterval KETTU_CAPTURE_READY_MAX_WAIT_SEC = 5.0;
static const NSTimeInterval KETTU_CAPTURE_POLL_INTERVAL_SEC = 0.05;
static const NSTimeInterval KETTU_CAPTURE_PAINT_SETTLE_SEC = 0.15;

static const char *const KETTU_ERR_UNAVAILABLE = "agent_unavailable";
static const char *const KETTU_ERR_FAILED = "request_failed";

// WebKit DFA content blocker rules: block all URLs except data:, blob:, about:blank, about:srcdoc.
// Avoids lookahead and alternation so WebKit's DFA compiler accepts it on every macOS version.
static NSString *const KETTU_OFFLINE_CONTENT_RULES =
    @"["
     "{\"trigger\":{\"url-filter\":\".*\"},\"action\":{\"type\":\"block\"}},"
     "{\"trigger\":{\"url-filter\":\"^data:\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
     "{\"trigger\":{\"url-filter\":\"^blob:\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
     "{\"trigger\":{\"url-filter\":\"^about:blank$\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
     "{\"trigger\":{\"url-filter\":\"^about:blank#\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
     "{\"trigger\":{\"url-filter\":\"^about:srcdoc$\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
     "{\"trigger\":{\"url-filter\":\"^about:srcdoc#\"},\"action\":{\"type\":\"ignore-previous-rules\"}}"
     "]";

// Injected at document-start into ALL frames (main + sandboxed iframes).
// Mirrors the WebView2 offline lockdown script and strips window.webkit from non-main frames so
// plugin/artifact code inside sandboxed iframes can never reach the native bridge.
static NSString *const KETTU_OFFLINE_LOCKDOWN_JS =
    @"(function () {\n"
     "  'use strict';\n"
     "  function disableProp(target, prop) {\n"
     "    if (!target) return;\n"
     "    try {\n"
     "      Object.defineProperty(target, prop, {\n"
     "        value: undefined,\n"
     "        writable: false,\n"
     "        enumerable: false,\n"
     "        configurable: false\n"
     "      });\n"
     "    } catch (_) {}\n"
     "  }\n"
     "  var isSubframe = false;\n"
     "  try { isSubframe = (window !== window.top); } catch (_) { isSubframe = true; }\n"
     "  if (isSubframe) {\n"
     "    disableProp(globalThis, 'webkit');\n"
     "  }\n"
     "  var globalDisabled = [\n"
     "    'RTCPeerConnection',\n"
     "    'webkitRTCPeerConnection',\n"
     "    'mozRTCPeerConnection',\n"
     "    'RTCDataChannel',\n"
     "    'RTCSessionDescription',\n"
     "    'RTCIceCandidate',\n"
     "    'WebSocket',\n"
     "    'WebTransport',\n"
     "    'EventSource',\n"
     "    'SharedWorker',\n"
     "    'ServiceWorkerContainer',\n"
     "    'showOpenFilePicker',\n"
     "    'showSaveFilePicker',\n"
     "    'showDirectoryPicker',\n"
     "    'FileSystemFileHandle',\n"
     "    'FileSystemDirectoryHandle',\n"
     "    'FileSystemWritableFileStream'\n"
     "  ];\n"
     "  for (var i = 0; i < globalDisabled.length; i++) {\n"
     "    disableProp(globalThis, globalDisabled[i]);\n"
     "  }\n"
     "  var navDisabled = [\n"
     "    'sendBeacon',\n"
     "    'mediaDevices',\n"
     "    'usb',\n"
     "    'hid',\n"
     "    'serial',\n"
     "    'bluetooth',\n"
     "    'geolocation',\n"
     "    'credentials',\n"
     "    'serviceWorker',\n"
     "    'share'\n"
     "  ];\n"
     "  var navProto = typeof Navigator !== 'undefined' ? Navigator.prototype : null;\n"
     "  for (var j = 0; j < navDisabled.length; j++) {\n"
     "    disableProp(navProto, navDisabled[j]);\n"
     "    if (typeof navigator !== 'undefined') {\n"
     "      disableProp(navigator, navDisabled[j]);\n"
     "    }\n"
     "  }\n"
     "  function isAllowedResourceUrl(raw) {\n"
     "    if (typeof raw !== 'string') return false;\n"
     "    var s = raw.trim().toLowerCase();\n"
     "    return s.indexOf('data:') === 0 || s.indexOf('blob:') === 0;\n"
     "  }\n"
     "  if (typeof globalThis.fetch === 'function') {\n"
     "    var origFetch = globalThis.fetch.bind(globalThis);\n"
     "    try {\n"
     "      Object.defineProperty(globalThis, 'fetch', {\n"
     "        value: function (input, init) {\n"
     "          var url = typeof input === 'string' ? input : (input && typeof input.url === 'string' ? input.url : '');\n"
     "          if (!isAllowedResourceUrl(url)) {\n"
     "            return Promise.reject(new TypeError('Blocked offline resource request'));\n"
     "          }\n"
     "          return origFetch(input, init);\n"
     "        },\n"
     "        writable: false,\n"
     "        configurable: false\n"
     "      });\n"
     "    } catch (_) {}\n"
     "  }\n"
     "  if (typeof XMLHttpRequest !== 'undefined' && XMLHttpRequest.prototype && typeof XMLHttpRequest.prototype.open === 'function') {\n"
     "    var origOpen = XMLHttpRequest.prototype.open;\n"
     "    try {\n"
     "      Object.defineProperty(XMLHttpRequest.prototype, 'open', {\n"
     "        value: function (method, url) {\n"
     "          if (!isAllowedResourceUrl(String(url))) {\n"
     "            throw new Error('Blocked offline XMLHttpRequest');\n"
     "          }\n"
     "          return origOpen.apply(this, arguments);\n"
     "        },\n"
     "        writable: false,\n"
     "        configurable: false\n"
     "      });\n"
     "    } catch (_) {}\n"
     "  }\n"
     "})();";

// Injected at document-start into the main frame in capture mode only.
// Tracks document.fonts.ready, iframe load events (including opaque-origin sandboxed srcdoc
// iframes via DOM 'load' events), and two animation frames so offscreen snapshots do not race
// font loading or iframe painting.
static NSString *const KETTU_CAPTURE_TRACKER_JS =
    @"(function () {\n"
     "  'use strict';\n"
     "  var pendingFrames = new Set();\n"
     "  var settled = false;\n"
     "  function trackFrame(el) {\n"
     "    if (!el || el.tagName !== 'IFRAME' || el.__kettuTracked) return;\n"
     "    el.__kettuTracked = true;\n"
     "    var alreadyLoaded = false;\n"
     "    try {\n"
     "      if (el.contentDocument && el.contentDocument.readyState === 'complete' && el.getAttribute('srcdoc') == null && !el.getAttribute('src')) {\n"
     "        alreadyLoaded = true;\n"
     "      }\n"
     "    } catch (_) {}\n"
     "    if (alreadyLoaded) return;\n"
     "    pendingFrames.add(el);\n"
     "    var finish = function () {\n"
     "      pendingFrames.delete(el);\n"
     "    };\n"
     "    el.addEventListener('load', finish, { once: true });\n"
     "    el.addEventListener('error', finish, { once: true });\n"
     "  }\n"
     "  function scan(root) {\n"
     "    if (!root) return;\n"
     "    if (root.tagName === 'IFRAME') trackFrame(root);\n"
     "    if (typeof root.querySelectorAll === 'function') {\n"
     "      var list = root.querySelectorAll('iframe');\n"
     "      for (var i = 0; i < list.length; i++) trackFrame(list[i]);\n"
     "    }\n"
     "  }\n"
     "  try {\n"
     "    var obs = new MutationObserver(function (mutations) {\n"
     "      for (var i = 0; i < mutations.length; i++) {\n"
     "        var added = mutations[i].addedNodes;\n"
     "        for (var j = 0; j < added.length; j++) scan(added[j]);\n"
     "      }\n"
     "    });\n"
     "    obs.observe(document, { childList: true, subtree: true });\n"
     "  } catch (_) {}\n"
     "  function waitFramesAndFonts() {\n"
     "    if (settled) return;\n"
     "    scan(document);\n"
     "    var fontPromise = (document.fonts && document.fonts.ready) ? document.fonts.ready.catch(function () {}) : Promise.resolve();\n"
     "    var deadline = Date.now() + 4000;\n"
     "    function check() {\n"
     "      if (settled) return;\n"
     "      scan(document);\n"
     "      var subFontsPending = false;\n"
     "      var iframes = document.querySelectorAll('iframe');\n"
     "      for (var i = 0; i < iframes.length; i++) {\n"
     "        try {\n"
     "          var fd = iframes[i].contentDocument;\n"
     "          if (fd && fd.readyState !== 'complete') { subFontsPending = true; break; }\n"
     "          if (fd && fd.fonts && fd.fonts.status === 'loading') { subFontsPending = true; break; }\n"
     "        } catch (_) {}\n"
     "      }\n"
     "      if ((pendingFrames.size === 0 && !subFontsPending) || Date.now() >= deadline) {\n"
     "        settled = true;\n"
     "        requestAnimationFrame(function () {\n"
     "          requestAnimationFrame(function () {\n"
     "            globalThis.__kettuCaptureDone = true;\n"
     "          });\n"
     "        });\n"
     "        return;\n"
     "      }\n"
     "      setTimeout(check, 40);\n"
     "    }\n"
     "    fontPromise.then(check);\n"
     "  }\n"
     "  if (document.readyState === 'complete') {\n"
     "    waitFramesAndFonts();\n"
     "  } else {\n"
     "    window.addEventListener('load', waitFramesAndFonts, { once: true });\n"
     "  }\n"
     "})();";

static BOOL KettuHasAsciiPrefixIgnoreCase(NSString *value, NSString *prefix) {
  if (!value || !prefix || value.length < prefix.length) return NO;
  return [value compare:prefix
                options:NSCaseInsensitiveSearch
                  range:NSMakeRange(0, prefix.length)] == NSOrderedSame;
}

static BOOL KettuIsAllowedTopLevelURL(NSURL *url) {
  if (!url) return YES;
  NSString *str = url.absoluteString;
  if (!str || str.length == 0) return YES;
  return [str caseInsensitiveCompare:@"about:blank"] == NSOrderedSame;
}

static BOOL KettuIsAllowedSubframeURL(NSURL *url) {
  if (!url) return NO;
  NSString *str = url.absoluteString;
  if (!str || str.length == 0) return NO;
  return [str caseInsensitiveCompare:@"about:blank"] == NSOrderedSame ||
         KettuHasAsciiPrefixIgnoreCase(str, @"about:blank#") ||
         [str caseInsensitiveCompare:@"about:srcdoc"] == NSOrderedSame ||
         KettuHasAsciiPrefixIgnoreCase(str, @"about:srcdoc#") ||
         KettuHasAsciiPrefixIgnoreCase(str, @"data:") ||
         KettuHasAsciiPrefixIgnoreCase(str, @"blob:");
}

static BOOL KettuIsSubframeAnchorURL(NSURL *url) {
  if (!url) return NO;
  NSString *str = url.absoluteString;
  if (!str || str.length == 0) return NO;
  return KettuHasAsciiPrefixIgnoreCase(str, @"about:srcdoc#") ||
         KettuHasAsciiPrefixIgnoreCase(str, @"about:blank#");
}

static void KettuActivateApp(void) {
  if (@available(macOS 14.0, *)) {
    [NSApp activate];
  } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    [NSApp activateIgnoringOtherApps:YES];
#pragma clang diagnostic pop
  }
}

static BOOL KettuIsPolicyOrCancelError(NSError *error) {
  if (!error) return NO;
  if ([error.domain isEqualToString:NSURLErrorDomain] && error.code == NSURLErrorCancelled) {
    return YES;
  }
  if ([error.domain isEqualToString:@"WebKitErrorDomain"] && error.code == 102) {
    return YES;
  }
  return NO;
}

static uint32_t KettuClampU32(uint32_t value, uint32_t minVal, uint32_t maxVal) {
  if (value < minVal) return minVal;
  if (value > maxVal) return maxVal;
  return value;
}

static BOOL KettuHasValidPngSignature(NSData *data) {
  static const uint8_t kPngSig[8] = {0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A};
  if (!data || data.length < 24 || data.length > KETTU_MAX_CAPTURE_PNG_BYTES) return NO;
  return memcmp(data.bytes, kPngSig, sizeof(kPngSig)) == 0;
}

static NSData *KettuRenderExactPngData(NSImage *image, uint32_t width, uint32_t height) {
  if (!image || width == 0 || height == 0) return nil;
  NSBitmapImageRep *rep = [[NSBitmapImageRep alloc]
      initWithBitmapDataPlanes:NULL
                    pixelsWide:(NSInteger)width
                    pixelsHigh:(NSInteger)height
                 bitsPerSample:8
               samplesPerPixel:4
                      hasAlpha:YES
                      isPlanar:NO
                colorSpaceName:NSCalibratedRGBColorSpace
                   bytesPerRow:0
                  bitsPerPixel:0];
  if (!rep) return nil;
  rep.size = NSMakeSize((CGFloat)width, (CGFloat)height);

  [NSGraphicsContext saveGraphicsState];
  NSGraphicsContext *ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
  if (!ctx) {
    [NSGraphicsContext restoreGraphicsState];
    return nil;
  }
  [NSGraphicsContext setCurrentContext:ctx];
  ctx.imageInterpolation = NSImageInterpolationHigh;
  NSRect rect = NSMakeRect(0, 0, (CGFloat)width, (CGFloat)height);
  [[NSColor clearColor] setFill];
  NSRectFill(rect);
  [image drawInRect:rect
           fromRect:NSZeroRect
          operation:NSCompositingOperationCopy
           fraction:1.0];
  [ctx flushGraphics];
  [NSGraphicsContext restoreGraphicsState];

  NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
  if (!KettuHasValidPngSignature(png)) return nil;
  return png;
}

// Weak proxy breaks the strong retain cycle between WKUserContentController and its handler.
@interface KettuWeakScriptHandler : NSObject <WKScriptMessageHandler>
@property (nonatomic, weak) id<WKScriptMessageHandler> target;
- (instancetype)initWithTarget:(id<WKScriptMessageHandler>)target;
@end

@implementation KettuWeakScriptHandler
- (instancetype)initWithTarget:(id<WKScriptMessageHandler>)target {
  self = [super init];
  if (self) {
    _target = target;
  }
  return self;
}

- (void)userContentController:(WKUserContentController *)userContentController
      didReceiveScriptMessage:(WKScriptMessage *)message {
  id<WKScriptMessageHandler> strongTarget = self.target;
  if (strongTarget) {
    [strongTarget userContentController:userContentController didReceiveScriptMessage:message];
  }
}
@end

// Hardened WKWebView subclass: rejects external drag-and-drop and strips default browser context
// menu items (Inspect Element, Reload, Download Linked File, Open in New Window).
@interface KettuSurfaceWebView : WKWebView
@end

@implementation KettuSurfaceWebView
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)sender {
  (void)sender;
  return NSDragOperationNone;
}

- (NSDragOperation)draggingUpdated:(id<NSDraggingInfo>)sender {
  (void)sender;
  return NSDragOperationNone;
}

- (BOOL)performDragOperation:(id<NSDraggingInfo>)sender {
  (void)sender;
  return NO;
}

- (void)willOpenMenu:(NSMenu *)menu withEvent:(NSEvent *)event {
  (void)event;
  [menu removeAllItems];
}
@end

@interface KettuSurfaceController : NSObject <
    NSApplicationDelegate,
    NSWindowDelegate,
    WKNavigationDelegate,
    WKUIDelegate,
    WKScriptMessageHandler>

@property (nonatomic, assign) BOOL captureMode;
@property (nonatomic, assign) uint32_t surfaceWidth;
@property (nonatomic, assign) uint32_t surfaceHeight;
@property (nonatomic, copy) NSString *initialTitle;
@property (nonatomic, copy) NSString *initialDocument;
@property (nonatomic, copy) NSString *bootstrapScript;

@property (nonatomic, strong) NSWindow *window;
@property (nonatomic, strong) KettuSurfaceWebView *webView;
@property (nonatomic, strong) WKUserContentController *contentController;
@property (nonatomic, strong) NSURL *ruleStoreDirURL;
@property (nonatomic, strong) NSMutableArray<NSString *> *queuedEvals;

@property (nonatomic, assign) BOOL initialLoadPending;
@property (nonatomic, assign) BOOL pageReady;
@property (nonatomic, assign) BOOL closing;
@property (nonatomic, assign) BOOL closedSent;
@property (nonatomic, assign) BOOL terminalSent;
@property (nonatomic, assign) BOOL captureInProgress;
@property (nonatomic, assign) int exitCode;
@property (nonatomic, assign) uint64_t loadGeneration;

@property (nonatomic, strong) dispatch_source_t sigTermSource;
@property (nonatomic, strong) dispatch_source_t sigIntSource;

- (instancetype)initWithConfig:(const KettuSurface *)config;
- (void)cleanupTempStore;
- (void)handleHostClose;
- (void)handleHostFocus;
- (void)handleHostEval:(const char *)jsUtf8;
- (void)handleHostReloadWithTitle:(const char *)titleUtf8 document:(const char *)docUtf8;

@end

static void *KettuReaderThreadMain(void *arg) {
  KettuSurfaceController *controller = (__bridge_transfer KettuSurfaceController *)arg;
  for (;;) {
    char *title = NULL;
    char *payload = NULL;
    int cmd = kettu_read(&title, &payload);
    if (cmd == KETTU_CMD_EOF) {
      free(title);
      free(payload);
      dispatch_async(dispatch_get_main_queue(), ^{
        [controller handleHostClose];
      });
      break;
    }
    if (cmd == KETTU_CMD_FOCUS) {
      free(title);
      free(payload);
      dispatch_async(dispatch_get_main_queue(), ^{
        [controller handleHostFocus];
      });
      continue;
    }
    if (cmd == KETTU_CMD_EVAL) {
      dispatch_async(dispatch_get_main_queue(), ^{
        [controller handleHostEval:payload];
        free(title);
        free(payload);
      });
      continue;
    }
    if (cmd == KETTU_CMD_RELOAD) {
      dispatch_async(dispatch_get_main_queue(), ^{
        [controller handleHostReloadWithTitle:title document:payload];
        free(title);
        free(payload);
      });
      continue;
    }
    free(title);
    free(payload);
  }
  return NULL;
}

@implementation KettuSurfaceController

- (instancetype)initWithConfig:(const KettuSurface *)config {
  self = [super init];
  if (!self) return nil;

  _captureMode = (config->capture != 0);
  uint32_t rawW = config->width ? config->width : KETTU_DEFAULT_WIDTH;
  uint32_t rawH = config->height ? config->height : KETTU_DEFAULT_HEIGHT;
  if (_captureMode) {
    _surfaceWidth = KettuClampU32(rawW, KETTU_CAPTURE_MIN_DIM, KETTU_CAPTURE_MAX_WIDTH);
    _surfaceHeight = KettuClampU32(rawH, KETTU_CAPTURE_MIN_DIM, KETTU_CAPTURE_MAX_HEIGHT);
  } else {
    _surfaceWidth = KettuClampU32(rawW, KETTU_MIN_WIDTH, KETTU_MAX_WINDOW_DIM);
    _surfaceHeight = KettuClampU32(rawH, KETTU_MIN_HEIGHT, KETTU_MAX_WINDOW_DIM);
  }

  if (config->title && config->title[0] != '\0') {
    _initialTitle = [NSString stringWithUTF8String:config->title] ?: @"Oinas";
  } else {
    _initialTitle = @"Oinas";
  }
  if (config->document && config->document[0] != '\0') {
    _initialDocument = [NSString stringWithUTF8String:config->document];
  }
  if (config->bootstrap && config->bootstrap[0] != '\0') {
    _bootstrapScript = [NSString stringWithUTF8String:config->bootstrap];
  }

  _queuedEvals = [NSMutableArray array];
  _exitCode = 0;
  return self;
}

#pragma mark - Framed Output (Main Thread Only)

- (BOOL)writeFrame:(uint8_t)kind data:(const void *)data len:(size_t)len {
  int ok = kettu_write(kind, data, len);
  if (!ok && !self.closing) {
    [self shutdownWithExitCode:0 emitClosed:NO];
  }
  return ok != 0;
}

- (void)sendErrorAndStop:(const char *)code {
  if (self.terminalSent) return;
  self.terminalSent = YES;
  self.closing = YES;
  if (code) {
    (void)kettu_write(KETTU_FRAME_ERROR, code, strlen(code));
  }
  [self shutdownWithExitCode:1 emitClosed:NO];
}

- (void)sendClosedOnce {
  if (self.closedSent || self.captureMode) return;
  self.closedSent = YES;
  self.terminalSent = YES;
  (void)kettu_write(KETTU_FRAME_CLOSED, NULL, 0);
}

- (void)stopRunLoop {
  [NSApp stop:nil];
  NSEvent *wakeup = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                       location:NSZeroPoint
                                  modifierFlags:0
                                      timestamp:0
                                   windowNumber:0
                                        context:nil
                                        subtype:0
                                          data1:0
                                          data2:0];
  if (wakeup) {
    [NSApp postEvent:wakeup atStart:YES];
  }
}

- (void)teardownWebView {
  if (self.contentController) {
    if (!self.captureMode) {
      [self.contentController removeScriptMessageHandlerForName:@"kettu"];
    }
    [self.contentController removeAllUserScripts];
    [self.contentController removeAllContentRuleLists];
  }
  if (self.webView) {
    self.webView.navigationDelegate = nil;
    self.webView.UIDelegate = nil;
    [self.webView stopLoading];
    [self.webView removeFromSuperview];
    self.webView = nil;
  }
  self.contentController = nil;
  if (self.window) {
    self.window.delegate = nil;
    [self.window orderOut:nil];
    self.window = nil;
  }
}

- (void)cleanupTempStore {
  if (self.ruleStoreDirURL) {
    [[NSFileManager defaultManager] removeItemAtURL:self.ruleStoreDirURL error:nil];
    self.ruleStoreDirURL = nil;
  }
}

- (void)shutdownWithExitCode:(int)code emitClosed:(BOOL)emitClosed {
  self.exitCode = code;
  self.closing = YES;
  if (self.sigTermSource) {
    dispatch_source_cancel(self.sigTermSource);
    self.sigTermSource = nil;
  }
  if (self.sigIntSource) {
    dispatch_source_cancel(self.sigIntSource);
    self.sigIntSource = nil;
  }
  if (emitClosed) {
    [self sendClosedOnce];
  }
  [self teardownWebView];
  [self cleanupTempStore];
  [self stopRunLoop];
}

#pragma mark - App Menu & Signals

- (void)installMinimalMenu {
  NSMenu *mainMenu = [[NSMenu alloc] init];

  NSMenuItem *appItem = [[NSMenuItem alloc] init];
  NSMenu *appMenu = [[NSMenu alloc] init];
  [appMenu addItemWithTitle:@"Close Window"
                     action:@selector(performClose:)
              keyEquivalent:@"w"];
  appItem.submenu = appMenu;
  [mainMenu addItem:appItem];

  NSMenuItem *editItem = [[NSMenuItem alloc] init];
  NSMenu *editMenu = [[NSMenu alloc] initWithTitle:@"Edit"];
  [editMenu addItemWithTitle:@"Undo" action:@selector(undo:) keyEquivalent:@"z"];
  [editMenu addItemWithTitle:@"Redo" action:@selector(redo:) keyEquivalent:@"Z"];
  [editMenu addItem:[NSMenuItem separatorItem]];
  [editMenu addItemWithTitle:@"Cut" action:@selector(cut:) keyEquivalent:@"x"];
  [editMenu addItemWithTitle:@"Copy" action:@selector(copy:) keyEquivalent:@"c"];
  [editMenu addItemWithTitle:@"Paste" action:@selector(paste:) keyEquivalent:@"v"];
  [editMenu addItemWithTitle:@"Select All" action:@selector(selectAll:) keyEquivalent:@"a"];
  editItem.submenu = editMenu;
  [mainMenu addItem:editItem];

  NSApp.mainMenu = mainMenu;
}

- (void)installSignalHandlers {
  signal(SIGTERM, SIG_IGN);
  signal(SIGINT, SIG_IGN);
  __weak typeof(self) weakSelf = self;

  self.sigTermSource =
      dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGTERM, 0, dispatch_get_main_queue());
  dispatch_source_set_event_handler(self.sigTermSource, ^{
    [weakSelf shutdownWithExitCode:0 emitClosed:!weakSelf.captureMode];
  });
  dispatch_resume(self.sigTermSource);

  self.sigIntSource =
      dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGINT, 0, dispatch_get_main_queue());
  dispatch_source_set_event_handler(self.sigIntSource, ^{
    [weakSelf shutdownWithExitCode:0 emitClosed:!weakSelf.captureMode];
  });
  dispatch_resume(self.sigIntSource);
}

#pragma mark - WebView & Window Setup

- (void)setupWindowAndWebView {
  if (!self.initialDocument || self.initialDocument.length == 0) {
    [self sendErrorAndStop:KETTU_ERR_FAILED];
    return;
  }

  WKWebViewConfiguration *wvConfig = [[WKWebViewConfiguration alloc] init];
  wvConfig.websiteDataStore = [WKWebsiteDataStore nonPersistentDataStore];
  wvConfig.suppressesIncrementalRendering = self.captureMode;
  wvConfig.mediaTypesRequiringUserActionForPlayback = WKAudiovisualMediaTypeAll;

  WKPreferences *prefs = wvConfig.preferences;
  prefs.javaScriptCanOpenWindowsAutomatically = NO;
  if (@available(macOS 10.15, *)) {
    prefs.fraudulentWebsiteWarningEnabled = NO;
  }
  if (@available(macOS 12.3, *)) {
    prefs.elementFullscreenEnabled = NO;
  }

  WKUserContentController *ucc = [[WKUserContentController alloc] init];
  self.contentController = ucc;

  // 1. All-frame offline & iframe isolation lockdown at document-start.
  WKUserScript *lockdown =
      [[WKUserScript alloc] initWithSource:KETTU_OFFLINE_LOCKDOWN_JS
                             injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                          forMainFrameOnly:NO];
  [ucc addUserScript:lockdown];

  // 2. Capture readiness tracker (main frame only, capture mode only).
  if (self.captureMode) {
    WKUserScript *tracker =
        [[WKUserScript alloc] initWithSource:KETTU_CAPTURE_TRACKER_JS
                               injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                            forMainFrameOnly:YES];
    [ucc addUserScript:tracker];
  }

  // 3. Host bootstrap script (main frame only, document-start).
  if (!self.captureMode && self.bootstrapScript && self.bootstrapScript.length > 0) {
    WKUserScript *bootstrap =
        [[WKUserScript alloc] initWithSource:self.bootstrapScript
                               injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                            forMainFrameOnly:YES];
    [ucc addUserScript:bootstrap];
  }

  if (!self.captureMode) {
    KettuWeakScriptHandler *proxy = [[KettuWeakScriptHandler alloc] initWithTarget:self];
    [ucc addScriptMessageHandler:proxy name:@"kettu"];
  }
  wvConfig.userContentController = ucc;

  NSRect contentRect = NSMakeRect(0, 0, (CGFloat)self.surfaceWidth, (CGFloat)self.surfaceHeight);
  NSWindowStyleMask styleMask =
      self.captureMode ? NSWindowStyleMaskBorderless
                       : (NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                          NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable);

  NSWindow *win = [[NSWindow alloc] initWithContentRect:contentRect
                                              styleMask:styleMask
                                                backing:NSBackingStoreBuffered
                                                  defer:NO];
  if (!win) {
    [self sendErrorAndStop:KETTU_ERR_FAILED];
    return;
  }
  win.releasedWhenClosed = NO;
  win.delegate = self;
  if (self.captureMode) {
    // Keep the capture window offscreen and transparent so it never steals focus or flashes on
    // screen, while remaining ordered into the window server so WebKit paints layers and rAF.
    win.alphaValue = 0.0;
    win.ignoresMouseEvents = YES;
    win.hasShadow = NO;
    win.collectionBehavior =
        NSWindowCollectionBehaviorStationary | NSWindowCollectionBehaviorIgnoresCycle;
    [win setFrameOrigin:NSMakePoint(-32000.0, -32000.0)];
  } else {
    win.title = self.initialTitle;
    win.minSize = NSMakeSize((CGFloat)KETTU_MIN_WIDTH, (CGFloat)KETTU_MIN_HEIGHT);
    [win center];
  }
  self.window = win;

  KettuSurfaceWebView *wv = [[KettuSurfaceWebView alloc] initWithFrame:contentRect
                                                         configuration:wvConfig];
  if (!wv) {
    [self sendErrorAndStop:KETTU_ERR_FAILED];
    return;
  }
  wv.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
  wv.navigationDelegate = self;
  wv.UIDelegate = self;
  wv.allowsBackForwardNavigationGestures = NO;
  wv.allowsMagnification = NO;
  wv.allowsLinkPreview = NO;
  if (@available(macOS 13.3, *)) {
    wv.inspectable = NO;
  }
  self.webView = wv;
  win.contentView = wv;

  if (self.captureMode) {
    [win orderBack:nil];
    [self scheduleCaptureTimeout];
  } else {
    [self installMinimalMenu];
    [win makeKeyAndOrderFront:nil];
    KettuActivateApp();
    [self startReaderThread];
  }

  [self installContentRulesAndLoadDocument:self.initialDocument];
}

- (void)installContentRulesAndLoadDocument:(NSString *)document {
  NSString *uniqueDir = [NSString
      stringWithFormat:@"kettu-webkit-rules-%@", [NSUUID UUID].UUIDString];
  NSURL *tmpURL = [[NSURL fileURLWithPath:NSTemporaryDirectory() isDirectory:YES]
      URLByAppendingPathComponent:uniqueDir
                      isDirectory:YES];
  NSError *dirErr = nil;
  WKContentRuleListStore *store = nil;
  if ([[NSFileManager defaultManager] createDirectoryAtURL:tmpURL
                               withIntermediateDirectories:YES
                                                attributes:@{NSFilePosixPermissions : @(0700)}
                                                     error:&dirErr]) {
    self.ruleStoreDirURL = tmpURL;
    store = [WKContentRuleListStore storeWithURL:tmpURL];
  }
  if (!store) {
    store = [WKContentRuleListStore defaultStore];
  }
  if (!store) {
    [self sendErrorAndStop:KETTU_ERR_FAILED];
    return;
  }

  __weak typeof(self) weakSelf = self;
  [store compileContentRuleListForIdentifier:@"kettu-offline-allowlist"
                      encodedContentRuleList:KETTU_OFFLINE_CONTENT_RULES
                           completionHandler:^(WKContentRuleList *ruleList, NSError *error) {
                             dispatch_async(dispatch_get_main_queue(), ^{
                               KettuSurfaceController *strongSelf = weakSelf;
                               if (!strongSelf || strongSelf.closing) return;
                               if (error || !ruleList) {
                                 [strongSelf sendErrorAndStop:KETTU_ERR_FAILED];
                                 return;
                               }
                               [strongSelf.contentController addContentRuleList:ruleList];
                               [strongSelf loadHtmlDocument:document];
                             });
                           }];
}

- (void)loadHtmlDocument:(NSString *)document {
  if (self.closing || !self.webView || !document || document.length == 0) {
    [self sendErrorAndStop:KETTU_ERR_FAILED];
    return;
  }
  self.loadGeneration += 1;
  self.pageReady = NO;
  self.initialLoadPending = YES;
  [self.webView loadHTMLString:document baseURL:nil];
}

#pragma mark - Background Stdin Reader (Interactive Mode)

- (void)startReaderThread {
  pthread_t thread;
  void *retained = (__bridge_retained void *)self;
  if (pthread_create(&thread, NULL, KettuReaderThreadMain, retained) != 0) {
    KettuSurfaceController *released = (__bridge_transfer KettuSurfaceController *)retained;
    (void)released;
    [self sendErrorAndStop:KETTU_ERR_FAILED];
    return;
  }
  pthread_detach(thread);
}

- (void)handleHostClose {
  if (self.closing) return;
  [self shutdownWithExitCode:0 emitClosed:YES];
}

- (void)handleHostFocus {
  if (self.closing || !self.window) return;
  if (self.window.isMiniaturized) {
    [self.window deminiaturize:nil];
  }
  [self.window makeKeyAndOrderFront:nil];
  KettuActivateApp();
}

- (void)handleHostEval:(const char *)jsUtf8 {
  if (self.closing || !self.webView || !jsUtf8 || jsUtf8[0] == '\0') return;
  NSString *js = [NSString stringWithUTF8String:jsUtf8];
  if (!js) return;
  if (!self.pageReady) {
    if (self.queuedEvals.count >= KETTU_MAX_QUEUED_EVALS) {
      [self.queuedEvals removeObjectAtIndex:0];
    }
    [self.queuedEvals addObject:js];
    return;
  }
  [self.webView evaluateJavaScript:js completionHandler:nil];
}

- (void)flushQueuedEvals {
  if (self.closing || !self.webView || !self.pageReady || self.queuedEvals.count == 0) return;
  NSArray<NSString *> *pending = [self.queuedEvals copy];
  [self.queuedEvals removeAllObjects];
  for (NSString *js in pending) {
    [self.webView evaluateJavaScript:js completionHandler:nil];
  }
}

- (void)handleHostReloadWithTitle:(const char *)titleUtf8 document:(const char *)docUtf8 {
  if (self.closing || !self.webView || !docUtf8 || docUtf8[0] == '\0') return;
  if (strlen(docUtf8) > KETTU_MAX_DOCUMENT_BYTES) {
    [self sendErrorAndStop:KETTU_ERR_FAILED];
    return;
  }
  NSString *doc = [NSString stringWithUTF8String:docUtf8];
  if (!doc || doc.length == 0) return;
  if (titleUtf8 && titleUtf8[0] != '\0') {
    NSString *title = [NSString stringWithUTF8String:titleUtf8];
    if (title && self.window) {
      self.window.title = title;
    }
  }
  [self.queuedEvals removeAllObjects];
  [self loadHtmlDocument:doc];
}

#pragma mark - Capture Pipeline

- (void)scheduleCaptureTimeout {
  __weak typeof(self) weakSelf = self;
  dispatch_after(
      dispatch_time(DISPATCH_TIME_NOW, (int64_t)(KETTU_CAPTURE_TOTAL_TIMEOUT_SEC * NSEC_PER_SEC)),
      dispatch_get_main_queue(), ^{
        KettuSurfaceController *strongSelf = weakSelf;
        if (!strongSelf || strongSelf.closing || strongSelf.terminalSent) return;
        [strongSelf sendErrorAndStop:KETTU_ERR_FAILED];
      });
}

- (void)beginCaptureReadinessForGeneration:(uint64_t)generation {
  if (self.closing || self.captureInProgress || generation != self.loadGeneration) return;
  self.captureInProgress = YES;
  CFAbsoluteTime deadline = CFAbsoluteTimeGetCurrent() + KETTU_CAPTURE_READY_MAX_WAIT_SEC;
  [self pollCaptureReadinessUntil:deadline generation:generation];
}

- (void)pollCaptureReadinessUntil:(CFAbsoluteTime)deadline generation:(uint64_t)generation {
  if (self.closing || self.terminalSent || generation != self.loadGeneration || !self.webView) {
    return;
  }
  __weak typeof(self) weakSelf = self;
  [self.webView
      evaluateJavaScript:@"Boolean(globalThis.__kettuCaptureDone)"
       completionHandler:^(id result, NSError *error) {
         KettuSurfaceController *strongSelf = weakSelf;
         if (!strongSelf || strongSelf.closing || strongSelf.terminalSent ||
             generation != strongSelf.loadGeneration) {
           return;
         }
         BOOL ready = (!error && [result isKindOfClass:[NSNumber class]] &&
                       [(NSNumber *)result boolValue]);
         if (ready || CFAbsoluteTimeGetCurrent() >= deadline) {
           dispatch_after(
               dispatch_time(DISPATCH_TIME_NOW,
                             (int64_t)(KETTU_CAPTURE_PAINT_SETTLE_SEC * NSEC_PER_SEC)),
               dispatch_get_main_queue(), ^{
                 [strongSelf takeCaptureSnapshotForGeneration:generation];
               });
           return;
         }
         dispatch_after(
             dispatch_time(DISPATCH_TIME_NOW,
                           (int64_t)(KETTU_CAPTURE_POLL_INTERVAL_SEC * NSEC_PER_SEC)),
             dispatch_get_main_queue(), ^{
               [strongSelf pollCaptureReadinessUntil:deadline generation:generation];
             });
       }];
}

- (void)takeCaptureSnapshotForGeneration:(uint64_t)generation {
  if (self.closing || self.terminalSent || generation != self.loadGeneration || !self.webView) {
    return;
  }
  WKSnapshotConfiguration *snapConfig = [[WKSnapshotConfiguration alloc] init];
  snapConfig.rect = NSMakeRect(0, 0, (CGFloat)self.surfaceWidth, (CGFloat)self.surfaceHeight);
  snapConfig.snapshotWidth = @(self.surfaceWidth);
  if (@available(macOS 10.15, *)) {
    snapConfig.afterScreenUpdates = YES;
  }

  __weak typeof(self) weakSelf = self;
  [self.webView takeSnapshotWithConfiguration:snapConfig
                            completionHandler:^(NSImage *snapshotImage, NSError *error) {
                              KettuSurfaceController *strongSelf = weakSelf;
                              if (!strongSelf || strongSelf.closing || strongSelf.terminalSent ||
                                  generation != strongSelf.loadGeneration) {
                                return;
                              }
                              if (error || !snapshotImage) {
                                [strongSelf sendErrorAndStop:KETTU_ERR_FAILED];
                                return;
                              }
                              NSData *png = KettuRenderExactPngData(
                                  snapshotImage, strongSelf.surfaceWidth, strongSelf.surfaceHeight);
                              if (!png) {
                                [strongSelf sendErrorAndStop:KETTU_ERR_FAILED];
                                return;
                              }
                              strongSelf.terminalSent = YES;
                              int ok = kettu_write(KETTU_FRAME_PNG, png.bytes, png.length);
                              [strongSelf shutdownWithExitCode:(ok ? 0 : 1) emitClosed:NO];
                            }];
}

#pragma mark - WKScriptMessageHandler

- (void)userContentController:(WKUserContentController *)userContentController
      didReceiveScriptMessage:(WKScriptMessage *)message {
  (void)userContentController;
  if (self.closing || self.captureMode) return;
  if (![message.name isEqualToString:@"kettu"]) return;
  // Strictly require main frame at about:blank so sandboxed iframes cannot spoof host messages.
  if (!message.frameInfo || !message.frameInfo.isMainFrame) return;
  if (!KettuIsAllowedTopLevelURL(message.frameInfo.request.URL)) return;
  if (!KettuIsAllowedTopLevelURL(self.webView.URL)) return;
  if (![message.body isKindOfClass:[NSString class]]) return;

  NSData *utf8 = [(NSString *)message.body dataUsingEncoding:NSUTF8StringEncoding];
  if (!utf8 || utf8.length == 0 || utf8.length > KETTU_MAX_WEB_MESSAGE_BYTES) return;
  [self writeFrame:KETTU_FRAME_MESSAGE data:utf8.bytes len:utf8.length];
}

#pragma mark - WKNavigationDelegate

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
  (void)webView;
  if (self.closing || !navigationAction.targetFrame) {
    decisionHandler(WKNavigationActionPolicyCancel);
    return;
  }

  NSURL *url = navigationAction.request.URL;
  if (navigationAction.targetFrame.isMainFrame) {
    BOOL allowedInitial = self.initialLoadPending &&
                          navigationAction.navigationType == WKNavigationTypeOther &&
                          KettuIsAllowedTopLevelURL(url);
    decisionHandler(allowedInitial ? WKNavigationActionPolicyAllow
                                   : WKNavigationActionPolicyCancel);
    return;
  }

  // Subframes (sandboxed iframes) may only load about:blank, about:srcdoc, data:, or blob:,
  // plus in-document fragment links within about:srcdoc / about:blank.
  BOOL allowedSubframe =
      ((navigationAction.navigationType == WKNavigationTypeOther &&
        KettuIsAllowedSubframeURL(url)) ||
       (navigationAction.navigationType == WKNavigationTypeLinkActivated &&
        KettuIsSubframeAnchorURL(url)));
  decisionHandler(allowedSubframe ? WKNavigationActionPolicyAllow
                                  : WKNavigationActionPolicyCancel);
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationResponse:(WKNavigationResponse *)navigationResponse
                      decisionHandler:(void (^)(WKNavigationResponsePolicy))decisionHandler {
  (void)webView;
  if (self.closing || !navigationResponse.canShowMIMEType) {
    decisionHandler(WKNavigationResponsePolicyCancel);
    return;
  }
  NSURL *url = navigationResponse.response.URL;
  BOOL allowed = navigationResponse.isForMainFrame ? KettuIsAllowedTopLevelURL(url)
                                                   : KettuIsAllowedSubframeURL(url);
  decisionHandler(allowed ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
  (void)navigation;
  if (self.closing) return;
  self.initialLoadPending = NO;
  if (!KettuIsAllowedTopLevelURL(webView.URL)) {
    [self sendErrorAndStop:KETTU_ERR_FAILED];
    return;
  }
  self.pageReady = YES;
  if (self.captureMode) {
    [self beginCaptureReadinessForGeneration:self.loadGeneration];
    return;
  }
  if ([self writeFrame:KETTU_FRAME_READY data:NULL len:0]) {
    [self flushQueuedEvals];
  }
}

- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
  (void)webView;
  (void)navigation;
  if (self.closing || KettuIsPolicyOrCancelError(error)) return;
  if (!self.initialLoadPending) return;
  self.initialLoadPending = NO;
  [self sendErrorAndStop:KETTU_ERR_FAILED];
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
  (void)webView;
  (void)navigation;
  if (self.closing || KettuIsPolicyOrCancelError(error)) return;
  if (!self.initialLoadPending) return;
  self.initialLoadPending = NO;
  [self sendErrorAndStop:KETTU_ERR_FAILED];
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)webView {
  (void)webView;
  if (self.closing) return;
  [self sendErrorAndStop:KETTU_ERR_FAILED];
}

#pragma mark - WKUIDelegate

- (WKWebView *)webView:(WKWebView *)webView
    createWebViewWithConfiguration:(WKWebViewConfiguration *)configuration
               forNavigationAction:(WKNavigationAction *)navigationAction
                    windowFeatures:(WKWindowFeatures *)windowFeatures {
  (void)webView;
  (void)configuration;
  (void)navigationAction;
  (void)windowFeatures;
  return nil;
}

- (void)webView:(WKWebView *)webView
    runJavaScriptAlertPanelWithMessage:(NSString *)message
                      initiatedByFrame:(WKFrameInfo *)frame
                     completionHandler:(void (^)(void))completionHandler {
  (void)webView;
  (void)message;
  (void)frame;
  completionHandler();
}

- (void)webView:(WKWebView *)webView
    runJavaScriptConfirmPanelWithMessage:(NSString *)message
                        initiatedByFrame:(WKFrameInfo *)frame
                       completionHandler:(void (^)(BOOL))completionHandler {
  (void)webView;
  (void)message;
  (void)frame;
  completionHandler(NO);
}

- (void)webView:(WKWebView *)webView
    runJavaScriptTextInputPanelWithPrompt:(NSString *)prompt
                              defaultText:(NSString *)defaultText
                         initiatedByFrame:(WKFrameInfo *)frame
                        completionHandler:(void (^)(NSString *))completionHandler {
  (void)webView;
  (void)prompt;
  (void)defaultText;
  (void)frame;
  completionHandler(nil);
}

- (void)webView:(WKWebView *)webView
    runOpenPanelWithParameters:(WKOpenPanelParameters *)parameters
              initiatedByFrame:(WKFrameInfo *)frame
             completionHandler:(void (^)(NSArray<NSURL *> *))completionHandler {
  (void)webView;
  (void)parameters;
  (void)frame;
  completionHandler(nil);
}

- (void)webView:(WKWebView *)webView
    requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
                          initiatedByFrame:(WKFrameInfo *)frame
                                      type:(WKMediaCaptureType)type
                           decisionHandler:(void (^)(WKPermissionDecision))decisionHandler
    API_AVAILABLE(macos(12.0)) {
  (void)webView;
  (void)origin;
  (void)frame;
  (void)type;
  decisionHandler(WKPermissionDecisionDeny);
}

- (void)webViewDidClose:(WKWebView *)webView {
  (void)webView;
  if (self.closing) return;
  [self shutdownWithExitCode:0 emitClosed:!self.captureMode];
}

#pragma mark - NSWindowDelegate & NSApplicationDelegate

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
  (void)notification;
  [self installSignalHandlers];
  [self setupWindowAndWebView];
}

- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender {
  (void)sender;
  return NO;
}

- (void)windowWillClose:(NSNotification *)notification {
  (void)notification;
  if (self.closing) return;
  [self shutdownWithExitCode:0 emitClosed:!self.captureMode];
}

@end

int main(int argc, const char *argv[]) {
  (void)argc;
  (void)argv;
  signal(SIGPIPE, SIG_IGN);

  KettuSurface config;
  memset(&config, 0, sizeof(config));
  if (!kettu_start(&config)) {
    (void)kettu_write(KETTU_FRAME_ERROR, KETTU_ERR_FAILED, strlen(KETTU_ERR_FAILED));
    kettu_free(&config);
    return 1;
  }

  if (!config.document || config.document[0] == '\0' ||
      strlen(config.document) > KETTU_MAX_DOCUMENT_BYTES) {
    (void)kettu_write(KETTU_FRAME_ERROR, KETTU_ERR_FAILED, strlen(KETTU_ERR_FAILED));
    kettu_free(&config);
    return 1;
  }

  int exitCode = 1;
  @autoreleasepool {
    if (NSClassFromString(@"WKWebView") == nil) {
      (void)kettu_write(KETTU_FRAME_ERROR, KETTU_ERR_UNAVAILABLE, strlen(KETTU_ERR_UNAVAILABLE));
      kettu_free(&config);
      return 1;
    }

    NSApplication *app = [NSApplication sharedApplication];
    [app setActivationPolicy:(config.capture ? NSApplicationActivationPolicyProhibited
                                             : NSApplicationActivationPolicyAccessory)];

    KettuSurfaceController *controller = [[KettuSurfaceController alloc] initWithConfig:&config];
    // Document, title, and bootstrap have been copied into NSString instances; release raw C
    // buffers now so large HTML payloads are not retained twice in memory.
    kettu_free(&config);
    memset(&config, 0, sizeof(config));

    if (!controller) {
      (void)kettu_write(KETTU_FRAME_ERROR, KETTU_ERR_FAILED, strlen(KETTU_ERR_FAILED));
      return 1;
    }

    app.delegate = controller;
    [app run];
    app.delegate = nil;
    [controller cleanupTempStore];
    exitCode = controller.exitCode;
  }
  return exitCode;
}
