// Start a command of the agent with its output in the files that the stand made for it.
//
//   job DIRECTORY DIRECTORY_ID STATUS_ID OUT_ID ERR_ID COMMAND [ARGUMENT...]
//
// An ID is "device:inode" of the object right after the stand made it. launchd and a shell
// would open the output files by their paths, and a path can lead to another directory or
// file by the time the job starts. So this program opens the directory itself, never a link in
// its place, compares it with its ID, opens the three files inside that open directory,
// compares each one, and only then starts the command. If anything is not what the stand
// made, it writes nothing, starts nothing and ends with the code 79.
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

enum { USAGE = 64, FAILED = 71, MISMATCH = 79 };

static int same(int descriptor, const char *wanted, mode_t kind) {
    struct stat info;
    char found[64];
    if (fstat(descriptor, &info) != 0 || (info.st_mode & S_IFMT) != kind) {
        return 0;
    }
    snprintf(found, sizeof found, "%llu:%llu", (unsigned long long)info.st_dev,
             (unsigned long long)info.st_ino);
    return strcmp(found, wanted) == 0;
}

int main(int count, char **words) {
    static const char *const names[] = {"status", "out", "err"};
    int files[3];
    if (count < 7) {
        return USAGE;
    }
    int directory = open(words[1], O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (directory < 0 || !same(directory, words[2], S_IFDIR)) {
        return MISMATCH;
    }
    for (int index = 0; index < 3; index++) {
        // Without waiting for the other end of a pipe that somebody put there, and without
        // cutting off or creating anything: opening changes nothing in a foreign file.
        files[index] = openat(directory, names[index],
                              O_WRONLY | O_APPEND | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
        if (files[index] < 0 || !same(files[index], words[3 + index], S_IFREG)) {
            return MISMATCH;
        }
    }
    // All four are proven. From here on something is written.
    for (int index = 0; index < 3; index++) {
        if (fcntl(files[index], F_SETFL, O_APPEND) != 0) {
            return FAILED;
        }
    }
    if (dup2(files[1], STDOUT_FILENO) < 0 || dup2(files[2], STDERR_FILENO) < 0) {
        return FAILED;
    }
    pid_t child = fork();
    if (child < 0) {
        return FAILED;
    }
    if (child == 0) {
        execvp(words[6], words + 6);
        int reason = errno;
        perror(words[6]);
        _exit(reason == ENOENT ? 127 : 126);  // As a shell tells it.
    }
    int state = 0;
    while (waitpid(child, &state, 0) < 0) {
        if (errno != EINTR) {
            return FAILED;
        }
    }
    char text[16];
    int length = snprintf(text, sizeof text, "%d\n",
                          WIFEXITED(state) ? WEXITSTATUS(state) : 128 + WTERMSIG(state));
    return write(files[0], text, (size_t)length) == length ? 0 : FAILED;
}
