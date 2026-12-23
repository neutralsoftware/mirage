typedef enum Color { COLOR_RED = 1, COLOR_GREEN = 2, COLOR_BLUE = 4 } Color;
typedef struct Vec3 { float x, y, z; } Vec3;
typedef union Payload { int number; double real; void *pointer; } Payload;
typedef struct Entity { Vec3 position; Color color; Payload payload; struct Entity *next; unsigned flags : 3; unsigned kind : 5; } Entity;
typedef void (*Handler)(Entity *entity, int event);
Entity *g_entities; int g_count = 3; Handler g_handler;
static __declspec(noinline) float length_squared(const Vec3 *v) { return v->x * v->x + v->y * v->y + v->z * v->z; }
__declspec(noinline) int find_nearest(Entity *list, float limit, Entity **result) {
    int seen = 0; float best = limit;
    for (Entity *entity = list; entity; entity = entity->next) {
        float distance = length_squared(&entity->position);
        if (distance < best) { best = distance; *result = entity; }
        seen++;
    }
    return seen;
}
__declspec(noinline) void dispatch(Entity *entity, int event) {
    if (entity->color == COLOR_BLUE) entity->payload.number = event;
    if (g_handler) g_handler(entity, event);
    g_count += event;
}
int _fltused;
int entry(void) { Entity *nearest = 0; int n = find_nearest(g_entities, 10.0f, &nearest); if (nearest) dispatch(nearest, n); return g_count; }
