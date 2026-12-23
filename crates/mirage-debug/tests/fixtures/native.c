/* Runs under Linux and Windows, to try the debugger on real systems. */
#include <stdio.h>
#include <string.h>

int status = 0;
volatile int sink;

__attribute__((noinline)) int factorial(int n) {
    if (n < 2)
        return 1;
    int below = factorial(n - 1);
    /* Keeps compilers from turning this into a loop. */
    __asm__ volatile("" : "+r"(below));
    return n * below;
}

int main(int argc, char **argv) {
    const char *what = argc > 1 ? argv[1] : "";
    if (!strcmp(what, "crash"))
        *(volatile int *)16 = 1;
    do {
        for (int n = 0; n < 1000 && !strcmp(what, "wait"); n++)
            sink += n;
        sink = factorial(4);
    } while (!strcmp(what, "wait"));
    printf("%s: %d\n", what, sink);
    return status;
}
