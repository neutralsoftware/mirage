#include <stdio.h>
#include <stdlib.h>

int scale(int value) {
    return value * 3 + 7;
}

int sum_series(int count) {
    int total = 0;
    for (int i = 0; i < count; ++i) total += scale(i);
    return total;
}

int main(int argc, char **argv) {
    int count = argc > 1 ? atoi(argv[1]) : 12;
    if (count < 1 || count > 1000) return 1;
    printf("Series total: %d\n", sum_series(count));
    return 0;
}
