// Test only. One persistent keyboard on the disposable compositor's inherited
// Wayland socket. Never connect to an operator's WAYLAND_DISPLAY.
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>
#include "virtual-keyboard.h"

static struct wl_seat *seat;
static struct zwp_virtual_keyboard_manager_v1 *manager;

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    if (!strcmp(interface, "wl_seat") && !seat)
        seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
    if (!strcmp(interface, "zwp_virtual_keyboard_manager_v1"))
        manager = wl_registry_bind(registry, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
}

static void removed(void *data, struct wl_registry *registry, uint32_t name) {}

static uint32_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

int main(void) {
    if (!getenv("WAYLAND_SOCKET") || !getenv("WLR_BACKENDS") ||
        strcmp(getenv("WLR_BACKENDS"), "headless")) return 1;
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) return 2;
    const struct wl_registry_listener listener = {global, removed};
    wl_registry_add_listener(wl_display_get_registry(display), &listener, NULL);
    if (wl_display_roundtrip(display) < 0 || !manager || !seat) return 3;
    struct zwp_virtual_keyboard_v1 *keyboard =
        zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(manager, seat);
    struct xkb_context *ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    // One deterministic layout for the mixed-script fixture. Headless Sway
    // controls its own layout group. Reserve six unused physical keys on the
    // US map to send actual Cyrillic keysyms without switching groups.
    const char *layout =
        "xkb_keymap {"
        " xkb_keycodes { include \"evdev+aliases(qwerty)\" };"
        " xkb_types { include \"complete\" };"
        " xkb_compatibility { include \"complete\" };"
        " xkb_symbols { include \"pc+us\""
        " replace key <AD06> { [ Cyrillic_pe, Cyrillic_PE ] };"
        " replace key <AD08> { [ Cyrillic_er, Cyrillic_ER ] };"
        " replace key <AC07> { [ Cyrillic_i, Cyrillic_I ] };"
        " replace key <AC08> { [ Cyrillic_ve, Cyrillic_VE ] };"
        " replace key <AB07> { [ Cyrillic_ie, Cyrillic_IE ] };"
        " replace key <AB05> { [ Cyrillic_te, Cyrillic_TE ] };"
        " }; };";
    struct xkb_keymap *map = xkb_keymap_new_from_string(ctx, layout, XKB_KEYMAP_FORMAT_TEXT_V1,
                                                         XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!map) return 4;
    char *text = xkb_keymap_get_as_string(map, XKB_KEYMAP_FORMAT_TEXT_V1);
    int fd = memfd_create("rustle-qa", MFD_CLOEXEC);
    size_t size = strlen(text) + 1;
    if (fd < 0 || write(fd, text, size) != (ssize_t)size) return 5;
    zwp_virtual_keyboard_v1_keymap(keyboard, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, size);
    close(fd);
    free(text);
    if (wl_display_roundtrip(display) < 0) return 6;
    puts("ready");
    fflush(stdout);
    unsigned code, mods;
    while (scanf("%u %u", &code, &mods) == 2) {
        if (code > 127 || (mods & ~5u)) return 7;
        zwp_virtual_keyboard_v1_modifiers(keyboard, mods, 0, 0, 0);
        zwp_virtual_keyboard_v1_key(keyboard, now_ms(), code, WL_KEYBOARD_KEY_STATE_PRESSED);
        if (wl_display_roundtrip(display) < 0) return 8;
        usleep(20000);
        zwp_virtual_keyboard_v1_key(keyboard, now_ms(), code, WL_KEYBOARD_KEY_STATE_RELEASED);
        zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, 0, 0);
        if (wl_display_roundtrip(display) < 0) return 9;
        puts("ok");
        fflush(stdout);
    }
    zwp_virtual_keyboard_v1_destroy(keyboard);
    wl_display_disconnect(display);
    return 0;
}
