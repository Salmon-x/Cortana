#import <AppKit/AppKit.h>
#include <node_api.h>

// Only the main process passes a BrowserWindow handle. Match it against AppKit's
// own content views without dereferencing a pointer supplied by JavaScript.
static bool attachGlass(void *handle) {
    if (@available(macOS 26.0, *)) {
        for (NSWindow *window in NSApp.windows) {
            NSView *root = window.contentView;
            if (!root || (__bridge void *)root != handle) continue;

            NSGlassEffectView *glass = [[NSGlassEffectView alloc] initWithFrame:root.bounds];
            glass.style = NSGlassEffectViewStyleRegular;
            glass.tintColor = [NSColor colorWithSRGBRed:0.78 green:0.90 blue:1 alpha:0.04];
            glass.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
            // The window owns the clipping shape and the lifetime of the view.
            glass.cornerRadius = 0;
            window.opaque = NO;
            window.backgroundColor = NSColor.clearColor;
            [root addSubview:glass positioned:NSWindowBelow relativeTo:nil];
            return glass.superview == root;
        }
    }
    return false;
}

static napi_value install(napi_env env, napi_callback_info info) {
    napi_value arg, result;
    size_t count = 1, size = 0;
    void *bytes = NULL, *handle = NULL;
    if (napi_get_cb_info(env, info, &count, &arg, NULL, NULL) == napi_ok && count == 1 &&
        napi_get_buffer_info(env, arg, &bytes, &size) == napi_ok && size == sizeof(handle)) {
        memcpy(&handle, bytes, size);
    }
    napi_get_boolean(env, handle && NSThread.isMainThread && attachGlass(handle), &result);
    return result;
}

NAPI_MODULE_INIT() {
    napi_value fn;
    napi_create_function(env, "install", NAPI_AUTO_LENGTH, install, NULL, &fn);
    return fn;
}
