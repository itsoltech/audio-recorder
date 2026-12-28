#import <AppKit/AppKit.h>
#import <Sparkle/Sparkle.h>
#include <stdbool.h>

// All calls, including Sparkle delegate callbacks, run on the main thread.
// Sessions stay busy through the asynchronous flush and library write.
static NSUInteger busySessions;
static BOOL installing;

static void explain(NSString *message) {
    // A modal run loop must not re-enter GPUI during an action dispatch.
    dispatch_async(dispatch_get_main_queue(), ^{
        NSAlert *alert = [[NSAlert alloc] init];
        alert.messageText = message;
        [alert runModal];
    });
}

bool ARBeginSession(void) {
    if (installing) {
        explain(@"Wait for the update to finish before starting a session.");
        return false;
    }
    busySessions++;
    return true;
}

void AREndSession(void) {
    busySessions--;
}

@interface ARUpdateDelegate : NSObject <SPUUpdaterDelegate>
@end

@implementation ARUpdateDelegate
- (BOOL)updaterShouldRelaunchApplication:(SPUUpdater *)updater {
    // A call may have started while the update was downloading.
    if (busySessions) {
        explain(@"Update postponed. Stop all sessions and finish saving takes, then check for updates again.");
        return NO;
    }
    installing = YES;
    return YES;
}

- (void)updater:(SPUUpdater *)updater didAbortWithError:(NSError *)error {
    installing = NO;
}
@end

void ARCheckForUpdates(void) {
    if (busySessions) {
        explain(@"Stop all sessions and finish saving takes before checking for updates.");
        return;
    }
    static ARUpdateDelegate *delegate;
    static SPUStandardUpdaterController *controller;
    if (!controller) {
        delegate = [[ARUpdateDelegate alloc] init];
        controller = [[SPUStandardUpdaterController alloc] initWithUpdaterDelegate:delegate userDriverDelegate:nil];
    }
    if (controller.updater.canCheckForUpdates) {
        [controller checkForUpdates:nil];
    }
}
