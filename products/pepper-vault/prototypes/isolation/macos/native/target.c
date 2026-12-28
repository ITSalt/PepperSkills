// A process that allows debugging. It proves that the probe can get a task port at all.
#include <unistd.h>

int main(void) {
    char byte;
    while (read(STDIN_FILENO, &byte, 1) > 0) {
    }
    return 0;
}
