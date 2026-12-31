// This binary cannot launch a process or open a socket.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

uint8_t bird_lan(void) { return getenv("TEST_LAN") != NULL; }

uint8_t bird_exec(uint8_t local, const uint8_t *text, uintptr_t size) {
    fputs(local ? "m4mini\n" : "m4mini-ts\n", stdout);
    fwrite(text, 1, size, stdout);
    return 19;
}
