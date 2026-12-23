typedef struct Node { int value; struct Node *next; } Node;
typedef struct Stack { Node *top; int count; const char *name; } Stack;
extern int stack_errors;
int stack_push(Stack *s, int value);
int stack_pop(Stack *s, int *out);
void stack_print(const Stack *s);
