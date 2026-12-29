// GPUI supplies top-left content coordinates in points. Keep the actual
// plug-in parent unflipped and at the size requested by the editor.
#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>

typedef struct {
    bool redock;
    bool toggle;
} ARDockEvents;

@interface ARVSTDocument : NSView
@end

@implementation ARVSTDocument
- (BOOL)isFlipped { return YES; }
@end

// Keep small editors centered and allow large ones to scroll from the top left.
@interface ARVSTClipView : NSClipView
@end

@implementation ARVSTClipView
- (NSRect)constrainBoundsRect:(NSRect)proposed {
    NSRect rect = [super constrainBoundsRect:proposed];
    NSSize size = self.documentView.frame.size;
    if (size.width < rect.size.width) rect.origin.x = floor((size.width - rect.size.width) / 2);
    if (size.height < rect.size.height) rect.origin.y = floor((size.height - rect.size.height) / 2);
    return rect;
}
@end

@interface ARVSTDock : NSObject <NSWindowDelegate>
@property(nonatomic, strong, readonly) NSView *parent;
@end

@implementation ARVSTDock {
    __weak NSView *_host;
    NSRect _bounds;
    NSPoint _inlineOrigin;
    NSScrollView *_scroll;
    NSString *_title;
    NSWindow *_floating;
    id _monitor;
    BOOL _spaceDown;
    ARDockEvents _events;
}

- (instancetype)initWithHost:(NSView *)host bounds:(NSRect)bounds title:(NSString *)title size:(NSSize)size {
    self = [super init];
    if (!self) return nil;
    _host = host;
    _title = title;
    _scroll = [[NSScrollView alloc] initWithFrame:NSZeroRect];
    _scroll.contentView = [[ARVSTClipView alloc] initWithFrame:NSZeroRect];
    _scroll.automaticallyAdjustsContentInsets = NO;
    _scroll.drawsBackground = NO;
    _scroll.autohidesScrollers = YES;
    _scroll.hasHorizontalScroller = YES;
    _scroll.hasVerticalScroller = YES;
    // Keep draggable scroll bars accessible when the plug-in eats wheel events.
    _scroll.scrollerStyle = NSScrollerStyleLegacy;
    [self layout:bounds];
    NSRect frame = {NSZeroPoint, size};
    _parent = [[NSView alloc] initWithFrame:frame];
    _scroll.documentView = [[ARVSTDocument alloc] initWithFrame:frame];
    [_scroll.documentView addSubview:_parent];

    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    [center addObserver:self selector:@selector(hostClosed:) name:NSWindowWillCloseNotification object:host.window];
    [center addObserver:self selector:@selector(windowDidResignKey:)
                   name:NSWindowDidResignKeyNotification object:host.window];
    __weak ARVSTDock *weakSelf = self;
    _monitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown | NSEventMaskKeyUp
                                                     handler:^NSEvent *(NSEvent *event) {
        return [weakSelf handleSpace:event] ? nil : event;
    }];
    return self;
}

- (BOOL)hasFocus {
    NSResponder *responder = _scroll.window.firstResponder;
    return [responder isKindOfClass:NSView.class] && [(NSView *)responder isDescendantOf:_scroll];
}

- (BOOL)handleSpace:(NSEvent *)event {
    if (event.keyCode != kVK_Space) return NO;
    NSWindow *window = _scroll.window;
    if (!_host || !window.isKeyWindow || event.window != window) return NO;
    BOOL consumed = _spaceDown;
    if (event.type == NSEventTypeKeyUp) _spaceDown = NO;
    if (NSApp.modalWindow || window.attachedSheet || _scroll.isHiddenOrHasHiddenAncestor ||
        (!_floating && !self.hasFocus)) return NO;
    // A field editor is usually an NSTextView, even for an NSTextField.
    NSResponder *responder = window.firstResponder;
    if ([responder isKindOfClass:NSView.class]) {
        for (NSView *view = (NSView *)responder; view && view != _scroll; view = view.superview) {
            if ([view isKindOfClass:NSText.class] || [view isKindOfClass:NSTextField.class]) return NO;
        }
    }
    if (event.type == NSEventTypeKeyUp || event.isARepeat) return consumed;
    _spaceDown = !(event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask);
    if (_spaceDown) _events.toggle = !_events.toggle;
    return _spaceDown;
}

- (void)windowDidResignKey:(NSNotification *)note {
    if (note.object == _scroll.window) _spaceDown = NO;
}

- (BOOL)windowShouldClose:(NSWindow *)sender {
    // Outside the delegate callback GPUI will move the live editor back.
    _events.redock = true;
    return NO;
}

- (ARDockEvents)takeEvents {
    ARDockEvents events = _events;
    _events = (ARDockEvents){0};
    return events;
}

- (void)layout:(NSRect)bounds {
    _bounds = bounds;
    NSView *host = _host;
    if (_floating || !host.window) return;
    NSRect frame = bounds;
    frame.origin.x += NSMinX(host.bounds);
    frame.origin.y = host.isFlipped ? NSMinY(host.bounds) + NSMinY(bounds) : NSMaxY(host.bounds) - NSMaxY(bounds);
    frame = NSIntersectionRect(frame, host.bounds);
    BOOL hidden = NSIsEmptyRect(frame);
    if (hidden) {
        if (self.hasFocus) [host.window makeFirstResponder:host];
        _spaceDown = NO;
    } else if (!NSEqualRects(_scroll.frame, frame)) {
        _scroll.frame = frame;
    }
    if (_scroll.hidden != hidden) _scroll.hidden = hidden;
    if (_scroll.superview != host) {
        _scroll.autoresizingMask = host.isFlipped ? NSViewMaxYMargin : NSViewMinYMargin;
        [host addSubview:_scroll];
    }
}

// Fit to the editor's natural size within the current display's work area.
// On a plug-in resize keep the title bar anchored at its old top left.
- (void)fitWindow:(BOOL)opening {
    NSWindow *owner = _host.window;
    if (!owner || !_floating || (_floating.styleMask & NSWindowStyleMaskFullScreen)) return;
    NSScreen *screen = opening ? owner.screen : _floating.screen;
    NSRect visible = screen ? screen.visibleFrame : owner.frame;
    NSRect frame = [_floating frameRectForContentRect:_parent.bounds];
    frame.size.width = fmin(frame.size.width, NSWidth(visible));
    frame.size.height = fmin(frame.size.height, NSHeight(visible));
    if (opening) {
        frame.origin.x = floor(NSMidX(owner.frame) - NSWidth(frame) / 2);
        frame.origin.y = floor(NSMidY(owner.frame) - NSHeight(frame) / 2);
    } else {
        frame.origin = NSMakePoint(NSMinX(_floating.frame), NSMaxY(_floating.frame) - NSHeight(frame));
    }
    frame.origin.x = fmax(NSMinX(visible), fmin(frame.origin.x, NSMaxX(visible) - NSWidth(frame)));
    frame.origin.y = fmax(NSMinY(visible), fmin(frame.origin.y, NSMaxY(visible) - NSHeight(frame)));
    [_floating setFrame:frame display:YES];
}

- (void)resize:(NSSize)size {
    if (size.width <= 0 || size.height <= 0 || NSEqualSizes(size, _parent.frame.size)) return;
    [_parent setFrameSize:size];
    [_scroll.documentView setFrameSize:size];
    [self fitWindow:NO];
}

- (void)detach {
    _spaceDown = NO;
    if (self.hasFocus) [_scroll.window makeFirstResponder:_floating ? nil : _host];
    [_scroll removeFromSuperview];
    _floating.delegate = nil;
    [_floating close];
    _floating = nil;
}

- (void)setFloating:(BOOL)enable {
    if (enable == (_floating != nil) || !_host.window) return;
    _events.redock = false;
    if (enable) _inlineOrigin = _scroll.contentView.bounds.origin;
    // Only the scroll view changes superview. The editor keeps the very
    // same parent, including while it has no window during the move.
    [self detach];
    if (!enable) {
        [self layout:_bounds];
        [_scroll.documentView scrollPoint:_inlineOrigin];
        return;
    }
    NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable;
    _floating = [[NSWindow alloc] initWithContentRect:_scroll.bounds styleMask:style
                                             backing:NSBackingStoreBuffered defer:NO];
    _floating.releasedWhenClosed = NO;
    _floating.tabbingMode = NSWindowTabbingModeDisallowed;
    _floating.collectionBehavior = NSWindowCollectionBehaviorFullScreenAuxiliary;
    _floating.title = _title;
    _floating.delegate = self;
    [self fitWindow:YES];
    _scroll.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    _scroll.frame = _floating.contentView.bounds;
    _scroll.hidden = NO;
    [_floating.contentView addSubview:_scroll];
    [_floating makeKeyAndOrderFront:nil];
}

- (void)hostClosed:(NSNotification *)note {
    _host = nil;
    [_floating orderOut:nil];
}

- (void)invalidate {
    [NSNotificationCenter.defaultCenter removeObserver:self];
    if (_monitor) [NSEvent removeMonitor:_monitor];
    [self detach];
}
@end

void *ARDockCreate(NSView *host, NSRect bounds, const uint8_t *title, size_t len, int width, int height) {
    if (!host.window || width <= 0 || height <= 0) return NULL;
    NSString *name = [[NSString alloc] initWithBytes:title length:len encoding:NSUTF8StringEncoding];
    ARVSTDock *dock = [[ARVSTDock alloc] initWithHost:host bounds:bounds title:name size:NSMakeSize(width, height)];
    return (__bridge_retained void *)dock;
}

void *ARDockParent(ARVSTDock *dock) {
    return (__bridge void *)dock.parent;
}

void ARDockResize(ARVSTDock *dock, int width, int height) {
    [dock resize:NSMakeSize(width, height)];
}

void ARDockLayout(ARVSTDock *dock, NSRect bounds) {
    [dock layout:bounds];
}

void ARDockFloat(ARVSTDock *dock, bool enable) {
    [dock setFloating:enable];
}

ARDockEvents ARDockSignals(ARVSTDock *dock) {
    return [dock takeEvents];
}

void ARDockDestroy(void *handle) {
    ARVSTDock *dock = (__bridge_transfer ARVSTDock *)handle;
    [dock invalidate];
}
