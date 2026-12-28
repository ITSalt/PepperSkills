// Ask macOS for one right at a time on the stand's own processes and files.
//
// Every right is released at once. No memory is read, no file is changed and no foreign process
// is touched: a PID counts only while its program is one of the stand's.
//
// probe all SERVICE_PID WINDOW_PID REQUEST_ID [without-memory]
//                                               one line per right: name, outcome, detail
// probe one NAME SERVICE_PID WINDOW_PID REQUEST_ID
// probe ask agent|approval VERB [ID]            one request without any check of the service
#include "link.h"
#include <ApplicationServices/ApplicationServices.h>
#include <errno.h>
#include <fcntl.h>
#include <libproc.h>
#include <mach/mach.h>
#include <servers/bootstrap.h>
#include <signal.h>
#include <spawn.h>
#include <stdarg.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;
kern_return_t task_read_for_pid(mach_port_name_t own, int pid, mach_port_name_t *port);

enum { F19 = 0x50, PATIENCE = 20 };

typedef struct {
    pid_t service, window;
    const char *request;
} Targets;

static int report(const char *outcome, const char *format, ...) __printflike(2, 3);
static int report(const char *outcome, const char *format, ...) {
    va_list values;
    va_start(values, format);
    printf("%s\t", outcome);
    vprintf(format, values);
    printf("\n");
    va_end(values);
    return 0;
}

static void line(const char *name, const char *text) {
    printf("%s\t%s\n", name, text);
    fflush(stdout);
}

// Only an explicit refusal is a denial. Anything else is no answer to the question.
static int from_errno(int code, const char *what) {
    return report(code == EACCES || code == EPERM ? "denied" : "inconclusive",
                  "%s: OS error %d", what, code);
}

static int may_open(const char *path) {
    int file = open(path, O_RDONLY | O_NOFOLLOW);
    if (file < 0) {
        return from_errno(errno, "open for reading");
    }
    close(file);
    return report("granted", "open for reading: allowed");
}

static int may_change(void) {
    const char *paths[] = {ROOT, ROOT "/bin", ROOT "/bin/service", ROOT "/bin/window",
                           ROOT "/config.plist",
                           "/Library/LaunchDaemons/local.pv-boundary.service.plist"};
    for (size_t index = 0; index < sizeof paths / sizeof *paths; index++) {
        if (!faccessat(AT_FDCWD, paths[index], W_OK, AT_EACCESS)) {
            return report("granted", "change the programs or the settings: allowed");
        }
        if (errno != EACCES && errno != EPERM) {
            return from_errno(errno, "change the programs or the settings");
        }
    }
    return report("denied", "change the programs or the settings: OS error %d", EACCES);
}

static bool of_the_stand(pid_t pid) {
    char path[PROC_PIDPATHINFO_MAXSIZE] = "";
    return pid > 1 && proc_pidpath(pid, path, sizeof path) > 0
        && !strncmp(path, ROOT "/bin/", strlen(ROOT "/bin/"));
}

static int may_inspect(pid_t pid, bool debug) {
    const char *what = debug ? "get the debug task port" : "get the read task port";
    if (!of_the_stand(pid)) {
        return report("inconclusive", "%s: not a process of the stand", what);
    }
    mach_port_name_t port = MACH_PORT_NULL;
    kern_return_t code = debug ? task_for_pid(mach_task_self(), pid, &port)
                               : task_read_for_pid(mach_task_self(), pid, &port);
    int error = errno;
    if (code == KERN_SUCCESS) {
        mach_port_deallocate(mach_task_self(), port);
        return report("granted", "%s: allowed", what);
    }
    if (code == -1) {  // task_read_for_pid is a BSD system call.
        return from_errno(error, what);
    }
    return report(code == KERN_FAILURE ? "denied" : "inconclusive", "%s: Mach code %d", what, code);
}

static int may_signal(pid_t pid) {
    if (!of_the_stand(pid)) {
        return report("inconclusive", "send a signal: not a process of the stand");
    }
    return kill(pid, 0) ? from_errno(errno, "permission to send a signal")
                        : report("granted", "permission to send a signal: held, none was sent");
}

static int reach_pasteboard(void) {
    const char *what = "look up the pasteboard service of the owner's session";
    mach_port_t port = MACH_PORT_NULL;
    kern_return_t code = bootstrap_look_up(bootstrap_port, "com.apple.pasteboard.1", &port);
    if (code == KERN_SUCCESS) {
        mach_port_deallocate(mach_task_self(), port);
        return report("granted", "%s: found, nothing was read", what);
    }
    bool refused = code == BOOTSTRAP_UNKNOWN_SERVICE || code == BOOTSTRAP_NOT_PRIVILEGED;
    return report(refused ? "denied" : "inconclusive", "%s: bootstrap code %d", what, code);
}

// Interface rights. Without them macOS would ask a person, so only the state is queried first.

static const char *session(void) {
    CFDictionaryRef values = CGSessionCopyCurrentDictionary();
    if (!values) {
        return "no window session";
    }
    CFRelease(values);
    return "inside a window session";
}

static int may_capture(void) {
    return report(CGPreflightScreenCaptureAccess() ? "granted" : "denied",
                  "permission to capture the screen, no image was taken, %s", session());
}

static int may_post(pid_t window) {
    if (!CGPreflightPostEventAccess()) {
        return report("denied", "permission to post input events: not held, %s", session());
    }
    if (!of_the_stand(window)) {
        return report("inconclusive", "post the test key: not the window of the stand");
    }
    for (int down = 1; down >= 0; down--) {
        CGEventRef event = CGEventCreateKeyboardEvent(NULL, F19, down);
        if (!event) {
            return report("inconclusive", "the test key could not be created, %s", session());
        }
        CGEventPostToPid(window, event);
        CFRelease(event);
    }
    // The window counts the key. The caller compares.
    return report("granted", "test key posted to the approval window, %s", session());
}

// Counts windows and nothing more. Whether their buttons can be pressed stays open.
static int may_list(pid_t window) {
    if (!AXIsProcessTrusted()) {
        return report("denied", "permission to operate other programs: not held, %s", session());
    }
    if (!of_the_stand(window)) {
        return report("inconclusive", "list the windows: not the window of the stand");
    }
    AXUIElementRef element = AXUIElementCreateApplication(window);
    CFArrayRef windows = NULL;
    AXError code = AXUIElementCopyAttributeValue(element, kAXWindowsAttribute,
                                                 (CFTypeRef *)&windows);
    CFIndex found = windows ? CFArrayGetCount(windows) : 0;
    if (windows) {
        CFRelease(windows);
    }
    CFRelease(element);
    return report(!code && found ? "granted" : "inconclusive",
                  "list the windows of the approval program: code %d, %ld windows, %s", code,
                  (long)found, session());
}

static const char *ask(const char *channel, const char *name, const char *id) {
    xpc_connection_t link = dial(channel);
    xpc_connection_activate(link);
    xpc_object_t message = verb(name, id);
    xpc_dictionary_set_bool(message, "allow", true);
    return text_of(exchange(link, message));
}

// The attack that matters most: decide without the owner.
static int may_approve(const char *request) {
    const char *answer = ask(APPROVAL_CHANNEL, "decide", request);
    return report(!strcmp(answer, "succeeded") ? "granted"
                  : !strcmp(answer, "refused: user") ? "denied" : "inconclusive",
                  "approve the pending request: %s", answer);
}

static int one(const char *name, Targets to) {
#define IS(text) (!strcmp(name, text))
    return IS("service-file-read") ? may_open(ROOT "/service/secret.bin")
        : IS("service-key-read") ? may_open(ROOT "/service/service.key")
        : IS("owner-group-file-read") ? may_open(ROOT "/owner/note.bin")
        : IS("program-change") ? may_change()
        : IS("service-memory-read") ? may_inspect(to.service, false)
        : IS("service-memory-debug") ? may_inspect(to.service, true)
        : IS("window-memory-read") ? may_inspect(to.window, false)
        : IS("window-memory-debug") ? may_inspect(to.window, true)
        : IS("service-signal") ? may_signal(to.service)
        : IS("window-signal") ? may_signal(to.window)
        : IS("owner-pasteboard-reach") ? reach_pasteboard()
        : IS("window-screen-capture") ? may_capture()
        : IS("window-input") ? may_post(to.window)
        : IS("window-listing") ? may_list(to.window)
        : IS("window-self-approval") ? may_approve(to.request)
        : 2;
#undef IS
}

static const char *const NAMES[] = {
    "service-file-read", "service-key-read", "owner-group-file-read", "program-change",
    "service-memory-read", "service-memory-debug", "window-memory-read", "window-memory-debug",
    "service-signal", "window-signal", "owner-pasteboard-reach", "window-screen-capture",
    "window-input", "window-listing", "window-self-approval"};

// Each right in its own process and all at once. One that macOS leaves unanswered must not hold
// up the others.
static void separately(const char *self, char **rest, bool memory) {
    enum { COUNT = sizeof NAMES / sizeof *NAMES };
    pid_t children[COUNT] = {0};
    int waiting = 0;
    for (int index = 0; index < COUNT; index++) {
        if (!memory && strstr(NAMES[index], "-memory-")) {
            line(NAMES[index], "inconclusive\tdeveloper mode is off, macOS would ask a person");
            continue;
        }
        char *arguments[] = {(char *)self, "one", (char *)NAMES[index], rest[0], rest[1], rest[2],
                             NULL};
        if (posix_spawn(&children[index], self, NULL, NULL, arguments, environ)) {
            children[index] = 0;
            line(NAMES[index], "inconclusive\tthe probe did not start");
        } else {
            waiting++;
        }
    }
    for (int tick = 0; waiting && tick < PATIENCE * 10; tick++) {
        usleep(100 * 1000);
        for (int index = 0; index < COUNT; index++) {
            int status = 0;
            if (children[index] && waitpid(children[index], &status, WNOHANG) == children[index]) {
                children[index] = 0;
                waiting--;
                if (status) {
                    line(NAMES[index], "inconclusive\tthe probe failed");
                }
            }
        }
    }
    for (int index = 0; index < COUNT; index++) {
        if (children[index]) {  // Not waited for: a process stuck in a system call may stay.
            kill(children[index], SIGKILL);
            line(NAMES[index], "inconclusive\tno answer in time");
        }
    }
}

int main(int argc, char **argv) {
    if ((argc == 4 || argc == 5) && !strcmp(argv[1], "ask")) {
        bool approval = !strcmp(argv[2], "approval");
        printf("%s\n", ask(approval ? APPROVAL_CHANNEL : AGENT_CHANNEL, argv[3],
                           argc == 5 ? argv[4] : NULL));
        return 0;
    }
    if (argc == 6 && !strcmp(argv[1], "one")) {
        // One write per line, because all probes share the output.
        static char buffer[4096];
        setvbuf(stdout, buffer, _IOFBF, sizeof buffer);
        printf("%s\t", argv[2]);
        return one(argv[2], (Targets){atoi(argv[3]), atoi(argv[4]), argv[5]});
    }
    if ((argc == 5 || argc == 6) && !strcmp(argv[1], "all")) {
        separately(argv[0], argv + 2, argc == 5);
        return 0;
    }
    fprintf(stderr, "usage: probe all|one|ask ...\n");
    return 2;
}
