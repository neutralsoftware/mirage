#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef enum { STATUS_OK = 0, STATUS_EMPTY = 1, STATUS_FULL = 2 } Status;
typedef struct Item { char name[32]; int price; unsigned int count; struct Item *next; } Item;
typedef struct { Item *head; size_t length; double discount; Status status; } Cart;
typedef int (*Visitor)(const Item *item, void *context);

Cart g_cart;
static int g_total = 7;
const char *g_banner = "Mirage shop";

__attribute__((noinline)) Item *item_new(const char *name, int price) {
    Item *item = calloc(1, sizeof(Item));
    if (!item) { fprintf(stderr, "out of memory\n"); exit(1); }
    strncpy(item->name, name, sizeof(item->name) - 1);
    item->price = price;
    item->count = 1;
    return item;
}
__attribute__((noinline)) Status cart_add(Cart *cart, Item *item) {
    if (cart->length >= 16) return STATUS_FULL;
    item->next = cart->head;
    cart->head = item;
    cart->length++;
    g_total += item->price;
    return STATUS_OK;
}
__attribute__((noinline)) int cart_visit(const Cart *cart, Visitor visit, void *context) {
    int visited = 0;
    for (const Item *item = cart->head; item; item = item->next) {
        if (visit(item, context)) break;
        visited++;
    }
    return visited;
}
static int print_item(const Item *item, void *context) {
    printf("%s: %d x%u\n", item->name, item->price, item->count);
    *(int *)context += item->price * item->count;
    return 0;
}
int main(int argc, char **argv) {
    int sum = 0;
    puts(g_banner);
    for (int i = 1; i < argc; i++) cart_add(&g_cart, item_new(argv[i], atoi(argv[i])));
    cart_visit(&g_cart, print_item, &sum);
    printf("total %d (%d)\n", sum, g_total);
    return sum;
}
