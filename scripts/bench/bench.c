/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
/*
 * bench.c — identical DLL-level benchmark harness for old extDB3 (C++) and
 * extDB-RS (Rust). Loads an extDB3_x64.dll by path, registers one database
 * section "benchdb" + SQL protocol "BENCH" (config next to the DLL copy),
 * then measures, from a single client thread (like SQF polling):
 *
 *   sync : N x  0:BENCH:SELECT 1
 *   synct: N x  0:BENCH:<table query argv>    (sequential, calling thread)
 *   async: N x  2:BENCH:SELECT 1              (windowed, polled via 4:<id>)
 *   tbl  : N x  2:BENCH:<table query argv>    (windowed, polled via 4:<id>)
 *
 * A sampler thread polls this process's working set / private bytes every
 * 2 ms during the timed sections (pools are warmed up first). Output is
 * machine-readable KEY=VALUE lines on stdout plus a JSON-ish RESULT line.
 *
 * Build (MSVC): cl /O2 bench.c /Fe:bench.exe psapi.lib
 * Usage: bench.exe <dll-path> <syncN> <asyncN> <tableN> <window> [tableQuery [syncTableN]]
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <psapi.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

typedef void (*rv_t)(char *output, int output_size, const char *function);
static rv_t g_rv;
static char g_outbuf[16384];

static const char *call_ext(const char *input) {
    g_outbuf[0] = '\0';
    g_rv(g_outbuf, (int)sizeof(g_outbuf), input);
    g_outbuf[sizeof(g_outbuf) - 1] = '\0';
    return g_outbuf;
}

static double now_ms(void) {
    static LARGE_INTEGER freq;
    LARGE_INTEGER t;
    if (!freq.QuadPart) QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&t);
    return (double)t.QuadPart * 1000.0 / (double)freq.QuadPart;
}

typedef struct { SIZE_T ws, priv; } mem_t;
static mem_t get_mem(void) {
    /* EX2 carries PrivateWorkingSetSize (resident private pages). */
    PROCESS_MEMORY_COUNTERS_EX2 c;
    mem_t m = {0, 0};
    c.cb = sizeof(c);
    if (GetProcessMemoryInfo(GetCurrentProcess(), (PROCESS_MEMORY_COUNTERS *)&c, sizeof(c))) {
        m.ws = c.WorkingSetSize;
        m.priv = c.PrivateWorkingSetSize;
    }
    return m;
}

/* sampler */
static volatile LONG g_stop;
static SIZE_T g_peak_ws, g_peak_priv;
static DWORD WINAPI sampler(void *unused) {
    (void)unused;
    while (!g_stop) {
        mem_t m = get_mem();
        if (m.ws > g_peak_ws) g_peak_ws = m.ws;
        if (m.priv > g_peak_priv) g_peak_priv = m.priv;
        Sleep(2);
    }
    return 0;
}

/* async windowed run; exact!=NULL -> every result must strcmp-equal it,
 * otherwise every result must start with prefix. Returns ms elapsed.
 * BENCH_SUBMIT_ONLY=1 diagnostic: submit all N first (no interleaved
 * polling), print submit-phase and poll-phase timings separately, so a
 * client-side submit/poll ceiling can be told apart from exec time. */
static double run_async_submitonly(const char *query, int n,
                                   const char *exact, const char *prefix, long *errors) {
    char submit[1024], getbuf[64];
    int *ids = (int *)malloc(sizeof(int) * (n > 0 ? n : 1));
    char *done = (char *)calloc(n > 0 ? n : 1, 1);
    *errors = 0;
    double t0 = now_ms();
    int pending = 0;
    for (int i = 0; i < n; i++) {
        snprintf(submit, sizeof(submit), "2:BENCH:%s", query);
        const char *r = call_ext(submit);
        if (r[0] != '[' || r[1] != '2') { (*errors)++; ids[i] = -1; done[i] = 1; continue; }
        const char *q1 = strchr(r, '"');
        ids[i] = q1 ? atoi(q1 + 1) : -1;
        if (ids[i] < 0) { (*errors)++; done[i] = 1; } else pending++;
    }
    double submit_ms = now_ms() - t0;
    double t1 = now_ms();
    long sweeps = 0;
    while (pending > 0) {
        if (++sweeps > 2000000L) { *errors += pending; break; }
        for (int i = 0; i < n; i++) {
            if (done[i]) continue;
            snprintf(getbuf, sizeof(getbuf), "4:%d", ids[i]);
            const char *r = call_ext(getbuf);
            if (strcmp(r, "[3]") == 0) continue;
            done[i] = 1; pending--;
            if (exact) { if (strcmp(r, exact) != 0) (*errors)++; }
            else if (strncmp(r, prefix, strlen(prefix)) != 0) (*errors)++;
        }
        if (pending > 0) SwitchToThread();
    }
    double poll_ms = now_ms() - t1;
    printf("SUBMITONLY submit_ms=%.1f submit_qps=%.0f poll_ms=%.1f poll_sweeps=%ld\n",
           submit_ms, n * 1000.0 / submit_ms, poll_ms, sweeps);
    free(ids); free(done);
    return submit_ms + poll_ms;
}

static double run_async(const char *query, int n, int window,
                        const char *exact, const char *prefix, long *errors) {
    if (getenv("BENCH_SUBMIT_ONLY")) {
        return run_async_submitonly(query, n, exact, prefix, errors);
    }
    char submit[1024], getbuf[64];
    int *ids = (int *)malloc(sizeof(int) * window);
    char *done = (char *)malloc(window);
    long submitted = 0;
    *errors = 0;
    double t0 = now_ms();
    while (submitted < n) {
        int batch = n - (int)submitted;
        if (batch > window) batch = window;
        int pending = 0;
        for (int i = 0; i < batch; i++) {
            snprintf(submit, sizeof(submit), "2:BENCH:%s", query);
            const char *r = call_ext(submit);
            if (r[0] != '[' || r[1] != '2') { (*errors)++; ids[i] = -1; done[i] = 1; continue; }
            const char *q1 = strchr(r, '"');
            ids[i] = q1 ? atoi(q1 + 1) : -1;
            if (ids[i] < 0) { (*errors)++; done[i] = 1; }
            else { done[i] = 0; pending++; }
        }
        long sweeps = 0;
        while (pending > 0) {
            if (++sweeps > 2000000L) { *errors += pending; break; }
            for (int i = 0; i < batch; i++) {
                if (done[i]) continue;
                snprintf(getbuf, sizeof(getbuf), "4:%d", ids[i]);
                const char *r = call_ext(getbuf);
                if (strcmp(r, "[3]") == 0) continue;
                done[i] = 1; pending--;
                if (exact) { if (strcmp(r, exact) != 0) (*errors)++; }
                else if (strncmp(r, prefix, strlen(prefix)) != 0) (*errors)++;
            }
            if (pending > 0) SwitchToThread();
        }
        submitted += batch;
    }
    free(ids); free(done);
    return now_ms() - t0;
}

int main(int argc, char **argv) {
    if (argc < 6) {
        fprintf(stderr, "usage: bench.exe <dll> <syncN> <asyncN> <tableN> <window> [tableQuery [syncTableN]]\n");
        return 2;
    }
    const char *dll = argv[1];
    int sync_n = atoi(argv[2]), async_n = atoi(argv[3]);
    int table_n = atoi(argv[4]), window = atoi(argv[5]);
    const char *table_query = argc > 6 ? argv[6] : "SELECT * FROM gangs LIMIT 3";
    int sync_table_n = argc > 7 ? atoi(argv[7]) : 0;

    /* Dependencies of the target DLL (e.g. tbbmalloc_x64.dll for old
     * extDB3) sit next to it; plain LoadLibrary would not look there. */
    { char dirbuf[1024];
      snprintf(dirbuf, sizeof(dirbuf), "%s", dll);
      char *slash = strrchr(dirbuf, '\\');
      if (!slash) slash = strrchr(dirbuf, '/');
      if (slash) { *slash = '\0'; SetDllDirectoryA(dirbuf); } }
    HMODULE h = LoadLibraryA(dll);
    if (!h) { printf("RESULT load_error=%lu\n", (unsigned long)GetLastError()); return 1; }
    g_rv = (rv_t)GetProcAddress(h, "RVExtension");
    if (!g_rv) { printf("RESULT sym_error=%lu\n", (unsigned long)GetLastError()); return 1; }

    printf("VERSION=%s\n", call_ext("9:VERSION"));
    printf("ADD_DATABASE=%s\n", call_ext("9:ADD_DATABASE:benchdb"));
    printf("ADD_PROTOCOL=%s\n", call_ext("9:ADD_DATABASE_PROTOCOL:benchdb:SQL:BENCH"));
    printf("PROBE=%s\n", call_ext("0:BENCH:SELECT 1"));
    mem_t idle = get_mem();

    /* warmup: sync + one async batch (opens pooled conns, caches auth) */
    for (int i = 0; i < 100; i++) call_ext("0:BENCH:SELECT 1");
    long werr = 0;
    run_async("SELECT 1", window, window, "[1,[[1]]]", NULL, &werr);
    mem_t warm = get_mem();

    HANDLE th = CreateThread(NULL, 0, sampler, NULL, 0, NULL);
    g_peak_ws = warm.ws; g_peak_priv = warm.priv;

    /* sync */
    double t0 = now_ms();
    long serr = 0;
    for (int i = 0; i < sync_n; i++) {
        if (strcmp(call_ext("0:BENCH:SELECT 1"), "[1,[[1]]]") != 0) serr++;
    }
    double sync_ms = now_ms() - t0;

    /* sync table rows: same table query, sequential on the calling
     * thread via the overflow connection (worker-count independent) */
    char sync_submit[1024];
    snprintf(sync_submit, sizeof(sync_submit), "0:BENCH:%s", table_query);
    double st0 = now_ms();
    long sterr = 0;
    for (int i = 0; i < sync_table_n; i++) {
        if (strncmp(call_ext(sync_submit), "[1,[", 4) != 0) sterr++;
    }
    double sync_table_ms = now_ms() - st0;

    long aerr = 0;
    double async_ms = run_async("SELECT 1", async_n, window, "[1,[[1]]]", NULL, &aerr);

    long terr = 0;
    double tbl_ms = 0;
    if (table_n > 0) tbl_ms = run_async(table_query, table_n, window, NULL, "[1,[", &terr);

    g_stop = 1;
    if (th) { WaitForSingleObject(th, 5000); CloseHandle(th); }
    mem_t endm = get_mem();

    printf("SYNC n=%d ms=%.1f qps=%.0f errors=%ld\n", sync_n, sync_ms,
           sync_n * 1000.0 / sync_ms, serr);
    if (sync_table_n > 0)
        printf("SYNCTABLE n=%d ms=%.1f qps=%.0f errors=%ld query=%s\n", sync_table_n, sync_table_ms,
               sync_table_n * 1000.0 / sync_table_ms, sterr, table_query);
    printf("ASYNC n=%d ms=%.1f qps=%.0f errors=%ld window=%d\n", async_n, async_ms,
           async_n * 1000.0 / async_ms, aerr, window);
    if (table_n > 0)
        printf("TABLE n=%d ms=%.1f qps=%.0f errors=%ld query=%s\n", table_n, tbl_ms,
               table_n * 1000.0 / tbl_ms, terr, table_query);
    printf("MEM idle_ws=%llu warm_ws=%llu peak_ws=%llu peak_priv=%llu end_ws=%llu end_priv=%llu bytes\n",
           (unsigned long long)idle.ws, (unsigned long long)warm.ws,
           (unsigned long long)g_peak_ws, (unsigned long long)g_peak_priv,
           (unsigned long long)endm.ws, (unsigned long long)endm.priv);
    printf("RESULT warm_errors=%ld ok=1\n", werr);
    fflush(stdout);
    return 0;
}
