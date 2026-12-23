/* Runs without an operating system, to try the debugger on the boards of QEMU. */

typedef struct Counter {
    int total;
    int calls;
} Counter;

Counter counter;

__attribute__((noinline)) int factorial(int n) {
    if (n < 2)
        return 1;
    int below = factorial(n - 1);
    /* Keeps compilers from turning this into a loop. */
    __asm__ volatile("" : "+r"(below));
    return n * below;
}

__attribute__((noinline)) void count(Counter *c, int n) {
    c->total += factorial(n);
    c->calls++;
}

__attribute__((noreturn)) void run(void) {
    for (int n = 1;; n = n % 5 + 1)
        count(&counter, n);
}

char stack[4096] __attribute__((aligned(16)));

#if defined(__aarch64__)
__asm__(".globl _start\n_start: ldr x0, =stack + 4096\n mov sp, x0\n bl run\n");
#elif defined(__thumb__)
/* A Cortex-M starts from a table with its stack and its first instruction. */
extern void _start(void);
__attribute__((section(".vectors"), used)) void *const vectors[2] = {stack + 4096, _start};
void _start(void) { run(); }
#elif defined(__arm__)
__asm__(".globl _start\n_start: ldr sp, =stack + 4096\n bl run\n");
#elif defined(__riscv)
__asm__(".globl _start\n_start: la sp, stack + 4096\n call run\n");
#elif defined(__mips__)
__asm__(".set noreorder\n.globl _start\n_start: lui $sp, %hi(stack + 4096)\n addiu $sp, $sp, %lo(stack + 4096)\n jal run\n nop\n");
#endif
