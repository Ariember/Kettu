// Private, length-prefixed channel to the desktop. Documents can contain newlines
// and are never written to a file, a process argument or the environment.
#ifndef KETTU_SURFACE_H
#define KETTU_SURFACE_H

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    char *title;
    char *document;
    char *bootstrap;
    uint32_t width;
    uint32_t height;
    int capture;
} KettuSurface;

static inline int kettu_u32(uint32_t *out) {
    unsigned char b[4];
    if (fread(b, 1, 4, stdin) != 4) return 0;
    *out = ((uint32_t)b[0] << 24) | ((uint32_t)b[1] << 16) |
           ((uint32_t)b[2] << 8) | b[3];
    return 1;
}

static inline int kettu_string(char **out) {
    uint32_t length;
    if (!kettu_u32(&length) || length > 12u * 1024 * 1024) return 0;
    char *s = (char *)malloc((size_t)length + 1);
    if (!s) return 0;
    if (fread(s, 1, length, stdin) != length || memchr(s, 0, length)) {
        free(s);
        return 0;
    }
    s[length] = 0;
    *out = s;
    return 1;
}

static inline void kettu_free(KettuSurface *config) {
    free(config->title);
    free(config->document);
    free(config->bootstrap);
    memset(config, 0, sizeof(*config));
}

static inline int kettu_start(KettuSurface *config) {
    memset(config, 0, sizeof(*config));
    config->capture = fgetc(stdin);
    if ((config->capture != 0 && config->capture != 1) ||
        !kettu_u32(&config->width) || !kettu_u32(&config->height) ||
        config->width == 0 || config->height == 0 ||
        config->width > 1600 || config->height > 2400 ||
        !kettu_string(&config->title) || !kettu_string(&config->document) ||
        !kettu_string(&config->bootstrap)) {
        kettu_free(config);
        return 0;
    }
    return 1;
}

// Called by the command reader, never the main event loop.
static inline int kettu_read(char **title, char **payload) {
    *title = NULL;
    *payload = NULL;
    int op = fgetc(stdin);
    if (op == 1) return op;
    if (op != 2 && op != 3) return 0;
    if (op == 3 && !kettu_string(title)) return 0;
    if (!kettu_string(payload)) {
        free(*title);
        *title = NULL;
        return 0;
    }
    return op;
}

// Events are emitted in order by the WebKit event loop.
static inline int kettu_write(uint8_t kind, const void *data, size_t length) {
    if ((length && !data) || length > 6u * 1024 * 1024) return 0;
    unsigned char header[] = {
        kind, (unsigned char)(length >> 24), (unsigned char)(length >> 16),
        (unsigned char)(length >> 8), (unsigned char)length
    };
    return fwrite(header, 1, sizeof(header), stdout) == sizeof(header) &&
           (!length || fwrite(data, 1, length, stdout) == length) &&
           fflush(stdout) == 0;
}

#endif
