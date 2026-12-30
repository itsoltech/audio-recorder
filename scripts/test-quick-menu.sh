#!/usr/bin/env bash
# Exercise AppKit's target/action wiring with a spy in place of the recorder.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

clang -fobjc-arc -Icrates/app/src -framework AppKit -framework Carbon \
  -x objective-c -o "$work/check" - <<'OBJC'
#import "status_menu.m"
#include <assert.h>

static NSMutableArray *events;

static void captureAction(const char *action, const char *key) {
    [events addObject:@[@(action), @(key ?: "")]];
}

static void sendSnapshot(NSArray *active, NSString *appKey, NSString *favoriteID) {
    NSDictionary *snapshot = @{
        @"active": active,
        @"favorites": @[@{@"id": favoriteID, @"name": @"Music"}],
        @"apps": @[@{@"key": appKey, @"name": @"Player", @"playing": @YES}],
        @"shortcut": @NO, @"format": @"FLAC 24-bit", @"saving": @0
    };
    NSData *json = [NSJSONSerialization dataWithJSONObject:snapshot options:0 error:NULL];
    assert(json);
    ARStatusUpdate(json.bytes, json.length);
}

static NSMenu *rebuildMenu(void) {
    NSMenu *menu = controller.item.menu;
    assert([menu.delegate respondsToSelector:@selector(menuNeedsUpdate:)]);
    [menu.delegate menuNeedsUpdate:menu];
    return menu;
}

static NSMenuItem *findItem(NSMenu *menu, NSString *title) {
    // The combined source also contains both individual source titles.
    NSString *mix = @"Microphone + System Audio";
    for (NSMenuItem *item in menu.itemArray) {
        if ([item.title containsString:title] &&
            (![item.title containsString:mix] || [title isEqualToString:mix])) {
            return item;
        }
        NSMenuItem *child = findItem(item.submenu, title);
        if (child) return child;
    }
    return nil;
}

static void expectAction(NSMenuItem *item, NSString *action, NSString *key) {
    NSCAssert(item.enabled && item.target && item.action, @"Missing or disabled command %@", action);
    BOOL sent = [NSApp sendAction:item.action to:item.target from:item];
    NSArray *expected = @[@[action, key]];
    NSCAssert(sent && [events isEqualToArray:expected], @"Expected %@, got %@", expected, events);
    [events removeAllObjects];
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        events = [NSMutableArray array];
        assert(!ARStatusAvailable());
        ARStatusInstall(captureAction);
        assert(ARStatusAvailable());
        sendSnapshot(@[], @"app.id", @"s2");
        NSMenu *menu = rebuildMenu();
        NSString *idleTitle = [controller.item.button.title copy];
        assert(idleTitle);
        expectAction(findItem(menu, @"Microphone"), @"mic", @"");
        expectAction(findItem(menu, @"System Audio"), @"system", @"");
        expectAction(findItem(menu, @"Microphone + System Audio"), @"mix", @"");
        expectAction(findItem(menu, @"Open Audio Recorder"), @"open", @"");
        expectAction(findItem(menu, @"Recordings Library"), @"library", @"");
        expectAction(findItem(menu, @"Open Recordings Folder"), @"folder", @"");
        expectAction(findItem(menu, @"Open Menu with"), @"shortcut", @"");
        expectAction(findItem(menu, @"Quit Audio Recorder"), @"quit", @"");

        assert(!findItem(menu, @"Update 0.6.0 available"));
        NSMutableDictionary *notice = [controller.model mutableCopy];
        notice[@"update"] = @"0.6.0";
        NSData *bytes = [NSJSONSerialization dataWithJSONObject:notice options:0 error:NULL];
        ARStatusUpdate(bytes.bytes, bytes.length);
        menu = rebuildMenu();
        expectAction(findItem(menu, @"Update 0.6.0 available"), @"open", @"");

        // A refresh while the menu is open must preserve the displayed items' keys.
        NSMenuItem *player = findItem(findItem(menu, @"Application").submenu, @"Player");
        NSMenuItem *music = findItem(menu, @"Music");
        sendSnapshot(@[], @"other.id", @"s3");
        expectAction(player, @"app", @"app.id");
        expectAction(music, @"start", @"s2");
        menu = rebuildMenu();
        assert(!findItem(menu, @"Update 0.6.0 available"));
        expectAction(findItem(findItem(menu, @"Application").submenu, @"Player"), @"app", @"other.id");
        expectAction(findItem(menu, @"Music"), @"start", @"s3");

        NSMutableDictionary *session = [@{
            @"id": @"s1", @"name": @"Interview", @"elapsed": @"00:01:02",
            @"paused": @NO, @"warning": @"", @"recording": @YES
        } mutableCopy];
        sendSnapshot(@[session], @"app.id", @"s2");
        menu = rebuildMenu();
        assert([controller.item.button.title containsString:@"01:02"]);
        assert(!findItem(menu, @"Resume"));
        expectAction(findItem(menu, @"Pause"), @"pause", @"s1");
        expectAction(findItem(menu, @"Interview"), @"session", @"s1");

        session[@"recording"] = @NO;
        session[@"warning"] = @"Check session errors";
        sendSnapshot(@[session], @"app.id", @"s2");
        menu = rebuildMenu();
        assert(!findItem(menu, @"Pause"));
        expectAction(findItem(menu, @"Check session errors"), @"session", @"s1");
        expectAction(findItem(menu, @"Stop"), @"stop", @"s1");
        session[@"recording"] = @YES;
        session[@"warning"] = @"";

        session[@"paused"] = @YES;
        sendSnapshot(@[session], @"app.id", @"s2");
        menu = rebuildMenu();
        assert(!findItem(menu, @"Pause"));
        expectAction(findItem(menu, @"Resume"), @"resume", @"s1");
        expectAction(findItem(menu, @"Stop"), @"stop", @"s1");

        // With two sessions, each submenu must dispatch its own session ID.
        NSMutableDictionary *second = [session mutableCopy];
        second[@"id"] = @"s4";
        second[@"name"] = @"Commentary";
        second[@"paused"] = @NO;
        sendSnapshot(@[session, second], @"app.id", @"s2");
        menu = rebuildMenu();
        expectAction(findItem(menu, @"Resume"), @"resume", @"s1");
        expectAction(findItem(menu, @"Pause"), @"pause", @"s4");
        expectAction(findItem(findItem(menu, @"Commentary").submenu, @"Stop"), @"stop", @"s4");

        sendSnapshot(@[], @"app.id", @"s2");
        menu = rebuildMenu();
        assert([controller.item.button.title isEqualToString:idleTitle]);
        assert(!findItem(menu, @"Pause") && !findItem(menu, @"Resume") && !findItem(menu, @"Stop"));
        ARStatusRemove();
        assert(!controller && !ARStatusAvailable());
    }
}
OBJC
"$work/check"
echo "Quick menu checks passed"
