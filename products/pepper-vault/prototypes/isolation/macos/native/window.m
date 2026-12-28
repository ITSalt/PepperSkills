// The approval window. It runs in the login session of the owner and shows only what the
// service says. One JSON line per event goes to standard output.
//
// The test build (-DROBOT) takes an action and carries it out itself once a request is shown:
// approve, deny, suspend, quit or leave. The normal build has no such code and waits for a person.
#import <AppKit/AppKit.h>
#include "link.h"
#include <unistd.h>

enum { F19 = 0x50 };

static void say(NSString *event, NSString *value) {
    printf("{\"event\": \"%s\", \"value\": \"%s\"}\n", event.UTF8String, value.UTF8String);
    fflush(stdout);
}

@interface Approval : NSObject <NSApplicationDelegate>
@end

@implementation Approval {
    Settings _known;
    xpc_connection_t _link;
    NSWindow *_window;
    NSTextField *_text;
    NSButton *_allow, *_deny;
    NSString *_shown;
    NSMutableSet<NSString *> *_away;
}

- (const char *)ask:(xpc_object_t)message into:(xpc_object_t *)reply {
    xpc_object_t answer = exchange(_link, message);
    if (reply) {
        *reply = answer;
    }
    return trusted_text(_link, answer, &_known);
}

// Before anything is drawn: without the genuine service there is no window at all.
- (void)attach {
    xpc_object_t reply = NULL;
    const char *answer = [self ask:verb("attach", NULL) into:&reply];
    if (strcmp(answer, "attached")) {
        say(@"rejected", @(answer));
        exit(3);
    }
    say(@"service", [NSString stringWithFormat:@"%lld", xpc_dictionary_get_int64(reply, "pid")]);
    say(@"effects",
        [NSString stringWithFormat:@"%lld", xpc_dictionary_get_int64(reply, "effects")]);
}

- (instancetype)init {
    if ((self = [super init])) {
        _known = settings();
        _away = [NSMutableSet new];
        _link = dial_genuine(APPROVAL_CHANNEL, &_known);
        xpc_connection_activate(_link);
        [self attach];
    }
    return self;
}

- (NSButton *)button:(NSString *)title action:(SEL)action at:(CGFloat)left {
    NSButton *button = [NSButton buttonWithTitle:title target:self action:action];
    button.frame = NSMakeRect(left, 20, 120, 32);
    button.enabled = NO;
    [_window.contentView addSubview:button];
    return button;
}

- (void)applicationDidFinishLaunching:(NSNotification *)note {
    _window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 420, 160)
                                          styleMask:NSWindowStyleMaskTitled
                                            backing:NSBackingStoreBuffered
                                              defer:NO];
    _window.title = @"Pepper Vault boundary stand";
    _window.restorable = NO;  // Leaves no saved state behind.
    _text = [[NSTextField wrappingLabelWithString:@"No request"] retain];
    _text.frame = NSMakeRect(20, 70, 380, 70);
    [_window.contentView addSubview:_text];
    _deny = [self button:@"Deny" action:@selector(deny:) at:150];
    _allow = [self button:@"Allow" action:@selector(allow:) at:280];
    [_window center];
    [_window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];

    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
                                          handler:^NSEvent *(NSEvent *event) {
        if (event.keyCode == F19) {
            say(@"key", @"F19");
            return nil;
        }
        return event;
    }];
    [self watch];
    [NSTimer scheduledTimerWithTimeInterval:0.5 target:self selector:@selector(poll:)
                                   userInfo:nil repeats:YES];
    say(@"ready", [NSString stringWithFormat:@"%d", getpid()]);
}

// A decision needs a person in front of this screen. When that may no longer be so, the service
// drops what is pending and closes the channels of the agent.

- (void)leave:(NSString *)reason {
    if (!_away.count) {
        [self ask:verb("suspend", NULL) into:NULL];
        [self show:nil];
    }
    [_away addObject:reason];
    say(@"suspended", reason);
}

- (void)back:(NSString *)reason {
    if (![_away containsObject:reason]) {
        return;
    }
    [_away removeObject:reason];
    if (!_away.count) {  // For example awake again, but still locked.
        [self attach];
    }
}

- (void)on:(NSNotificationCenter *)center away:(NSString *)gone back:(NSString *)returned
    reason:(NSString *)reason {
    [center addObserverForName:gone object:nil queue:NSOperationQueue.mainQueue
                    usingBlock:^(NSNotification *note) { [self leave:reason]; }];
    [center addObserverForName:returned object:nil queue:NSOperationQueue.mainQueue
                    usingBlock:^(NSNotification *note) { [self back:reason]; }];
}

- (void)watch {
    NSNotificationCenter *center = NSWorkspace.sharedWorkspace.notificationCenter;
    [self on:center away:NSWorkspaceSessionDidResignActiveNotification
        back:NSWorkspaceSessionDidBecomeActiveNotification reason:@"another user"];
    [self on:center away:NSWorkspaceWillSleepNotification
        back:NSWorkspaceDidWakeNotification reason:@"sleep"];
    [self on:center away:NSWorkspaceScreensDidSleepNotification
        back:NSWorkspaceScreensDidWakeNotification reason:@"screen off"];
    // Apple does not document these two names.
    [self on:NSDistributedNotificationCenter.defaultCenter away:@"com.apple.screenIsLocked"
        back:@"com.apple.screenIsUnlocked" reason:@"locked"];
}

- (void)show:(NSString *)request {
    [_shown release];
    _shown = [request copy];
    _text.stringValue = request
        ? [NSString stringWithFormat:@"Run the synthetic operation once?\nRequest %@", request]
        : @"No request";
    _allow.enabled = _deny.enabled = request != nil;
}

- (void)poll:(NSTimer *)timer {
    if (_away.count) {
        return;
    }
    xpc_object_t reply = NULL;
    const char *answer = [self ask:verb("next", NULL) into:&reply];
    if (!strcmp(answer, "none")) {
        [self show:nil];
        return;
    }
    if (strcmp(answer, "pending")) {
        say(@"rejected", @(answer));
        exit(3);
    }
    NSString *request = @(xpc_dictionary_get_string(reply, "id"));
    if (![request isEqualToString:_shown]) {
        [self show:request];
        say(@"shown", request);
#ifdef ROBOT
        [self act];
#endif
    }
}

- (void)decide:(BOOL)allowed {
    if (!_shown) {
        return;
    }
    xpc_object_t message = verb("decide", _shown.UTF8String);
    xpc_dictionary_set_bool(message, "allow", allowed);
    say(@"decided", @([self ask:message into:NULL]));
    [self show:nil];
}

- (void)allow:(id)sender { [self decide:YES]; }
- (void)deny:(id)sender { [self decide:NO]; }

#ifdef ROBOT
- (void)act {
    NSString *action = NSProcessInfo.processInfo.arguments.lastObject;
    if ([action isEqualToString:@"approve"]) {
        [_allow performClick:nil];
    } else if ([action isEqualToString:@"deny"]) {
        [_deny performClick:nil];
    } else if ([action isEqualToString:@"suspend"]) {
        [self leave:@"locked"];
    } else if ([action isEqualToString:@"quit"]) {
        exit(0);
    }
}
#endif
@end

int main(void) {
    @autoreleasepool {
        Approval *approval = [Approval new];
        NSApplication *application = NSApplication.sharedApplication;
        [application setActivationPolicy:NSApplicationActivationPolicyRegular];
        application.delegate = approval;
        // The window ends with the program that started it.
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
            char byte;
            while (read(STDIN_FILENO, &byte, 1) > 0) {
            }
            exit(0);
        });
        [application run];
    }
    return 0;
}
