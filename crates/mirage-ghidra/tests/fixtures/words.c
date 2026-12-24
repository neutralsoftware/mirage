// Counts words with a hash table. Nothing in the stripped program says what its structures are.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct node {
    char *key;
    int value;
    struct node *next;
} node;

typedef struct {
    node *buckets[16];
    size_t count;
} table;

static unsigned hash(const char *s) {
    unsigned h = 5381;
    while (*s) h = h * 33 ^ (unsigned char)*s++;
    return h;
}

__attribute__((noinline)) node *find(table *t, const char *key) {
    for (node *n = t->buckets[hash(key) % 16]; n; n = n->next)
        if (!strcmp(n->key, key)) return n;
    return 0;
}

__attribute__((noinline)) void put(table *t, const char *key, int value) {
    node *n = find(t, key);
    if (!n) {
        n = malloc(sizeof *n);
        n->key = strdup(key);
        unsigned i = hash(key) % 16;
        n->next = t->buckets[i];
        t->buckets[i] = n;
        t->count++;
    }
    n->value = value;
}

int main(int argc, char **argv) {
    table *t = calloc(1, sizeof *t);
    for (int i = 1; i < argc; i++) {
        node *n = find(t, argv[i]);
        put(t, argv[i], n ? n->value + 1 : 1);
    }
    for (int i = 0; i < 16; i++)
        for (node *n = t->buckets[i]; n; n = n->next) printf("%-20s %d\n", n->key, n->value);
    return 0;
}
