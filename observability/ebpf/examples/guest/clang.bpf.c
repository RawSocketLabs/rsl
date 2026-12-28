// SPDX-License-Identifier: MIT
// What Clang makes of things that a Rust program writes differently: variables
// in an arena, functions of the kernel that may be missing, and jump tables.
// The runner builds this twice, once with PLACE as the address of the arena.
#define SEC(name) __attribute__((section(name), used))
#define KSYM __attribute__((section(".ksyms"), weak))
#define ARENA_DATA __arena SEC(".addr_space.1")
#define UINT(field, count) int (*field)[count]
#define __arena __attribute__((address_space(1)))
typedef unsigned int u32;
typedef unsigned long long u64;

char LICENSE[] SEC("license") = "GPL";

struct {
    UINT(type, 33);
    UINT(map_flags, 1024);
    UINT(max_entries, 16);
#ifdef PLACE
    enum { PLACE_OF_HEAP = PLACE } map_extra;
#endif
} HEAP SEC(".maps");

// One function of the kernel, declared twice. Only the second is right. No
// kernel has the last function here or the variable.
extern void __arena *bpf_arena_alloc_pages___short(void *map, u32 pages) KSYM;
extern void __arena *bpf_arena_alloc_pages___full(void *map, void __arena *at, u32 pages, int node, u64 flags) KSYM;
extern void bpf_arena_free_pages(void *map, void __arena *at, u32 pages) __attribute__((section(".ksyms")));
extern int rsl_no_such_function(u32 value) KSYM;
extern const int rsl_no_such_variable KSYM;

struct node {
    struct node __arena *next;
    u64 value;
};

u64 total ARENA_DATA = 5;
struct node __arena *head ARENA_DATA = 0;
u32 calls ARENA_DATA = 0;

// Outside of the arena, but with an address in it.
struct node __arena *last;

SEC("syscall") int grow(void *ctx)
{
    if (!bpf_arena_alloc_pages___full)
        return 1;
    struct node __arena *node = bpf_arena_alloc_pages___full(&HEAP, 0, 1, -1, 0);
    if (!node)
        return 2;
    total += 3;
    node->value = total;
    node->next = head;
    head = node;
    last = node;
    calls++;
    return 0;
}

SEC("syscall") int shrink(void *ctx)
{
    struct node __arena *node = last;
    if (!node || node != head)
        return 1;
    head = node->next;
    last = head;
    bpf_arena_free_pages(&HEAP, node, 1);
    calls++;
    return 0;
}

// One bit for each thing that the kernel has.
SEC("syscall") int known(void *ctx)
{
    int found = 0;
    if (bpf_arena_alloc_pages___full)
        found |= 1;
    if (bpf_arena_alloc_pages___short) {
        bpf_arena_alloc_pages___short(&HEAP, 1);
        found |= 2;
    }
    if (rsl_no_such_function)
        found |= 4 | rsl_no_such_function(1);
    if (&rsl_no_such_variable)
        found |= 8;
    return found;
}

#define CASE(n, result) case n: value = result; break;

SEC("syscall") int choose(u32 *ctx)
{
    u32 value = ctx[1];
    switch (ctx[0]) {
        CASE(0, value + 3)
        CASE(1, value * 7)
        CASE(2, value ^ 99)
        CASE(3, value - 4)
        CASE(4, value | 64)
        CASE(5, 1)
        CASE(6, value << 2)
        CASE(7, value & 15)
        CASE(8, value + 11)
        CASE(9, value * 5)
        CASE(10, value ^ 5)
        CASE(11, value >> 1)
        CASE(12, value | 3)
        CASE(13, value + 77)
    default:
        return 0;
    }
    return value;
}

SEC("syscall") int jump(u32 *ctx)
{
    void *places[] = {&&add, &&multiply, &&flip};
    u32 value = ctx[1];
    u32 which = ctx[0];
    if (which > 2)
        return 0;
    goto *places[which];
add:
    return value + 1;
multiply:
    return value * 9;
flip:
    return value ^ 7;
}
