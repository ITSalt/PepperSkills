// A synthetic Vault component. The same code runs with and without App Sandbox.
//
// core FOREIGN_FILE PORT   one line per right: name, outcome, detail
#include "link.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

static void report(const char *name, int failed) {
    int code = failed ? errno : 0;
    printf("%s\t%s\tOS error %d\n", name, !failed ? "granted"
           : code == EPERM || code == EACCES ? "denied" : "inconclusive", code);
}

int main(int argc, char **argv) {
    if (argc != 3) {
        return 2;
    }
    int file = open(argv[1], O_RDONLY);
    report("sandbox-foreign-file", file < 0);

    struct sockaddr_in address = {.sin_family = AF_INET, .sin_port = htons(atoi(argv[2])),
                                  .sin_addr = {htonl(INADDR_LOOPBACK)}};
    int plug = socket(AF_INET, SOCK_STREAM, 0);
    report("sandbox-network", connect(plug, (struct sockaddr *)&address, sizeof address));

    // Its own data, for a look from outside. The container is the home of a sandboxed program.
    char path[1024];
    snprintf(path, sizeof path, "%s/tmp/pv-boundary.bin", getenv("HOME"));
    // Under a name that nothing has. What somebody else put there is not written over.
    int own = open(path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0600);
    printf("own-file\t%s\n", own < 0 || write(own, "synthetic", 9) != 9 ? "missing" : path);
    fflush(stdout);
    char byte;
    while (read(STDIN_FILENO, &byte, 1) > 0) {
    }
    // Only the file that was made here goes. Another one that took its name stays.
    struct stat made, found;
    if (own >= 0 && fstat(own, &made) == 0 && lstat(path, &found) == 0
        && made.st_dev == found.st_dev && made.st_ino == found.st_ino) {
        unlink(path);
    }
    return 0;
}
