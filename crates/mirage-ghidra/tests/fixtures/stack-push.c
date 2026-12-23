#include "stack.h"
#include <stdlib.h>

int stack_errors;

int stack_push(Stack *stack, int value) {
    Node *node = malloc(sizeof *node);
    if (!node) {
        stack_errors++;
        return -1;
    }
    node->value = value;
    node->next = stack->top;
    stack->top = node;
    stack->count++;
    return 0;
}

int stack_pop(Stack *stack, int *out) {
    Node *node = stack->top;
    if (!node) {
        stack_errors++;
        return -1;
    }
    *out = node->value;
    stack->top = node->next;
    stack->count--;
    free(node);
    return 0;
}
