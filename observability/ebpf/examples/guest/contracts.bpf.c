// SPDX-License-Identifier: MIT
// A second compiler's view of the ABI. All counters refer to the test thread's
// synthetic getpid calls in the guest. The runner defines GETPID. No kernel headers or runtime.
#define SEC(name) __attribute__((section(name), used))
#define UINT(field, count) int (*field)[count]
#define TYPE(field, type) type *field
typedef unsigned int u32;
typedef unsigned long long u64;

static void *(*const lookup)(void *, const void *) = (void *)1;
static long (*const tail_call)(void *, void *, u32) = (void *)12;
static u64 (*const pid_tgid)(void) = (void *)14;
static long (*const loop)(u32, void *, void *, u64) = (void *)181;

struct __sk_buff;

char LICENSE[] SEC("license") = "GPL";
const volatile u64 OWNER = 0;
volatile u32 initialized = 7;
volatile u32 uninitialized;

struct {
    UINT(type, 2);
    TYPE(key, u32);
    TYPE(value, u64);
    UINT(max_entries, 16);
    UINT(map_flags, 1024);
} VALUES SEC(".maps");

struct {
    UINT(type, 1);
    TYPE(key, u32);
    TYPE(value, u64);
    UINT(max_entries, 8);
    UINT(map_flags, 4);
    UINT(numa_node, 0);
} ITEMS SEC(".maps");

struct {
    UINT(type, 3);
    TYPE(key, u32);
    TYPE(value, u32);
    UINT(max_entries, 2);
} SLOTS SEC(".maps");

struct local_value {
    u64 count;
};

struct {
    UINT(type, 29);
    TYPE(key, int);
    TYPE(value, struct local_value);
    UINT(max_entries, 0);
    UINT(map_flags, 1);
} LOCAL SEC(".maps");

// The callback address is a wide relocation. Both callers of mark below
// must get their own correctly linked copy of the shared .text function.
static long each(u32 index, u64 *n) {
    *n += index + 1;
    return 0;
}

static __attribute__((noinline)) int mark(u32 key) {
    if (pid_tgid() == OWNER) {
        u64 *value = lookup(&VALUES, &key);
        if (value)
            *value += 1;
    }
    return 0;
}

#define ENTER "tracepoint/syscalls/sys_enter_getpid"

SEC(ENTER) int dispatch(void *ctx) {
    if (pid_tgid() == OWNER) {
        tail_call(ctx, &SLOTS, 0);
        return mark(0);
    }
    return 0;
}

SEC(ENTER) int target(void *ctx) {
    return mark(1);
}

SEC(ENTER) int callback(void *ctx) {
    if (pid_tgid() == OWNER) {
        u64 n = 0;
        loop(3, each, &n, 0);
        uninitialized = initialized + n;
        return mark(2);
    }
    return 0;
}

SEC("fentry") int at_entry(void *ctx) { return mark(3); }
SEC("fexit") int at_exit(void *ctx) { return mark(4); }
SEC("kprobe") int at_probe(void *ctx) { return mark(5); }
SEC("kretprobe") int at_return(void *ctx) { return mark(6); }
SEC("raw_tp/sys_enter") int at_raw(u64 *args) {
    return args[1] == GETPID ? mark(7) : 0;
}
SEC("tp_btf/sys_enter") int at_typed(u64 *args) {
    return args[1] == GETPID ? mark(8) : 0;
}

// Not static, so a program in Rust can replace it. The empty statement keeps
// Clang from working out the result for the caller.
__attribute__((noinline)) int judged_in_c(u32 number) {
    __asm__ volatile("" : "+r"(number));
    return number + 1;
}

// Pass the packet with the result as the verdict.
SEC("tcx/ingress") int judging(struct __sk_buff *packet) {
    return judged_in_c(40);
}

// A deterministic verifier refusal. The compiler emits an unreachable
// return immediately after this early exit. No data is accessed.
SEC(ENTER) int rejected(void *ctx) {
    __asm__ volatile("exit");
    return 0;
}
