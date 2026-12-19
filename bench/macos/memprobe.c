/*
 * Stage 8 macOS memory sampling. No elevation, no actions on measured processes.
 * libproc resource usage is public; the coalition layout is a narrow optional SPI:
 * https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/bsd/sys/proc_info_private.h
 * https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/osfmk/mach/coalition.h
 * The installed kernel may be newer than this reference tag. Follow the SDK
 * for public structures and reject any different SPI response size:
 * a failed/unrecognized response makes the aggregate incomplete.
 */
#define _DARWIN_C_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <inttypes.h>
#include <libproc.h>
#include <mach/mach_time.h>
#include <limits.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/proc.h>
#include <sys/proc_info.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <unistd.h>

enum { COALITION_FLAVOR = 20, RESOURCE_COALITION = 0, MAX_PIDS = 65536 };
struct coalition_info { uint64_t fields[5]; }; /* two IDs + three reserved words */
_Static_assert(sizeof(struct coalition_info) == 40, "Unexpected coalition buffer layout");

enum mode { RUSTLE, CHROME };
enum role { ROOT, WK_CONTENT, WK_NET, WK_GPU, CH_RENDERER, CH_GPU, CH_HELPER, PLATFORM_ASSIST, UNKNOWN };
enum attribution { APP_ROOT, DESCENDANT, COALITION, RESPONSIBILITY, COALITION_AND_RESPONSIBILITY };
struct pidrec {
    pid_t pid, parent;
    uint64_t sec, usec, resource;
    enum role role;
    enum attribution how;
    bool known, possible_cft;
    char name[80];
};
struct scan {
    struct pidrec *rows;
    size_t count;
    unsigned warnings;
    bool verified_root;
};
struct sample {
    struct pidrec process;
    bool valid;
    uint64_t footprint, rss, cpu_ticks, birth;
};
enum warning {
    W_SCAN = 1u << 0,
    W_ROOT = 1u << 1,
    W_COAL = 1u << 2,
    W_ISOLATION = 1u << 3,
    W_FOREIGN = 1u << 4,
    W_ROLES = 1u << 5,
    W_CHURN = 1u << 6,
    W_COUNTER = 1u << 7,
    W_SCOPE = 1u << 8,
    W_GPU_ABSENT = 1u << 9
};
static const struct { unsigned bit; const char *code; } warnings[] = {
    { W_SCAN, "same_uid_process_enumeration_incomplete" },
    { W_ROOT, "root_executable_or_identity_unverified" },
    { W_COAL, "resource_coalition_spi_unavailable" },
    { W_ISOLATION, "root_is_not_in_a_verified_dedicated_launchservices_coalition" },
    { W_FOREIGN, "unrecognized_or_conflicting_process_attribution" },
    { W_ROLES, "expected_browser_helpers_not_attributed" },
    { W_CHURN, "attributed_process_set_or_identity_changed" },
    { W_COUNTER, "process_counters_unavailable" },
    { W_SCOPE, "known_helper_outside_dedicated_coalition" },
    { W_GPU_ABSENT, "no_dedicated_gpu_helper_observed" }
};

typedef pid_t (*responsible_fn)(pid_t);
static responsible_fn responsibility(void)
{
    /* Public SDK libSystem exports this SPI symbol, but there is no public header.
     * Missing symbol is not fatal when tree/isolated coalition already prove scope. */
    return (responsible_fn)dlsym(RTLD_DEFAULT, "responsibility_get_pid_responsible_for_pid");
}

static int probe_coalition(pid_t pid, uint64_t *result)
{
    struct coalition_info r = {0};
    int n = proc_pidinfo(pid, COALITION_FLAVOR, 0, &r, (int)sizeof(r));
    if (n != (int)sizeof(r) || r.fields[RESOURCE_COALITION] == 0) return -1;
    *result = r.fields[RESOURCE_COALITION];
    return 0;
}

static bool read_bsd(pid_t pid, struct pidrec *out)
{
    struct proc_bsdinfo b = {0};
    int n = proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &b, (int)sizeof(b));
    if (n != (int)sizeof(b) || b.pbi_pid != (uint32_t)pid
        || b.pbi_uid != geteuid() || b.pbi_status == SZOMB || (b.pbi_flags & PROC_FLAG_INEXIT))
        return false;
    out->pid = pid;
    out->parent = (pid_t)b.pbi_ppid;
    out->sec = b.pbi_start_tvsec;
    out->usec = b.pbi_start_tvusec;
    /* Only a prefilter for whether to read the path of a possible detached CfT helper.
     * BSD's executable name is truncated; it is never by itself attribution. */
    out->possible_cft = strncmp(b.pbi_name, "Google Chrome f", 15) == 0
        || strncmp(b.pbi_comm, "Google Chrome f", 15) == 0
        || strncmp(b.pbi_name, "chrome_crashpad", 15) == 0
        || strncmp(b.pbi_comm, "chrome_crashpad", 15) == 0;
    return out->sec > 0;
}

static bool same_identity(const struct pidrec *a, const struct pidrec *b)
{
    return a->pid == b->pid && a->sec == b->sec && a->usec == b->usec;
}

static bool executable(pid_t pid, char path[PROC_PIDPATHINFO_MAXSIZE])
{
    memset(path, 0, PROC_PIDPATHINFO_MAXSIZE);
    int n = proc_pidpath(pid, path, PROC_PIDPATHINFO_MAXSIZE);
    return n > 0 && n < PROC_PIDPATHINFO_MAXSIZE && path[0] == '/'
        && memchr(path, '\0', PROC_PIDPATHINFO_MAXSIZE) != NULL;
}

static const char *basename_of(const char *path)
{
    const char *slash = strrchr(path, '/');
    return slash ? slash + 1 : path;
}

static bool known_root(const char *path, enum mode mode, size_t *bundle_len)
{
    const char *part = strstr(path, "/Contents/MacOS/");
    if (part == NULL || part - path < 4 || strncmp(part - 4, ".app", 4) != 0
        || strchr(part + strlen("/Contents/MacOS/"), '/') != NULL)
        return false;
    *bundle_len = (size_t)(part - path);
    const char *name = basename_of(path);
    return mode == CHROME ? strcmp(name, "Google Chrome for Testing") == 0
      : strcmp(name, "rustle") == 0 || strcmp(name, "Rustle") == 0
        || strcmp(name, "Rustle Bench") == 0 || strcmp(name, "rustle-bench") == 0;
}

static bool expected_executable(pid_t pid, const char *expected)
{
    char raw[PROC_PIDPATHINFO_MAXSIZE] = {0}, canonical[PATH_MAX] = {0};
    return executable(pid, raw) && realpath(raw, canonical) != NULL
        && strcmp(canonical, expected) == 0;
}

static bool is_exact_platform_file(const char *trusted, const char *reported)
{
    struct stat original = {0}, actual = {0};
    return stat(trusted, &original) == 0 && stat(reported, &actual) == 0
        && S_ISREG(original.st_mode) && S_ISREG(actual.st_mode)
        && original.st_uid == 0 && (original.st_mode & (S_IWGRP | S_IWOTH)) == 0
        && original.st_dev == actual.st_dev && original.st_ino == actual.st_ino;
}

static bool platform_assistant(const char *path)
{
    /* Observed on the benchmark Mac as launchd-managed processes with both the
     * browser's dedicated resource coalition and the browser root as responsible
     * PID. Never apply this path check alone; both links are required by the caller. */
    const char *n = basename_of(path);
    if (strcmp(n, "SetStoreUpdateService") == 0)
        return is_exact_platform_file(
            "/System/Library/PrivateFrameworks/CascadeSets.framework/Versions/A/XPCServices/"
            "SetStoreUpdateService.xpc/Contents/MacOS/SetStoreUpdateService", path);
    if (strcmp(n, "com.apple.SafariPlatformSupport.Helper") == 0)
        return is_exact_platform_file(
            "/System/Library/PrivateFrameworks/SafariPlatformSupport.framework/Versions/A/XPCServices/"
            "com.apple.SafariPlatformSupport.Helper.xpc/Contents/MacOS/com.apple.SafariPlatformSupport.Helper", path);
    if (strcmp(n, "MTLCompilerService") == 0)
        return is_exact_platform_file(
            "/System/Library/Frameworks/Metal.framework/Versions/A/XPCServices/"
            "MTLCompilerService.xpc/Contents/MacOS/MTLCompilerService", path);
    if (strcmp(n, "com.apple.audio.SandboxHelper") == 0)
        return is_exact_platform_file(
            "/System/Library/Frameworks/AudioToolbox.framework/XPCServices/"
            "com.apple.audio.SandboxHelper.xpc/Contents/MacOS/com.apple.audio.SandboxHelper", path);
    return false;
}

static bool owned_platform_assistant(const char *path, bool in_coalition, bool responsible_root)
{
    return in_coalition && responsible_root && platform_assistant(path);
}

static enum role webkit_role(const char *path)
{
    static const struct { const char *name; enum role role; } xpc[] = {
        { "com.apple.WebKit.WebContent", WK_CONTENT },
        { "com.apple.WebKit.WebContent.Development", WK_CONTENT },
        { "com.apple.WebKit.WebContent.EnhancedSecurity", WK_CONTENT },
        { "com.apple.WebKit.WebContent.CaptivePortal", WK_CONTENT },
        { "com.apple.WebKit.Networking", WK_NET },
        { "com.apple.WebKit.GPU", WK_GPU }
    };
    const char *n = basename_of(path);
    for (size_t i = 0; i < sizeof(xpc) / sizeof(xpc[0]); i++) {
        if (strcmp(n, xpc[i].name) != 0) continue;
        char trusted[PATH_MAX] = {0};
        int written = snprintf(trusted, sizeof(trusted),
            "/System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/%s.xpc/Contents/MacOS/%s", n, n);
        if (written < 0 || (size_t)written >= sizeof(trusted)) return UNKNOWN;
        /* libproc can report the backing OS Cryptex path instead of its public
         * System Library path. Compare the exact same root-owned service binary
         * rather than allowlisting a broad Cryptex prefix or trusting names. */
        if (!is_exact_platform_file(trusted, path)) return UNKNOWN;
        return xpc[i].role;
    }
    return UNKNOWN;
}

static enum role chrome_role(const char *path, const char *expected, size_t bundle)
{
    static const char part[] = "/Contents/Frameworks/Google Chrome for Testing Framework.framework/";
    if (strncmp(path, expected, bundle) != 0
        || strncmp(path + bundle, part, sizeof(part) - 1) != 0)
        return UNKNOWN;
    const char *n = basename_of(path);
    if (strcmp(n, "Google Chrome for Testing Helper (Renderer)") == 0
        || strcmp(n, "Google Chrome for Testing Helper (Aperitif Renderer)") == 0) return CH_RENDERER;
    if (strcmp(n, "Google Chrome for Testing Helper (GPU)") == 0
        || strcmp(n, "Google Chrome for Testing Helper (Aperitif GPU)") == 0) return CH_GPU;
    if (strcmp(n, "Google Chrome for Testing Helper") == 0
        || strcmp(n, "Google Chrome for Testing Helper (Alerts)") == 0
        || strcmp(n, "Google Chrome for Testing Helper (Plugin)") == 0
        || strcmp(n, "Google Chrome for Testing Helper (Aperitif)") == 0
        || strcmp(n, "Google Chrome for Testing Helper (Aperitif Alerts)") == 0
        || strcmp(n, "chrome_crashpad_handler") == 0) return CH_HELPER;
    return UNKNOWN;
}

static int cmp_pid(const void *opaque_a, const void *opaque_b)
{
    const struct pidrec *a = opaque_a, *b = opaque_b;
    return (a->pid > b->pid) - (a->pid < b->pid);
}

static struct pidrec *find_pid(const struct scan *s, pid_t pid)
{
    struct pidrec key = { .pid = pid };
    if (s->count == 0) return NULL;
    return bsearch(&key, s->rows, s->count, sizeof(key), cmp_pid);
}

static bool descends(const struct scan *s, const struct pidrec *r, const struct pidrec *root)
{
    pid_t p = r->parent;
    /* A parent started after its apparent child is actually a reused PID. */
    for (unsigned i = 0; i < 256 && p > 1 && p != r->pid; i++) {
        struct pidrec *owner = find_pid(s, p);
        if (owner == NULL || owner->sec > r->sec
            || (owner->sec == r->sec && owner->usec > r->usec)) return false;
        if (p == root->pid) return true;
        p = owner->parent;
        r = owner;
    }
    return false;
}

static bool enumerate(struct scan *s)
{
    /* PROC_UID_ONLY selects this euid in the kernel; only BSD identities and coalition
     * IDs (not argv, env, browser data or paths) are read for unrelated processes. */
    int bytes = proc_listpids(PROC_UID_ONLY, geteuid(), NULL, 0);
    int hint = (bytes > 0 ? bytes / (int)sizeof(pid_t) : 0) + 256;
    for (int cap = hint; cap <= MAX_PIDS;) {
        pid_t *pids = calloc((size_t)cap, sizeof(*pids));
        if (pids == NULL) return false;
        int got = proc_listpids(PROC_UID_ONLY, geteuid(), pids, cap * (int)sizeof(*pids));
        if (got > 0 && got < cap * (int)sizeof(*pids) && got % (int)sizeof(*pids) == 0) {
            size_t count = (size_t)got / sizeof(*pids);
            s->rows = calloc(count, sizeof(*s->rows));
            if (s->rows == NULL) { free(pids); return false; }
            for (size_t i = 0; i < count; i++) {
                struct pidrec r = {0};
                errno = 0;
                if (pids[i] > 1 && read_bsd(pids[i], &r))
                    s->rows[s->count++] = r;
                else if (errno == EACCES || errno == EPERM) s->warnings |= W_SCAN;
            }
            free(pids);
            qsort(s->rows, s->count, sizeof(*s->rows), cmp_pid);
            /* Never double count even if a kernel list contained duplicate PIDs. */
            for (size_t i = 1; i < s->count; i++)
                if (s->rows[i - 1].pid == s->rows[i].pid) return false;
            return true;
        }
        free(pids);
        if (got <= 0 || cap == MAX_PIDS) return false;
        cap = cap > MAX_PIDS / 2 ? MAX_PIDS : cap * 2;
    }
    return false;
}

static struct scan find_group(pid_t pid, enum mode mode, const char *expected, size_t bundle,
                              responsible_fn resp)
{
    struct scan s = {0};
    if (!enumerate(&s)) {
        s.warnings |= W_SCAN;
        return s;
    }
    struct pidrec *root = find_pid(&s, pid);
    if (root == NULL || !expected_executable(pid, expected)) {
        s.warnings |= W_ROOT;
        return s;
    }
    s.verified_root = true;
    root->role = ROOT;
    root->known = true;
    root->how = APP_ROOT;
    (void)snprintf(root->name, sizeof(root->name), "%s", basename_of(expected));

    uint64_t own_coalition = 0;
    if (probe_coalition(pid, &root->resource) != 0
        || probe_coalition(getpid(), &own_coalition) != 0)
        s.warnings |= W_COAL;
    pid_t owner = resp ? resp(pid) : (pid_t)-1;
    bool dedicated = (s.warnings & W_COAL) == 0 && root->resource != own_coalition
        && root->parent == 1 && (owner <= 1 || owner == pid);
    if (!dedicated) s.warnings |= W_ISOLATION;

    bool have_web = false, have_network = false, have_renderer = false, have_gpu = false;
    for (size_t i = 0; i < s.count; i++) {
        struct pidrec *candidate = &s.rows[i];
        if (candidate == root) continue;
        bool child = descends(&s, candidate, root);
        if (!dedicated && !child) continue;
        errno = 0;
        int coalition_ok = dedicated ? probe_coalition(candidate->pid, &candidate->resource) : -1;
        if (dedicated && coalition_ok != 0 && (errno == EACCES || errno == EPERM))
            s.warnings |= W_SCAN;
        bool in_coalition = dedicated && coalition_ok == 0 && candidate->resource == root->resource;
        pid_t responsible_pid = resp ? resp(candidate->pid) : (pid_t)-1;
        bool attributed = responsible_pid == pid;
        bool related = child || in_coalition || attributed;
        bool check_bundle = dedicated && mode == CHROME && candidate->possible_cft;
        if (!related && !check_bundle) continue;
        char path[PROC_PIDPATHINFO_MAXSIZE] = {0};
        if (!executable(candidate->pid, path)) {
            if (related) s.warnings |= W_FOREIGN;
            continue;
        }
        enum role role = mode == RUSTLE ? webkit_role(path) : chrome_role(path, expected, bundle);
        if (!related) {
            /* A known helper or another root in this exact fixture bundle must not go
             * unnoticed merely because it escaped PPID, coalition and responsibility. */
            if (role != UNKNOWN || strcmp(path, expected) == 0) s.warnings |= W_SCOPE;
            continue;
        }
        if (role == UNKNOWN && owned_platform_assistant(path, in_coalition, attributed))
            role = PLATFORM_ASSIST;
        if (role == UNKNOWN
            || (!child && in_coalition && responsible_pid > 1 && responsible_pid != candidate->pid
                && responsible_pid != pid)) {
            /* Root is not the only plausible owner. Do not read the candidate's counters. */
            s.warnings |= W_FOREIGN;
            continue;
        }
        struct pidrec current = {0};
        if (!read_bsd(candidate->pid, &current) || !same_identity(candidate, &current)) {
            s.warnings |= W_CHURN;
            continue;
        }
        if (dedicated && !in_coalition) {
            /* Responsibility alone does not prove an out-of-coalition service is exclusive. */
            s.warnings |= W_SCOPE;
            if (!child) continue;
        }
        candidate->role = role;
        candidate->how = role == PLATFORM_ASSIST ? COALITION_AND_RESPONSIBILITY
            : child ? DESCENDANT : in_coalition ? COALITION : RESPONSIBILITY;
        candidate->known = true;
        (void)snprintf(candidate->name, sizeof(candidate->name), "%s", basename_of(path));
        have_web |= role == WK_CONTENT;
        have_network |= role == WK_NET;
        have_renderer |= role == CH_RENDERER;
        have_gpu |= role == WK_GPU || role == CH_GPU;
    }
    if (mode == RUSTLE ? (!have_web || !have_network) : !have_renderer)
        s.warnings |= W_ROLES;
    if (!have_gpu) s.warnings |= W_GPU_ABSENT;
    struct pidrec check = {0};
    if (!read_bsd(pid, &check) || !same_identity(root, &check) || !expected_executable(pid, expected))
        s.warnings |= W_ROOT;
    return s;
}

static bool measure(struct sample *v)
{
    struct pidrec before = {0}, after = {0};
    struct rusage_info_v0 info = {0};
    pid_t pid = v->process.pid;
    if (!read_bsd(pid, &before) || !same_identity(&v->process, &before)
        || proc_pid_rusage(pid, RUSAGE_INFO_V0, (rusage_info_t *)&info) != 0
        || !read_bsd(pid, &after) || !same_identity(&v->process, &after)
        || info.ri_proc_start_abstime == 0 || info.ri_proc_exit_abstime != 0
        || info.ri_phys_footprint == 0 || info.ri_resident_size == 0)
        return false;
    v->footprint = info.ri_phys_footprint;
    v->rss = info.ri_resident_size;
    v->cpu_ticks = info.ri_user_time + info.ri_system_time;
    v->birth = info.ri_proc_start_abstime;
    return true;
}

static void json_string(const char *value)
{
    putchar('"');
    for (const unsigned char *p = (const unsigned char *)value; *p; ++p) {
        if (*p == '"' || *p == '\\') { putchar('\\'); putchar(*p); }
        else if (*p < 32 || *p > 126) printf("\\u%04x", (unsigned)*p);
        else putchar(*p);
    }
    putchar('"');
}

static void output(pid_t root, const char *kind, unsigned problems, const struct sample *v,
                   size_t n, uint64_t footprint, uint64_t rss)
{
    static const char *why[] = {
        "root", "descendant", "resource_coalition", "responsibility", "resource_coalition_and_responsibility"
    };
    bool complete = n > 0 && (problems & ~(unsigned)W_GPU_ABSENT) == 0;
    printf("{\"mach_ticks\":%" PRIu64 ",", mach_absolute_time());
    printf("\"root_pid\":%d,\"kind\":", root); json_string(kind);
    printf(",\"complete\":%s,\"processes\":[", complete ? "true" : "false");
    for (size_t i = 0; i < n; ++i) {
        const struct sample *item = &v[i];
        if (i) putchar(',');
        printf("{\"pid\":%d,\"name\":", item->process.pid);
        json_string(item->process.name);
        fputs(",\"attribution\":", stdout); json_string(why[item->process.how]);
        if (item->valid)
            printf(",\"cpu_ticks\":%" PRIu64 ",\"birth\":%" PRIu64,
                   item->cpu_ticks, item->birth);
        if (item->valid)
            printf(",\"physical_footprint_bytes\":%" PRIu64 ",\"rss_bytes\":%" PRIu64 "}",
                   item->footprint, item->rss);
        else fputs(",\"physical_footprint_bytes\":null,\"rss_bytes\":null}", stdout);
    }
    fputs("],\"warnings\":[", stdout);
    unsigned sep = 0;
    for (size_t j = 0; j < sizeof(warnings) / sizeof(warnings[0]); ++j) {
        if ((problems & warnings[j].bit) != 0) {
            if (sep++) putchar(',');
            json_string(warnings[j].code);
        }
    }
    if (complete)
        printf("],\"total_physical_footprint_bytes\":%" PRIu64 ",\"total_rss_bytes\":%" PRIu64 "}\n",
               footprint, rss);
    else fputs("],\"total_physical_footprint_bytes\":null,\"total_rss_bytes\":null}\n", stdout);
}

int main(int argc, char **argv)
{
    if (argc != 4 || (strcmp(argv[2], "rustle") != 0 && strcmp(argv[2], "chrome") != 0)) {
        fputs("Use: memprobe ROOT_PID rustle|chrome EXPECTED_APP_EXECUTABLE\n", stderr);
        return 2;
    }
    char *end = NULL;
    errno = 0;
    long value = strtol(argv[1], &end, 10);
    if (errno != 0 || end == argv[1] || *end || value <= 1 || value > INT_MAX || geteuid() == 0)
        return 2;
    pid_t pid = (pid_t)value;
    enum mode mode = strcmp(argv[2], "chrome") == 0 ? CHROME : RUSTLE;
    char expected[PATH_MAX] = {0};
    size_t bundle = 0;
    if (realpath(argv[3], expected) == NULL || !known_root(expected, mode, &bundle)) {
        output(pid, argv[2], W_ROOT, NULL, 0, 0, 0);
        return 0;
    }
    responsible_fn resp = responsibility();
    struct scan first = find_group(pid, mode, expected, bundle, resp);
    size_t count = 0;
    for (size_t i = 0; i < first.count; i++)
        if (first.rows[i].known) count++;
    struct sample *samples = count ? calloc(count, sizeof(*samples)) : NULL;
    if (count && samples == NULL) {
        output(pid, argv[2], first.warnings | W_SCAN, NULL, 0, 0, 0);
        free(first.rows);
        return 0;
    }
    uint64_t fp = 0, rss = 0;
    size_t w = 0;
    unsigned problems = first.warnings;
    for (size_t i = 0; i < first.count; i++) {
        if (!first.rows[i].known) continue;
        struct sample *v = &samples[w++];
        v->process = first.rows[i];
        v->valid = measure(v);
        if (!v->valid || UINT64_MAX - fp < v->footprint || UINT64_MAX - rss < v->rss)
            problems |= W_COUNTER;
        else { fp += v->footprint; rss += v->rss; }
    }
    struct scan second = find_group(pid, mode, expected, bundle, resp);
    problems |= second.warnings;
    size_t before = 0, after = 0;
    for (size_t i = 0; i < second.count; i++) if (second.rows[i].known) after++;
    for (size_t i = 0; i < first.count; i++) {
        const struct pidrec *prior = &first.rows[i];
        if (!prior->known) continue;
        before++;
        const struct pidrec *now = find_pid(&second, prior->pid);
        if (now == NULL || !now->known || !same_identity(prior, now)
            || prior->how != now->how || prior->role != now->role || prior->resource != now->resource)
            problems |= W_CHURN;
    }
    if (before != after || first.verified_root != second.verified_root) problems |= W_CHURN;
    output(pid, argv[2], problems, samples, count, fp, rss);
    free(first.rows);
    free(second.rows);
    free(samples);
    return ferror(stdout) ? 1 : 0;
}
