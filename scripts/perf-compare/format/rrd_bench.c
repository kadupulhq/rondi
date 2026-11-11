/* Time RRDtool's own library on the workload of crates/rondi/benches/format_compare.rs:
 * one GAUGE source, one 120-row AVERAGE archive, a 1-second step.
 *
 * usage: rrd_bench FILE UPDATES FETCHES nosync|sync
 * "sync" calls fdatasync on the file after every update, which RRDtool
 * itself does not do. Prints one JSON object. */
#include <fcntl.h>
#include <rrd.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static double now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec + ts.tv_nsec / 1e9;
}

int main(int argc, char **argv) {
    if (argc != 5) {
        fprintf(stderr, "usage: %s FILE UPDATES FETCHES nosync|sync\n", argv[0]);
        return 2;
    }
    const char *file = argv[1];
    long updates = atol(argv[2]), fetches = atol(argv[3]);
    int sync = strcmp(argv[4], "sync") == 0;
    const time_t start = 1700000000;
    const char *definition[] = {"DS:v:GAUGE:2:U:U", "RRA:AVERAGE:0.5:1:120"};
    if (rrd_create_r(file, 1, start, 2, definition) != 0) {
        fprintf(stderr, "create: %s\n", rrd_get_error());
        return 1;
    }
    char reading[64];
    double began = now();
    for (long index = 1; index <= updates; index++) {
        snprintf(reading, sizeof reading, "%ld:%ld", (long)start + index, index % 100);
        const char *values[] = {reading};
        if (rrd_update_r(file, NULL, 1, values) != 0) {
            fprintf(stderr, "update: %s\n", rrd_get_error());
            return 1;
        }
        if (sync) {
            int fd = open(file, O_RDONLY);
            if (fd < 0 || fdatasync(fd) != 0) {
                perror("fdatasync");
                return 1;
            }
            close(fd);
        }
    }
    double update_seconds = now() - began;
    began = now();
    for (long index = 0; index < fetches; index++) {
        time_t first = start + updates - 120, last = start + updates;
        unsigned long step = 1, sources = 0;
        char **names = NULL;
        rrd_value_t *data = NULL;
        if (rrd_fetch_r(file, "AVERAGE", &first, &last, &step, &sources, &names, &data) != 0) {
            fprintf(stderr, "fetch: %s\n", rrd_get_error());
            return 1;
        }
        for (unsigned long name = 0; name < sources; name++) rrd_freemem(names[name]);
        rrd_freemem(names);
        rrd_freemem(data);
    }
    double fetch_seconds = now() - began;
    printf("{\"impl\":\"rrdtool-c\",\"sync\":%s,\"updates_per_s\":%.1f,\"fetches_per_s\":%.1f}\n",
           sync ? "true" : "false", updates / update_seconds, fetches / fetch_seconds);
    return 0;
}
