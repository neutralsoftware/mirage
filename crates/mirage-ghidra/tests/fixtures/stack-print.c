#include "stack.h"
#include <stdio.h>
#include <string.h>

static const char *const kinds[] = {"empty", "single", "many"};

static const char *kind(int count) { return kinds[count > 2 ? 2 : count]; }

void stack_print(const Stack *stack) {
    printf("%s: %d values, %s (%zu)\n", stack->name, stack->count, kind(stack->count),
           strlen(stack->name));
    for (const Node *node = stack->top; node; node = node->next)
        printf("  %d\n", node->value);
    if (stack_errors)
        puts("there were errors");
}
