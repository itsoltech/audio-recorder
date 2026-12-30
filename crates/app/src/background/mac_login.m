#import <CoreServices/CoreServices.h>
#import <Foundation/Foundation.h>
#import <ServiceManagement/ServiceManagement.h>
#include <stdbool.h>
#include <stdio.h>

static NSString *const signedAppRequired = @"Open at Login requires a signed copy of Audio Recorder.app.";

// GPUI calls its launch closure synchronously from applicationDidFinishLaunching:.
// The event is only available while AppKit is processing it.
bool ARLaunchedAtLogin(void) {
    @autoreleasepool {
        NSAppleEventDescriptor *event = [NSAppleEventManager.sharedAppleEventManager.currentAppleEvent copy];
        return event.eventClass == kCoreEventClass && event.eventID == kAEOpenApplication &&
               [event paramDescriptorForKeyword:keyAEPropData].enumCodeValue == keyAELaunchedAsLogInItem;
    }
}

static NSString *loginItem(bool update, bool *enabled) API_AVAILABLE(macos(13.0)) {
    // A cargo build has no app identity. Don't ask ServiceManagement to
    // resolve or register a login item for an unbundled executable.
    NSBundle *bundle = NSBundle.mainBundle;
    if (!bundle.bundleIdentifier.length || ![bundle.bundleURL.pathExtension isEqualToString:@"app"]) {
        return signedAppRequired;
    }

    SMAppService *service = SMAppService.mainAppService;
    SMAppServiceStatus status = service.status;
    // macOS 27 can return NotFound for a signed main app before its first
    // registration. Leave the switch usable without registering on read.
    if (!service || (status != SMAppServiceStatusEnabled && status != SMAppServiceStatusNotRegistered &&
                     status != SMAppServiceStatusNotFound && status != SMAppServiceStatusRequiresApproval)) {
        return @"macOS couldn't read the Open at Login setting.";
    }
    if (!update) {
        *enabled = status == SMAppServiceStatusEnabled;
        return nil;
    }

    SMAppServiceStatus target = *enabled ? SMAppServiceStatusEnabled : SMAppServiceStatusNotRegistered;
    if (status == target || (!*enabled && status == SMAppServiceStatusNotFound)) return nil;

    // A pending item is registered already. Only the user can approve it,
    // but we can still unregister it when they switch the setting off.
    NSError *error = nil;
    if (!*enabled || status != SMAppServiceStatusRequiresApproval) {
        BOOL changed = *enabled ? [service registerAndReturnError:&error] : [service unregisterAndReturnError:&error];
        status = service.status;
        if (status == target || (changed && !*enabled && status == SMAppServiceStatusNotFound)) return nil;
    }
    NSInteger code = 0;
    if (@available(macOS 15.0, *)) {
        if ([error.domain isEqualToString:SMAppServiceErrorDomain]) code = error.code;
    }
    if (*enabled && (status == SMAppServiceStatusRequiresApproval || code == kSMErrorLaunchDeniedByUser)) {
        [SMAppService openSystemSettingsLoginItems];
        return @"Turn on Audio Recorder under Open at Login in System Settings.";
    }
    if (code == kSMErrorInvalidSignature) return signedAppRequired;
    if (*enabled && (status == SMAppServiceStatusNotFound || status == SMAppServiceStatusNotRegistered)) {
        return @"macOS couldn't enable Open at Login. Add Audio Recorder in System Settings → General → Login Items.";
    }
    return error.localizedDescription ?: @"macOS didn't confirm the change to Open at Login.";
}

bool ARLoginItem(bool update, bool *enabled, uint8_t *message, size_t capacity) {
    @autoreleasepool {
        NSString *failure;
        if (@available(macOS 13.0, *)) {
            failure = loginItem(update, enabled);
        } else {
            failure = @"Open at Login requires macOS 13 or later.";
        }
        if (!failure) return true;
        snprintf((char *)message, capacity, "%s", failure.UTF8String);
        return false;
    }
}
