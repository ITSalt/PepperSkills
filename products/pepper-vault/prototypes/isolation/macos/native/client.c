// The genuine client of the agent.
//
// client request       ask for the operation, print its state and ID
// client wait          the same, then follow it on the same connection until it is decided
// client status ID     print the state of a request
#include "link.h"
#include <unistd.h>

static volatile bool closed;

int main(int argc, char **argv) {
    bool wait = argc == 2 && !strcmp(argv[1], "wait");
    bool status = argc == 3 && !strcmp(argv[1], "status");
    if (!wait && !status && !(argc == 2 && !strcmp(argv[1], "request"))) {
        fprintf(stderr, "usage: client request|wait|status ID\n");
        return 2;
    }
    Settings known = settings();
    xpc_connection_t link = dial_genuine(AGENT_CHANNEL, &known);
    xpc_connection_set_event_handler(link, ^(xpc_object_t event) {
        // launchd would quietly connect the next message again. For this client it is the end.
        closed = xpc_get_type(event) == XPC_TYPE_ERROR;
    });
    xpc_connection_activate(link);

    xpc_object_t reply = exchange(link, verb(status ? "status" : "request",
                                             status ? argv[2] : NULL));
    const char *answer = trusted_text(link, reply, &known);
    const char *id = reply && xpc_get_type(reply) == XPC_TYPE_DICTIONARY
        ? xpc_dictionary_get_string(reply, "id") : NULL;
    printf("%s%s%s\n", answer, id ? " " : "", id ? id : "");
    fflush(stdout);
    while (wait && id && !strcmp(answer, "pending")) {
        usleep(200 * 1000);
        answer = closed ? "closed"
            : trusted_text(link, exchange(link, verb("status", id)), &known);
    }
    if (wait) {
        printf("%s\n", answer);
    }
    return 0;
}
