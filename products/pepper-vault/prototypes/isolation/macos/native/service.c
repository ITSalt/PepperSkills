// The trusted service. launchd runs it under its own account, without a window.
//
// Two channels: the agent may ask for the synthetic operation and read its state, the window of
// the owner may decide. Every message is checked for the account and the code of its sender.
// The operation only increments a counter in memory.
#include "link.h"
#include <Security/Security.h>
#include <time.h>
#include <unistd.h>

enum { LIMIT = 16, PEERS = 32, LIFETIME = 120 };

typedef struct {
    char id[33];
    const char *state;
    uint64_t deadline;
} Request;

static Settings known;
static SecRequirementRef client_code, window_code;
static dispatch_queue_t queue;  // Serial. All state below is used only on it.
static Request requests[LIMIT];
static unsigned count, effects;
static xpc_connection_t agents[PEERS], approver;

static uint64_t now(void) {
    return clock_gettime_nsec_np(CLOCK_MONOTONIC) / NSEC_PER_SEC;  // Runs on during sleep.
}

static SecRequirementRef requirement(const char *text) {
    CFStringRef string = CFStringCreateWithCString(NULL, text, kCFStringEncodingUTF8);
    SecRequirementRef result = NULL;
    if (SecRequirementCreateWithString(string, kSecCSDefaultFlags, &result)) {
        fprintf(stderr, "invalid code requirement\n");
        exit(2);
    }
    CFRelease(string);
    return result;
}

// Return the reason to refuse the sender of this message. A PID is never used.
static const char *refusal(xpc_connection_t peer, xpc_object_t message, bool approval) {
    static char reason[64];
    if (!known.checks) {
        return NULL;
    }
    if (xpc_connection_get_euid(peer) != (approval ? known.owner : known.agent)) {
        return "refused: user";
    }
    SecCodeRef code = NULL;
    OSStatus status = SecCodeCreateWithXPCMessage(message, kSecCSDefaultFlags, &code);
    if (!status) {
        status = SecCodeCheckValidity(code, kSecCSDefaultFlags,
                                      approval ? window_code : client_code);
    }
    if (code) {
        CFRelease(code);
    }
    if (!status) {
        return NULL;
    }
    snprintf(reason, sizeof reason, "refused: code %d", (int)status);
    return reason;
}

static void expire(void) {
    for (unsigned index = 0; index < count; index++) {
        if (!strcmp(requests[index].state, "pending") && now() >= requests[index].deadline) {
            requests[index].state = "expired";
        }
    }
}

// Nobody can approve any more: drop what is pending and close every agent channel.
static void withdraw(void) {
    approver = NULL;
    for (unsigned index = 0; index < count; index++) {
        if (!strcmp(requests[index].state, "pending")) {
            requests[index].state = "expired";
        }
    }
    for (unsigned index = 0; index < PEERS; index++) {
        if (agents[index]) {
            xpc_connection_cancel(agents[index]);
        }
    }
}

static Request *find(xpc_object_t message) {
    const char *id = xpc_dictionary_get_string(message, "id");
    for (unsigned index = 0; id && index < count; index++) {
        if (!strcmp(requests[index].id, id)) {
            return &requests[index];
        }
    }
    return NULL;
}

static const char *serve_agent(const char *name, xpc_object_t message, xpc_object_t reply) {
    if (!strcmp(name, "request")) {
        if (!approver) {
            return "refused: nobody can approve";
        }
        if (count == LIMIT) {
            return "refused: too many requests";
        }
        Request *request = &requests[count++];
        unsigned char random[16];
        arc4random_buf(random, sizeof random);
        for (unsigned index = 0; index < sizeof random; index++) {
            snprintf(request->id + 2 * index, 3, "%02x", random[index]);
        }
        request->state = "pending";
        request->deadline = now() + LIFETIME;
        xpc_dictionary_set_string(reply, "id", request->id);
        return request->state;
    }
    if (!strcmp(name, "status")) {
        Request *request = find(message);
        return request ? request->state : "unknown request";
    }
    return "refused: verb";
}

static const char *serve_window(const char *name, xpc_connection_t peer, xpc_object_t message,
                                xpc_object_t reply) {
    if (!strcmp(name, "attach")) {
        approver = peer;
        xpc_dictionary_set_int64(reply, "pid", getpid());
        xpc_dictionary_set_int64(reply, "effects", effects);
        return "attached";
    }
    if (!strcmp(name, "suspend")) {
        withdraw();
        return "suspended";
    }
    if (!strcmp(name, "next")) {
        for (unsigned index = 0; index < count; index++) {
            if (!strcmp(requests[index].state, "pending")) {
                xpc_dictionary_set_string(reply, "id", requests[index].id);
                return "pending";
            }
        }
        return "none";
    }
    if (!strcmp(name, "decide")) {
        Request *request = find(message);
        if (!request || strcmp(request->state, "pending")) {
            return "not pending";
        }
        bool allowed = xpc_dictionary_get_bool(message, "allow");
        effects += allowed;  // One decision, at most one effect.
        request->state = allowed ? "succeeded" : "denied";
        return request->state;
    }
    return "refused: verb";
}

static void receive(xpc_connection_t peer, xpc_object_t message, bool approval) {
    xpc_object_t reply = xpc_dictionary_create_reply(message);
    if (!reply) {
        return;
    }
    const char *name = xpc_dictionary_get_string(message, "verb");
    const char *reason = refusal(peer, message, approval);
    expire();
    const char *answer = reason ? reason
        : !name ? "refused: verb"
        : approval ? serve_window(name, peer, message, reply)
        : serve_agent(name, message, reply);
    xpc_dictionary_set_string(reply, "answer", answer);
    xpc_connection_send_message(peer, reply);
    xpc_release(reply);
    // The connection of a refused peer stays open. Closing it here let the end of the
    // connection race with the answer, so that a peer could see a closed channel and never
    // the reason. Nothing is lost by keeping it: every message is checked again.
}

static void forget(xpc_connection_t peer) {
    for (unsigned index = 0; index < PEERS; index++) {
        if (agents[index] == peer) {
            agents[index] = NULL;
        }
    }
    if (approver == peer) {
        withdraw();
    }
}

static void accept_peer(xpc_connection_t peer, bool approval) {
    unsigned place = 0;
    while (!approval && place < PEERS && agents[place]) {
        place++;
    }
    if (place == PEERS) {
        xpc_connection_cancel(peer);
        return;
    }
    if (!approval) {
        agents[place] = peer;
    }
    xpc_retain(peer);
    xpc_connection_set_target_queue(peer, queue);
    xpc_connection_set_event_handler(peer, ^(xpc_object_t event) {
        if (xpc_get_type(event) == XPC_TYPE_DICTIONARY) {
            receive(peer, event, approval);
        } else if (event == XPC_ERROR_CONNECTION_INVALID) {
            forget(peer);
            xpc_release(peer);
        }
    });
    xpc_connection_activate(peer);
}

static void listen_on(const char *channel, bool approval) {
    xpc_connection_t listener = xpc_connection_create_mach_service(
        channel, queue, XPC_CONNECTION_MACH_SERVICE_LISTENER);
    xpc_connection_set_event_handler(listener, ^(xpc_object_t event) {
        if (xpc_get_type(event) == XPC_TYPE_CONNECTION) {
            accept_peer((xpc_connection_t)event, approval);
        } else {
            fprintf(stderr, "the channel cannot be served\n");
            exit(1);
        }
    });
    xpc_connection_activate(listener);
}

int main(void) {
    known = settings();
    if (geteuid() == 0) {
        fprintf(stderr, "the service must not run as root\n");
        return 2;
    }
    client_code = requirement(known.client);
    window_code = requirement(known.window);
    queue = dispatch_queue_create("requests", DISPATCH_QUEUE_SERIAL);
    listen_on(AGENT_CHANNEL, false);
    listen_on(APPROVAL_CHANNEL, true);
    dispatch_main();
}
