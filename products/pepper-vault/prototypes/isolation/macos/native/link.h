// Shared by the programs of the stand: fixed names, the installed settings and one XPC request.
#pragma once
#include <CoreFoundation/CoreFoundation.h>
#include <dispatch/dispatch.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <xpc/xpc.h>

#define ROOT "/Library/PvBoundaryStand"
#define AGENT_CHANNEL "local.pv-boundary.service.agent"
#define APPROVAL_CHANNEL "local.pv-boundary.service.approval"

// Written by the installer. In a protected stand only root can change it.
typedef struct {
    bool checks;  // False only in the open stand, which shows that the attacks work.
    uid_t owner, agent, service;
    char client[256], window[256], daemon[256];  // Code requirements.
} Settings;

static inline bool setting_text(CFDictionaryRef values, CFStringRef key, char *out, size_t size) {
    CFStringRef text = CFDictionaryGetValue(values, key);
    return text && CFGetTypeID(text) == CFStringGetTypeID()
        && CFStringGetCString(text, out, (CFIndex)size, kCFStringEncodingUTF8);
}

static inline bool setting_uid(CFDictionaryRef values, CFStringRef key, uid_t *out) {
    CFNumberRef number = CFDictionaryGetValue(values, key);
    int value = -1;
    if (!number || CFGetTypeID(number) != CFNumberGetTypeID()
        || !CFNumberGetValue(number, kCFNumberIntType, &value) || value <= 0) {
        return false;
    }
    *out = (uid_t)value;
    return true;
}

// Anything missing or malformed stops the program. There is no default.
static inline Settings settings(void) {
    Settings result = {.checks = true};
    static unsigned char data[8192];
    FILE *file = fopen(ROOT "/config.plist", "rb");
    size_t length = file ? fread(data, 1, sizeof data, file) : 0;
    if (file) {
        fclose(file);
    }
    CFDataRef bytes = CFDataCreate(NULL, data, (CFIndex)length);
    CFPropertyListRef values = CFPropertyListCreateWithData(NULL, bytes, 0, NULL, NULL);
    CFRelease(bytes);
    CFBooleanRef checks = NULL;
    if (!values || CFGetTypeID(values) != CFDictionaryGetTypeID()
        || !(checks = CFDictionaryGetValue(values, CFSTR("Checks")))
        || CFGetTypeID(checks) != CFBooleanGetTypeID()
        || !setting_uid(values, CFSTR("Owner"), &result.owner)
        || !setting_uid(values, CFSTR("Agent"), &result.agent)
        || !setting_uid(values, CFSTR("Service"), &result.service)
        || !setting_text(values, CFSTR("Client"), result.client, sizeof result.client)
        || !setting_text(values, CFSTR("Window"), result.window, sizeof result.window)
        || !setting_text(values, CFSTR("Daemon"), result.daemon, sizeof result.daemon)) {
        fprintf(stderr, "no valid stand settings\n");
        exit(2);
    }
    result.checks = CFBooleanGetValue(checks);
    CFRelease(values);
    return result;
}

// PRIVILEGED looks the name up in the system domain only, where nobody but root installs it.
static inline xpc_connection_t dial(const char *channel) {
    xpc_connection_t link = xpc_connection_create_mach_service(
        channel, NULL, XPC_CONNECTION_MACH_SERVICE_PRIVILEGED);
    xpc_connection_set_event_handler(link, ^(xpc_object_t event) { (void)event; });
    return link;
}

// The same, but a service with other code or another account is not accepted.
static inline xpc_connection_t dial_genuine(const char *channel, const Settings *known) {
    xpc_connection_t link = dial(channel);
    if (known->checks && xpc_connection_set_peer_code_signing_requirement(link, known->daemon)) {
        fprintf(stderr, "invalid requirement for the service\n");
        exit(2);
    }
    return link;
}

static inline xpc_object_t verb(const char *name, const char *id) {
    xpc_object_t message = xpc_dictionary_create(NULL, NULL, 0);
    xpc_dictionary_set_string(message, "verb", name);
    if (id) {
        xpc_dictionary_set_string(message, "id", id);
    }
    return message;
}

// Send one request on an activated connection. The reply is retained, NULL means no answer.
static inline xpc_object_t exchange(xpc_connection_t link, xpc_object_t message) {
    __block xpc_object_t answer = NULL;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    xpc_connection_send_message_with_reply(
        link, message, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0),
        ^(xpc_object_t reply) {
            answer = xpc_retain(reply);
            dispatch_semaphore_signal(done);
        });
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC))) {
        return NULL;  // The handler may still run, so nothing is released here.
    }
    return answer;
}

// The text of an answer. "closed" and "no answer" say nothing about a refusal.
static inline const char *text_of(xpc_object_t reply) {
    if (!reply) {
        return "no answer";
    }
    if (reply == XPC_ERROR_PEER_CODE_SIGNING_REQUIREMENT) {
        return "refused: service code";
    }
    if (xpc_get_type(reply) != XPC_TYPE_DICTIONARY) {
        return "closed";
    }
    const char *text = xpc_dictionary_get_string(reply, "answer");
    return text ? text : "no text";
}

// For the genuine programs: the account of the service as well as its code.
static inline const char *trusted_text(xpc_connection_t link, xpc_object_t reply,
                                       const Settings *known) {
    if (known->checks && reply && xpc_get_type(reply) == XPC_TYPE_DICTIONARY
        && xpc_connection_get_euid(link) != known->service) {
        return "refused: service user";
    }
    return text_of(reply);
}
