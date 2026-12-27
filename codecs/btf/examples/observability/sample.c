// Capture the bytes and native values together in an empty scratch directory.
#define _GNU_SOURCE
#include <linux/tcp.h>
#include <netinet/in.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/sysinfo.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { fprintf(stderr, "failed: %s\n", #test); exit(1); } } while (0)

static void save(const char *name, const void *data, size_t size) {
    FILE *file = fopen(name, "wbx");
    CHECK(file && fwrite(data, 1, size, file) == size);
    CHECK(fclose(file) == 0);
}

int main(void) {
    alarm(15);
    struct sockaddr_in addr = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    socklen_t len = sizeof(addr);
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(listener >= 0 && bind(listener, (struct sockaddr *)&addr, len) == 0);
    CHECK(getsockname(listener, (struct sockaddr *)&addr, &len) == 0);
    CHECK(listen(listener, 1) == 0);
    int client = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(client >= 0 && connect(client, (struct sockaddr *)&addr, len) == 0);
    int peer = accept(listener, NULL, NULL);
    CHECK(peer >= 0);
    close(listener);

    for (unsigned i = 0; i < 64; i++) {
        // A reply acknowledges each write before we sample the sender.
        char byte = 'x';
        CHECK(write(client, &byte, 1) == 1 && read(peer, &byte, 1) == 1);
        CHECK(write(peer, &byte, 1) == 1 && read(client, &byte, 1) == 1);

        struct sysinfo host = {0};
        struct rusage process = {0};
        struct tcp_info tcp = {0};
        CHECK(sysinfo(&host) == 0 && getrusage(RUSAGE_SELF, &process) == 0);
        len = sizeof(tcp);
        CHECK(getsockopt(client, IPPROTO_TCP, TCP_INFO, &tcp, &len) == 0);
        CHECK(len >= offsetof(struct tcp_info, tcpi_bytes_acked) + sizeof(tcp.tcpi_bytes_acked));
        CHECK(len <= sizeof(tcp));

        char dir[16];
        snprintf(dir, sizeof(dir), "sample-%02u", i);
        CHECK(mkdir(dir, 0700) == 0 && chdir(dir) == 0);
        save("sysinfo", &host, sizeof(host));
        save("rusage", &process, sizeof(process));
        save("tcp_info", &tcp, len);
        CHECK(chdir("..") == 0);
        printf("%ld %u %lu %u %ld %ld %ld %ld %u %u %u %llu\n",
               host.uptime, host.procs, host.freeram, host.mem_unit,
               process.ru_stime.tv_sec, process.ru_stime.tv_usec, process.ru_maxrss,
               process.ru_minflt, tcp.tcpi_state, tcp.tcpi_rtt, tcp.tcpi_snd_cwnd,
               (unsigned long long)tcp.tcpi_bytes_acked);
    }
    return fflush(stdout) == 0 ? 0 : 1;
}
