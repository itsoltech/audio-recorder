#!/usr/bin/env bash
# Exercise the native login switch without modifying real login items.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/Probe.app"
mkdir -p "$app/Contents/MacOS"
plutil -create xml1 "$app/Contents/Info.plist"
plutil -insert CFBundleIdentifier -string dev.audio-recorder.mock-login "$app/Contents/Info.plist"
plutil -insert CFBundleExecutable -string Probe "$app/Contents/Info.plist"

clang -fobjc-arc -mmacosx-version-min=15.0 -Icrates/app/src -framework Foundation -framework ServiceManagement \
  -x objective-c -o "$app/Contents/MacOS/Probe" - <<'OBJC'
#import <ServiceManagement/ServiceManagement.h>
#include <assert.h>

@interface LoginSpy : NSObject
@property SMAppServiceStatus status;
@property SMAppServiceStatus after;
@property NSInteger failure;
@end

static LoginSpy *service;
static int registrations, removals, prompts;

@implementation LoginSpy
+ (instancetype)mainAppService { return service; }
+ (void)openSystemSettingsLoginItems { prompts++; }
- (BOOL)registerAndReturnError:(NSError **)error {
    registrations++;
    self.status = self.after;
    if (!self.failure) return YES;
    *error = [NSError errorWithDomain:SMAppServiceErrorDomain code:self.failure userInfo:nil];
    return NO;
}
- (BOOL)unregisterAndReturnError:(NSError **)error {
    removals++;
    self.status = self.after;
    return YES;
}
@end

#define SMAppService LoginSpy
#import "background/mac_login.m"

int main(void) {
    @autoreleasepool {
        bool enabled = true;
        uint8_t message[1024] = {0};
        assert(!ARLoginItem(false, &enabled, message, sizeof(message)));
        service = [LoginSpy new];

        // Querying an absent item must leave the switch off and clickable.
        service.status = SMAppServiceStatusNotFound;
        assert(ARLoginItem(false, &enabled, message, sizeof(message)) && !enabled);
        assert(ARLoginItem(true, &enabled, message, sizeof(message)));
        assert(!registrations && !removals && !prompts);

        enabled = true;
        service.after = SMAppServiceStatusEnabled;
        assert(ARLoginItem(true, &enabled, message, sizeof(message)));
        assert(ARLoginItem(false, &enabled, message, sizeof(message)) && enabled);
        assert(registrations == 1 && !removals && !prompts);

        enabled = false;
        service.after = SMAppServiceStatusNotFound;
        assert(ARLoginItem(true, &enabled, message, sizeof(message)) && removals == 1);

        // A successful API return alone cannot confirm registration.
        enabled = true;
        assert(!ARLoginItem(true, &enabled, message, sizeof(message)));
        assert(ARLoginItem(false, &enabled, message, sizeof(message)) && !enabled);
        assert(registrations == 2 && !prompts);

        enabled = true;
        service.status = SMAppServiceStatusNotRegistered;
        service.after = SMAppServiceStatusRequiresApproval;
        assert(!ARLoginItem(true, &enabled, message, sizeof(message)));
        assert(!ARLoginItem(true, &enabled, message, sizeof(message)));
        assert(registrations == 3 && prompts == 2);
        service.status = SMAppServiceStatusEnabled;
        assert(ARLoginItem(false, &enabled, message, sizeof(message)) && enabled);

        service.status = SMAppServiceStatusNotFound;
        service.after = SMAppServiceStatusEnabled;
        service.failure = kSMErrorAlreadyRegistered;
        assert(ARLoginItem(true, &enabled, message, sizeof(message)));
        assert(registrations == 4 && removals == 1);
    }
}
OBJC
"$app/Contents/MacOS/Probe"
echo "Open at Login checks passed"
