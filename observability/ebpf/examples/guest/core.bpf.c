// SPDX-License-Identifier: MIT
// Ask Clang or GCC for all thirteen relocation kinds. No kernel memory reads.
// The guest checks each answer independently against its own BTF.
typedef unsigned int u32;
typedef unsigned long long u64;
#define SEC(s) __attribute__((section(s), used))
#define FIELD(x, k) __builtin_preserve_field_info(((struct task_struct___local *)0)->x, k)
#define TYPE(k) __builtin_preserve_type_info(TASK, k)
#ifdef __clang__
#define TASK (*(struct task_struct___local *)0)
#define VARIANT(k) __builtin_preserve_enum_value( \
    *(enum bpf_map_type___local *)BPF_MAP_TYPE_ARRAY___local, k)
#else
#define TASK (*({ extern struct task_struct___local *any; any; }))
#define VARIANT(k) __builtin_preserve_enum_value( \
    ({ extern enum bpf_map_type___local *some; some; }), BPF_MAP_TYPE_ARRAY___local, k)
#endif

struct task_struct___local {
    int pid;
};
struct task_struct___absent {
    int rsl_no_such_member;
};
enum bpf_map_type___local {
    BPF_MAP_TYPE_ARRAY___local = 177,
};
struct answers {
    u64 value[14];
};
struct {
    int (*type)[2];
    u32 *key;
    struct answers *value;
    int (*max_entries)[1];
} VALUES SEC(".maps");
static void *(*const lookup)(void *, const void *) = (void *)1;
static u64 (*const pid_tgid)(void) = (void *)14;
char LICENSE[] SEC("license") = "GPL";
const volatile u64 OWNER = 0;

SEC("tracepoint/syscalls/sys_enter_getpid") int layout(void *ctx) {
    if (pid_tgid() != OWNER)
        return 0;
    u32 key = 0;
    struct answers *a = lookup(&VALUES, &key);
    if (!a)
        return 0;
    a->value[0] = FIELD(pid, 0);
    a->value[1] = FIELD(pid, 1);
    a->value[2] = FIELD(pid, 2);
    a->value[3] = FIELD(pid, 3);
    a->value[4] = FIELD(pid, 4);
    a->value[5] = FIELD(pid, 5);
    a->value[6] = __builtin_btf_type_id(TASK, 0);
    a->value[7] = __builtin_btf_type_id(TASK, 1);
    a->value[8] = TYPE(0);
    a->value[9] = TYPE(1);
    a->value[10] = VARIANT(0);
    a->value[11] = VARIANT(1);
    a->value[12] = TYPE(2);

    // The verifier removes this path after the existence check becomes zero.
    struct task_struct___absent *old = 0;
    if (__builtin_preserve_field_info(old->rsl_no_such_member, 2))
        a->value[13] = __builtin_preserve_field_info(old->rsl_no_such_member, 0);
    else
        a->value[13] = 42;
    return 0;
}
