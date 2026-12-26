// Native peer for trusted compiler and kernel fixtures only. No BPF syscalls.
#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <inttypes.h>
#include <linux/btf.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

// Public libbpf.so.1 ABI subset, also usable on hosts with just the runtime.
struct btf;
extern const char *libbpf_version_string(void);
extern struct btf *btf__new(const void *, uint32_t);
extern void btf__free(struct btf *);
extern uint32_t btf__type_cnt(const struct btf *);
extern const struct btf_type *btf__type_by_id(const struct btf *, uint32_t);
extern const char *btf__name_by_offset(const struct btf *, uint32_t);
extern int32_t btf__find_by_name_kind(const struct btf *, const char *, uint32_t);
extern int32_t btf__resolve_type(const struct btf *, uint32_t);

static const char *name(const struct btf *b, uint32_t off) {
    const char *s = btf__name_by_offset(b, off);
    assert(s);
    return s;
}

static uint32_t position(const struct btf_type *t, uint32_t raw) {
    return BTF_INFO_KFLAG(t->info) ? BTF_MEMBER_BIT_OFFSET(raw) : raw;
}

static uint32_t width(const struct btf_type *t, uint32_t raw) {
    return BTF_INFO_KFLAG(t->info) ? BTF_MEMBER_BITFIELD_SIZE(raw) : 0;
}

static void dump(const struct btf *b) {
    uint32_t count = btf__type_cnt(b);
    printf("T %u\n", count - 1);
    for (uint32_t id = 1; id < count; id++) {
        const struct btf_type *t = btf__type_by_id(b, id);
        uint32_t kind = BTF_INFO_KIND(t->info);
        uint32_t n = BTF_INFO_VLEN(t->info);
        if (kind == BTF_KIND_STRUCT || kind == BTF_KIND_UNION) {
            printf("A %u %d %u %u %s\n", id, kind == BTF_KIND_UNION, t->size, n,
                   name(b, t->name_off));
            const struct btf_member *m = (const void *)(t + 1);
            for (uint32_t i = 0; i < n; i++, m++)
                printf("M %u %u %u %u %u %s\n", id, i, m->type, position(t, m->offset),
                       width(t, m->offset), name(b, m->name_off));
        } else if (kind == BTF_KIND_ENUM || kind == BTF_KIND_ENUM64) {
            uint32_t sign = BTF_INFO_KFLAG(t->info);
            printf("E %u %u %u %u %s\n", id, sign, t->size, n, name(b, t->name_off));
            for (uint32_t i = 0; i < n; i++) {
                uint64_t bits;
                uint32_t off;
                if (kind == BTF_KIND_ENUM64) {
                    const struct btf_enum64 *v = (const void *)(t + 1);
                    bits = (uint64_t)v[i].val_hi32 << 32 | v[i].val_lo32;
                    off = v[i].name_off;
                } else {
                    const struct btf_enum *v = (const void *)(t + 1);
                    bits = sign ? (uint64_t)(int64_t)v[i].val : (uint32_t)v[i].val;
                    off = v[i].name_off;
                }
                printf("V %u %u %" PRIu64 " %s\n", id, i, bits, name(b, off));
            }
        }
    }
}

static const struct btf_type *lookup(const struct btf *b, const char *s) {
    int32_t id = btf__find_by_name_kind(b, s, BTF_KIND_STRUCT);
    return id > 0 ? btf__type_by_id(b, id) : NULL;
}

static int64_t member(const struct btf *b, const struct btf_type *t, const char *field, int depth) {
    assert(depth < 32);
    int64_t found = -1;
    const struct btf_member *m = (const void *)(t + 1);
    for (uint32_t i = 0; i < BTF_INFO_VLEN(t->info); i++, m++) {
        int64_t delta = -1;
        if (m->name_off == 0) {
            int32_t id = btf__resolve_type(b, m->type);
            assert(id > 0);
            const struct btf_type *child = btf__type_by_id(b, id);
            uint32_t kind = BTF_INFO_KIND(child->info);
            if (kind == BTF_KIND_STRUCT || kind == BTF_KIND_UNION)
                delta = member(b, child, field, depth + 1);
        } else if (strcmp(name(b, m->name_off), field) == 0) {
            delta = 0;
        }
        if (delta >= 0) {
            uint32_t pos = position(t, m->offset);
            assert(found < 0 && width(t, m->offset) == 0 && pos % 8 == 0);
            found = pos / 8 + delta;
        }
    }
    return found;
}

struct group {
    char owner[128];
    char fields[64][128];
    size_t count;
};
static struct group groups[64];
static size_t group_count;

static void read_queries(const char *path) {
    FILE *file = fopen(path, "r");
    assert(file);
    char owner[128], field[128];
    while (fscanf(file, " %127[^.].%127s", owner, field) == 2) {
        size_t i = 0;
        while (i < group_count && strcmp(groups[i].owner, owner) != 0)
            i++;
        assert(i < 64);
        if (i == group_count)
            strcpy(groups[group_count++].owner, owner);
        struct group *g = &groups[i];
        assert(g->count < 64);
        strcpy(g->fields[g->count++], field);
    }
    assert(feof(file) && group_count);
    fclose(file);
}

static uint64_t table(const struct btf *b, int report) {
    uint64_t sum = 0;
    for (size_t i = 0; i < group_count; i++) {
        const struct group *g = &groups[i];
        const struct btf_type *s = lookup(b, g->owner);
        assert(s);
        for (size_t j = 0; j < g->count; j++) {
            int64_t value = member(b, s, g->fields[j], 0);
            assert(value >= 0);
            sum += value;
            if (report)
                printf("field %s.%s %" PRId64 "\n", g->owner, g->fields[j], value);
        }
    }
    return sum;
}

static long anonymous_kib(void) {
    FILE *file = fopen("/proc/self/smaps_rollup", "r");
    assert(file);
    char line[256];
    long kib = -1;
    while (fgets(line, sizeof(line), file))
        if (sscanf(line, "Anonymous: %ld", &kib) == 1)
            break;
    fclose(file);
    assert(kib >= 0);
    return kib;
}

static uint64_t now(void) {
    struct timespec ts;
    int ret = clock_gettime(CLOCK_MONOTONIC, &ts);
    assert(ret == 0);
    return ts.tv_sec * 1000000000ULL + ts.tv_nsec;
}

static volatile uintptr_t sink;

static uint64_t batch(const struct btf *b, const struct btf_type *tty, int task, int n) {
    uint64_t start = now();
    for (int i = 0; i < n; i++) {
        switch (task) {
        case 0:
            sink = (uintptr_t)lookup(b, "tty_struct");
            break;
        case 1:
            sink = (uintptr_t)lookup(b, "btf_no_such_struct");
            break;
        case 2:
            sink = (uintptr_t)lookup(b, "console");
            break;
        case 3:
            sink = member(b, tty, "index", 0);
            break;
        case 4:
            sink = member(b, lookup(b, "tty_struct"), "index", 0);
            break;
        case 5:
            sink = table(b, 0);
            break;
        }
    }
    return now() - start;
}

static void bench(const void *bytes, uint32_t size, int samples) {
    long before = anonymous_kib();
    struct btf *warmup = btf__new(bytes, size);
    assert(warmup);
    printf("anon_kib %ld\n", anonymous_kib() - before);
    btf__free(warmup);
    for (int i = 0; i < samples; i++) {
        uint64_t start = now();
        struct btf *obj = btf__new(bytes, size);
        assert(obj);
        uint64_t parsed = now();
        btf__free(obj);
        uint64_t end = now();
        printf("parse %" PRIu64 "\ndrop %" PRIu64 "\n", parsed - start, end - parsed);
    }
    struct btf *b = btf__new(bytes, size);
    assert(b);
    table(b, 1);
    const struct btf_type *tty = lookup(b, "tty_struct");
    assert(tty && !lookup(b, "btf_no_such_struct") && lookup(b, "console"));
    const char *labels[] = {"hit", "miss", "duplicate", "resolved", "single", "table"};
    for (int task = 0; task < 6; task++) {
        int n = 1;
        while (batch(b, tty, task, n) < 2000000)
            n *= 2;
        for (int i = 0; i < samples; i++)
            printf("%s %.2f\n", labels[task], (double)batch(b, tty, task, n) / n);
    }
    btf__free(b);
}

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "--version") == 0) {
        puts(libbpf_version_string());
        return 0;
    }
    assert(argc == 4 || argc == 6);
    FILE *file = fopen(argv[3], "rb");
    assert(file);
    fseek(file, 0, SEEK_END);
    long size = ftell(file);
    assert(size > 0 && size <= UINT32_MAX);
    rewind(file);
    void *bytes = malloc(size);
    assert(bytes);
    size_t got = fread(bytes, 1, size, file);
    assert(got == (size_t)size);
    fclose(file);
    if (argc == 4) {
        struct btf *obj = btf__new(bytes, size);
        if (!obj) {
            perror("btf__new");
            free(bytes);
            return 2;
        }
        dump(obj);
        btf__free(obj);
    } else {
        read_queries(argv[4]);
        bench(bytes, size, atoi(argv[5]));
    }
    free(bytes);
}
