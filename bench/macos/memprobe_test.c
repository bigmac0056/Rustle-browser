/* Run from the repository root with .stage8-local already created.
 * clang -std=c17 -O2 -Wall -Wextra -Werror bench/macos/memprobe_test.c -o .stage8-local/memprobe-test
 * .stage8-local/memprobe-test
 * This is a file/attribution-policy test, not a process launch or memory sample.
 */
#define main memprobe_application
#include "memprobe.c"
#undef main
#include <assert.h>
#include <fcntl.h>

static void test_webkit_identity(void)
{
    static const struct { const char *n; enum role expected; } cases[] = {
        { "com.apple.WebKit.WebContent", WK_CONTENT },
        { "com.apple.WebKit.Networking", WK_NET },
        { "com.apple.WebKit.GPU", WK_GPU }
    };
    for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
        char known[PATH_MAX] = {0}, backing[PATH_MAX] = {0};
        int n = snprintf(known, sizeof(known),
            "/System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/%s.xpc/Contents/MacOS/%s",
            cases[i].n, cases[i].n);
        assert(n > 0 && (size_t)n < sizeof(known));
        if (!realpath(known, backing)) {
            printf("Unavailable on this macOS: %s\n", cases[i].n);
            continue;
        }
        assert(webkit_role(known) == cases[i].expected);
        assert(webkit_role(backing) == cases[i].expected);
    }
}

static void test_platform_attribution(void)
{
    static const struct { const char *filename, *trusted; } cases[] = {
        { "SetStoreUpdateService",
          "/System/Library/PrivateFrameworks/CascadeSets.framework/Versions/A/XPCServices/"
          "SetStoreUpdateService.xpc/Contents/MacOS/SetStoreUpdateService" },
        { "com.apple.SafariPlatformSupport.Helper",
          "/System/Library/PrivateFrameworks/SafariPlatformSupport.framework/Versions/A/XPCServices/"
          "com.apple.SafariPlatformSupport.Helper.xpc/Contents/MacOS/com.apple.SafariPlatformSupport.Helper" },
        { "MTLCompilerService",
          "/System/Library/Frameworks/Metal.framework/Versions/A/XPCServices/"
          "MTLCompilerService.xpc/Contents/MacOS/MTLCompilerService" },
        { "com.apple.audio.SandboxHelper",
          "/System/Library/Frameworks/AudioToolbox.framework/XPCServices/"
          "com.apple.audio.SandboxHelper.xpc/Contents/MacOS/com.apple.audio.SandboxHelper" }
    };
    struct stat scratch = {0};
    assert(lstat(".stage8-local", &scratch) == 0 && S_ISDIR(scratch.st_mode) && scratch.st_uid == geteuid());
    char dir[] = ".stage8-local/memprobe-test.XXXXXX";
    assert(mkdtemp(dir) != NULL);
    for (size_t i=0; i<sizeof(cases)/sizeof(cases[0]); ++i) {
        char imitation[PATH_MAX] = {0};
        int n = snprintf(imitation, sizeof(imitation), "%s/%s", dir, cases[i].filename);
        assert(n > 0 && (size_t)n < sizeof(imitation));
        int f = open(imitation, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0600);
        assert(f >= 0 && close(f) == 0);
        assert(!owned_platform_assistant(imitation, true, true));
        assert(unlink(imitation) == 0);
        assert(!owned_platform_assistant(cases[i].trusted, false, true));
        assert(!owned_platform_assistant(cases[i].trusted, true, false));
        assert(!owned_platform_assistant(cases[i].trusted, false, false));
        if (access(cases[i].trusted, R_OK) == 0) {
            assert(owned_platform_assistant(cases[i].trusted, true, true));
        } else {
            printf("Unavailable on this macOS: %s\n", cases[i].filename);
        }
    }
    assert(rmdir(dir) == 0);
}

int main(void)
{
    assert(is_exact_platform_file("/bin/sh", "/bin/sh"));
    assert(!is_exact_platform_file("/bin/sh", "/bin/cat"));
    assert(!owned_platform_assistant("/bin/sh", true, true));
    test_webkit_identity();
    test_platform_attribution();
    puts("memprobe attribution policy: OK");
    return 0;
}
