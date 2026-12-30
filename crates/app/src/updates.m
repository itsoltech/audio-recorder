#import <AppKit/AppKit.h>
#import <Sparkle/Sparkle.h>
#include <stdbool.h>

// All calls, including Sparkle delegate callbacks, run on the main thread.
// Sessions stay busy through the asynchronous flush and library write.
static NSUInteger busySessions;
static BOOL installing;

typedef void (*ARProbeResult)(const char *version, const char *error);
typedef void (*ARManualResult)(const char *version);

// Sparkle can report a result, an abort and then a cycle completion for
// the same check. Consume its callback once, before notifying Rust.
static ARProbeResult probeResult;
static ARManualResult manualResult;
static NSUInteger activeProbe;

static void report(NSString *version, NSString *error) {
    ARProbeResult probe = probeResult;
    ARManualResult manual = manualResult;
    probeResult = NULL;
    manualResult = NULL;
    if (probe) probe(version.UTF8String, error.UTF8String);
    if (manual && !error) manual(version.UTF8String);
}

static void probeTimeout(NSUInteger token) {
    // Sparkle has no cancellation API. Keep the cycle reserved until it
    // finishes so a late callback cannot become a manual result.
    if (token == activeProbe && probeResult) report(nil, @"The update check timed out.");
}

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
- (BOOL)updater:(SPUUpdater *)updater mayPerformUpdateCheck:(SPUUpdateCheck)check error:(NSError **)error {
    // Audio Recorder owns scheduling. Even a legacy Sparkle preference
    // must not start a parallel schedule that can present an update.
    if (check != SPUUpdateCheckUpdatesInBackground) return YES;
    if (error) {
        *error = [NSError errorWithDomain:NSCocoaErrorDomain code:NSUserCancelledError
                                userInfo:@{NSLocalizedDescriptionKey: @"Audio Recorder schedules its own checks."}];
    }
    return NO;
}

- (void)updater:(SPUUpdater *)updater didFindValidUpdate:(SUAppcastItem *)item {
    if (item.versionString.length) {
        report(item.versionString, nil);
    } else {
        report(nil, @"The update has no version.");
    }
}

- (void)updaterDidNotFindUpdate:(SPUUpdater *)updater {
    report(nil, nil);
}

- (void)updater:(SPUUpdater *)updater didFinishUpdateCycleForUpdateCheck:(SPUUpdateCheck)check error:(NSError *)error {
    if (check == SPUUpdateCheckUpdateInformation) {
        activeProbe = 0;
        if (!probeResult) return;
    } else if (check != SPUUpdateCheckUpdates || !manualResult) {
        return;
    }
    if (error.code == SUNoUpdateError && [error.domain isEqualToString:SUSparkleErrorDomain]) {
        report(nil, nil);
    } else {
        // A cancelled or failed request says nothing about the latest version.
        report(nil, error.localizedDescription ?: @"Sparkle returned no update information.");
    }
}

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

static SPUStandardUpdaterController *controller;

static NSString *prepareUpdater(void) {
    if (installing) return @"An update is being installed.";
    if (activeProbe) return @"An update check is already in progress.";
    static ARUpdateDelegate *delegate;
    if (!controller) {
        delegate = [ARUpdateDelegate new];
        // Starting through the controller would show an alert on configuration errors.
        controller = [[SPUStandardUpdaterController alloc] initWithStartingUpdater:NO
                                                                 updaterDelegate:delegate
                                                              userDriverDelegate:nil];
        NSError *error = nil;
        if (![controller.updater startUpdater:&error]) {
            controller = nil;
            return error.localizedDescription ?: @"Sparkle could not start.";
        }
    }
    return nil;
}

void ARProbeForUpdates(ARProbeResult result) {
    NSString *error = prepareUpdater();
    if (error || controller.updater.sessionInProgress || manualResult) {
        result(NULL, error.UTF8String ?: "An update check is already in progress.");
        return;
    }
    static NSUInteger sequence;
    NSUInteger token = ++sequence;
    activeProbe = token;
    probeResult = result;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 60 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        probeTimeout(token);
    });
    [controller.updater checkForUpdateInformation];
}

void ARCheckForUpdates(bool editorOpen, ARManualResult result) {
    // Recording can continue through a metadata probe. Only interactive
    // checks can start an install and require the recorder to be idle.
    if (busySessions) {
        explain(@"Stop all sessions and finish saving takes before checking for updates.");
        return;
    }
    NSString *error = editorOpen ? @"Close recording editors before checking for updates." : prepareUpdater();
    if (error || !controller.updater.canCheckForUpdates) {
        explain(error ?: @"An update check is already in progress.");
        return;
    }
    // An existing manual session can be brought to the front without
    // requesting another result or starting another network request.
    if (!controller.updater.sessionInProgress) manualResult = result;
    [controller checkForUpdates:nil];
}
