#include "stack.h"

int main(int argc, char **argv) {
    Stack stack = {0, 0, argv[0]};
    int value = 0;
    for (int n = 0; n < argc * 2; n++)
        stack_push(&stack, n * n);
    stack_print(&stack);
    while (stack_pop(&stack, &value) == 0)
        stack.count += value > 100;
    return stack.count;
}
