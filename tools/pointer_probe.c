/* Test-only virtual pointer, built with the upstream wlr protocol XML.
 * Refuses normal desktop sessions; smoke.py supplies a private state directory.
 * Usage: pointer-probe x y output-width output-height [click]
 */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wayland-client.h>
#include "wlr-virtual-pointer-client.h"

static struct zwlr_virtual_pointer_manager_v1 *manager;

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data;
    if (!manager && !strcmp(interface, "zwlr_virtual_pointer_manager_v1")) {
        manager = wl_registry_bind(registry, name, &zwlr_virtual_pointer_manager_v1_interface,
                                   version < 2 ? version : 2);
    }
}

static void removed(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data; (void)registry; (void)name;
}

static const struct wl_registry_listener listener = {global, removed};

static int parse_nonneg_int(const char *raw, int *out) {
    if (!raw || raw[0] == '\0' || raw[0] == '-' || raw[0] == '+') return 0;
    errno = 0;
    char *end = NULL;
    long value = strtol(raw, &end, 10);
    if (errno != 0 || end == raw || *end != '\0' || value < 0 || value > INT_MAX) return 0;
    *out = (int)value;
    return 1;
}

static void sleep_ms(long ms) {
    struct timespec req = {ms / 1000, (ms % 1000) * 1000000L};
    struct timespec rem = {0, 0};
    while (nanosleep(&req, &rem) == -1 && errno == EINTR) {
        req = rem;
    }
}

int main(int argc, char **argv) {
    const char *private_env = getenv("SELANDIA_PRIVATE_PROBE");
    const char *state = getenv("XDG_STATE_HOME");
    const char *name = state ? strrchr(state, '/') : NULL;
    if (!private_env || strcmp(private_env, "1") || !name || strncmp(name + 1, "selandia-smoke-", 15)) {
        fprintf(stderr, "Only run inside smoke.py's isolated desktop.\n");
        return 2;
    }
    if (argc != 5 && argc != 6) return 2;
    if (argc == 6 && strcmp(argv[5], "click") != 0) return 2;
    int x = 0, y = 0, width = 0, height = 0;
    if (!parse_nonneg_int(argv[1], &x) || !parse_nonneg_int(argv[2], &y) ||
        !parse_nonneg_int(argv[3], &width) || !parse_nonneg_int(argv[4], &height)) {
        return 2;
    }
    if (width < 1 || height < 1 || x >= width || y >= height) return 2;

    struct wl_display *display = wl_display_connect(NULL);
    if (!display) return 3;
    struct wl_registry *registry = wl_display_get_registry(display);
    if (!registry) {
        wl_display_disconnect(display);
        return 3;
    }
    wl_registry_add_listener(registry, &listener, NULL);
    wl_display_roundtrip(display);
    if (!manager) {
        fprintf(stderr, "Virtual pointer protocol unavailable\n");
        wl_registry_destroy(registry);
        wl_display_disconnect(display);
        return 77;
    }
    struct zwlr_virtual_pointer_v1 *pointer =
        zwlr_virtual_pointer_manager_v1_create_virtual_pointer(manager, NULL);
    if (!pointer) {
        zwlr_virtual_pointer_manager_v1_destroy(manager);
        wl_registry_destroy(registry);
        wl_display_disconnect(display);
        return 3;
    }
    struct timespec ts = {0, 0};
    uint32_t now = 0;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) == 0) {
        uint64_t ms = (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
        now = (uint32_t)ms;
    }
    zwlr_virtual_pointer_v1_motion_absolute(pointer, now, (uint32_t)x, (uint32_t)y,
                                            (uint32_t)width, (uint32_t)height);
    zwlr_virtual_pointer_v1_frame(pointer);
    wl_display_roundtrip(display);
    if (argc == 6) {
        sleep_ms(100);
        zwlr_virtual_pointer_v1_button(pointer, now + 100U, 0x110, WL_POINTER_BUTTON_STATE_PRESSED);
        zwlr_virtual_pointer_v1_frame(pointer);
        wl_display_roundtrip(display);
        sleep_ms(100);
        zwlr_virtual_pointer_v1_button(pointer, now + 200U, 0x110, WL_POINTER_BUTTON_STATE_RELEASED);
        zwlr_virtual_pointer_v1_frame(pointer);
        wl_display_roundtrip(display);
    }
    zwlr_virtual_pointer_v1_destroy(pointer);
    zwlr_virtual_pointer_manager_v1_destroy(manager);
    wl_registry_destroy(registry);
    wl_display_flush(display);
    wl_display_disconnect(display);
    return 0;
}
