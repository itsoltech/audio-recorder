// AppKit owns the menu, GPUI owns all sessions. Menu items retain their
// original IDs while tracking, even if a new snapshot arrives meanwhile.
#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>

typedef void (*ARCommand)(const char *, const char *);

@interface ARStatusController : NSObject <NSMenuDelegate>
@property(nonatomic, strong) NSStatusItem *item;
@property(nonatomic, copy) NSDictionary *model;
@property(nonatomic) ARCommand send;
@property(nonatomic) EventHotKeyRef shortcut;
@property(nonatomic) EventHandlerRef handler;
@end

static ARStatusController *controller;

void ARStatusShow(void) {
    // Defer tracking until the GPUI action or Carbon callback has returned.
    dispatch_async(dispatch_get_main_queue(), ^{
        [controller.item.button performClick:nil];
    });
}

static OSStatus openQuickMenu(EventHandlerCallRef next, EventRef event, void *data) {
    (void)next;
    (void)data;
    EventHotKeyID key;
    OSStatus status = GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID,
                                       NULL, sizeof(key), NULL, &key);
    if (status || key.signature != 'ARQR' || key.id != 1) return eventNotHandledErr;
    ARStatusShow();
    return noErr;
}

static NSImage *symbol(NSString *name) {
    return [NSImage imageWithSystemSymbolName:name accessibilityDescription:nil];
}

@implementation ARStatusController

- (void)selectItem:(NSMenuItem *)item {
    NSArray *command = item.representedObject;
    if (self.send && command.count == 2) {
        self.send([command[0] UTF8String], [command[1] UTF8String]);
    }
}

- (NSMenuItem *)add:(NSString *)title icon:(NSString *)icon to:(NSMenu *)menu
             action:(NSString *)action key:(NSString *)key {
    NSMenuItem *item = [menu addItemWithTitle:title action:action ? @selector(selectItem:) : NULL keyEquivalent:@""];
    if (icon) item.image = symbol(icon);
    if (action) {
        item.target = self;
        item.representedObject = @[action, key ?: @""];
    }
    return item;
}

- (NSMenu *)submenu:(NSString *)title icon:(NSString *)icon inMenu:(NSMenu *)menu {
    NSMenuItem *item = [self add:title icon:icon to:menu action:nil key:nil];
    item.submenu = [[NSMenu alloc] initWithTitle:title];
    return item.submenu;
}

- (void)menuNeedsUpdate:(NSMenu *)menu {
    [menu removeAllItems];
    NSDictionary *model = self.model;
    NSArray *active = model[@"active"];
    if (active.count) {
        [menu addItem:[NSMenuItem sectionHeaderWithTitle:@"Active Sessions"]];
        for (NSDictionary *session in active) {
            NSString *key = session[@"id"];
            BOOL paused = [session[@"paused"] boolValue];
            NSString *warning = session[@"warning"];
            NSString *icon = warning.length ? @"exclamationmark.triangle" :
                paused ? @"pause.circle" : [session[@"recording"] boolValue] ? @"record.circle" : @"waveform";
            NSString *title = [NSString stringWithFormat:@"%@   %@", session[@"name"], session[@"elapsed"]];
            NSMenu *controls = menu;
            if (active.count > 1) {
                controls = [self submenu:title icon:icon inMenu:menu];
                [self add:@"Open Session" icon:@"slider.horizontal.3" to:controls action:@"session" key:key];
            } else {
                [self add:title icon:icon to:menu action:@"session" key:key];
            }
            if (warning.length) {
                [self add:warning icon:@"exclamationmark.triangle" to:controls action:@"session" key:key];
            }
            if ([session[@"recording"] boolValue]) {
                [self add:paused ? @"Resume" : @"Pause" icon:paused ? @"play.fill" : @"pause.fill"
                       to:controls action:paused ? @"resume" : @"pause" key:key];
            }
            [self add:@"Stop" icon:@"stop.fill" to:controls action:@"stop" key:key];
        }
        [menu addItem:[NSMenuItem separatorItem]];
    }
    if ([model[@"saving"] integerValue]) {
        [menu addItem:[NSMenuItem sectionHeaderWithTitle:@"Saving recording…"]];
    }
    NSString *header = [NSString stringWithFormat:@"Quick Record  ·  %@", model[@"format"]];
    [menu addItem:[NSMenuItem sectionHeaderWithTitle:header]];
    [self add:@"Microphone" icon:@"mic" to:menu action:@"mic" key:nil];
    [self add:@"System Audio" icon:@"speaker.wave.2" to:menu action:@"system" key:nil];
    [self add:@"Microphone + System Audio" icon:@"waveform.badge.mic" to:menu action:@"mix" key:nil];
    NSMenu *apps = [self submenu:@"Application" icon:@"macwindow" inMenu:menu];
    if (![model[@"apps"] count]) {
        [apps addItem:[NSMenuItem sectionHeaderWithTitle:@"No running applications"]];
    }
    for (NSDictionary *app in model[@"apps"]) {
        BOOL playing = [app[@"playing"] boolValue];
        NSMenuItem *item = [self add:app[@"name"] icon:playing ? @"speaker.wave.2.fill" : @"app"
                                  to:apps action:@"app" key:app[@"key"]];
        if (playing) item.toolTip = @"Playing audio";
    }
    if ([model[@"favorites"] count]) {
        [menu addItem:[NSMenuItem separatorItem]];
        [menu addItem:[NSMenuItem sectionHeaderWithTitle:@"Favorites"]];
        for (NSDictionary *session in model[@"favorites"]) {
            [self add:session[@"name"] icon:@"play.circle" to:menu action:@"start" key:session[@"id"]];
        }
    }
    [menu addItem:[NSMenuItem separatorItem]];
    NSString *version = model[@"update"];
    NSString *openTitle = version.length ? [NSString stringWithFormat:@"Open Audio Recorder — Update %@ available",version] : @"Open Audio Recorder";
    [self add:openTitle icon:@"rectangle.on.rectangle" to:menu action:@"open" key:nil];
    [self add:@"Recordings Library" icon:@"music.note.list" to:menu action:@"library" key:nil];
    [self add:@"Open Recordings Folder" icon:@"folder" to:menu action:@"folder" key:nil];
    NSMenuItem *shortcut = [self add:@"Open Menu with ⌃⌥⌘R" icon:nil to:menu action:@"shortcut" key:nil];
    shortcut.state = self.shortcut ? NSControlStateValueOn : NSControlStateValueOff;
    if ([model[@"shortcut"] boolValue] && !self.shortcut) shortcut.title = @"Shortcut unavailable · Disable ⌃⌥⌘R";
    [menu addItem:[NSMenuItem separatorItem]];
    [self add:@"Quit Audio Recorder" icon:nil to:menu action:@"quit" key:nil];
}

- (void)refresh {
    NSDictionary *model = self.model;
    NSArray *active = model[@"active"];
    BOOL error = NO, writing = NO, paused = NO;
    for (NSDictionary *s in active) {
        error |= [s[@"warning"] length] != 0;
        paused |= [s[@"paused"] boolValue];
        writing |= [s[@"recording"] boolValue] && ![s[@"paused"] boolValue];
    }
    NSString *name = error ? @"exclamationmark.triangle.fill" : writing ? @"record.circle.fill" :
        paused ? @"pause.circle.fill" : @"waveform";
    NSImage *image = symbol(name);
    if (error || writing || paused) {
        NSColor *color = error || !writing ? NSColor.systemOrangeColor : NSColor.systemRedColor;
        image = [image imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPaletteColors:@[color]]];
        image.template = NO;
    }
    NSStatusBarButton *button = self.item.button;
    button.image = image;
    button.title = active.count == 1 ? [@" " stringByAppendingString:active[0][@"elapsed"]] :
        active.count > 1 ? [NSString stringWithFormat:@" %lu", (unsigned long)active.count] : @"";
    NSString *state = error ? @"Check audio sources or recorder" : writing ? @"Recording" :
        paused ? @"Recording paused" : active.count ? @"Session running" :
        [model[@"saving"] integerValue] ? @"Saving recording" : @"Quick Record";
    button.toolTip = [@"Audio Recorder — " stringByAppendingString:state];
    [button setAccessibilityLabel:button.toolTip];
    if ([model[@"shortcut"] boolValue] && !self.shortcut && self.handler) {
        EventHotKeyRef ref = NULL;
        EventHotKeyID key = { 'ARQR', 1 };
        if (RegisterEventHotKey(kVK_ANSI_R, controlKey | optionKey | cmdKey, key,
                               GetApplicationEventTarget(), 0, &ref) == noErr) self.shortcut = ref;
    } else if (![model[@"shortcut"] boolValue] && self.shortcut) {
        UnregisterEventHotKey(self.shortcut);
        self.shortcut = NULL;
    }
}
@end

void ARStatusInstall(ARCommand send) {
    controller = [ARStatusController new];
    controller.send = send;
    controller.item = [NSStatusBar.systemStatusBar statusItemWithLength:NSVariableStatusItemLength];
    controller.item.button.imagePosition = NSImageLeading;
    controller.item.button.font = [NSFont monospacedDigitSystemFontOfSize:12 weight:NSFontWeightMedium];
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"Audio Recorder"];
    menu.delegate = controller;
    controller.item.menu = menu;
    EventTypeSpec pressed = { kEventClassKeyboard, kEventHotKeyPressed };
    EventHandlerRef handler = NULL;
    if (InstallApplicationEventHandler(openQuickMenu, 1, &pressed, NULL, &handler) == noErr) {
        controller.handler = handler;
    }
}

void ARStatusUpdate(const unsigned char *json, size_t length) {
    NSData *data = [NSData dataWithBytes:json length:length];
    NSDictionary *model = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
    if (!model || [controller.model isEqual:model]) return;
    controller.model = model;
    [controller refresh];
}

bool ARStatusAvailable(void) {
    return controller.item.button != nil && controller.item.visible;
}

void ARStatusRemove(void) {
    if (!controller) return;
    controller.send = NULL;
    if (controller.shortcut) UnregisterEventHotKey(controller.shortcut);
    if (controller.handler) RemoveEventHandler(controller.handler);
    [NSStatusBar.systemStatusBar removeStatusItem:controller.item];
    controller = nil;
}
