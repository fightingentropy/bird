// Isolated offline replay. There is no system HTTP or keychain implementation
// in this binary. Each response is read from an untrusted synthetic fixture.
#include "Provider.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

uint64_t bird_session_source(void) { return 2; }
void bird_session_clear(void) {}
uint64_t bird_session_fd(uint64_t fd) { (void)fd; return 0; }

uint64_t bird_http(const uint8_t *method, size_t method_len, const uint8_t *path, size_t path_len,
                   const uint8_t *referrer, size_t referrer_len, const uint8_t *type,
                   size_t type_len, const uint8_t *body, size_t body_len, uint64_t timeout,
                   uint8_t *reply, size_t capacity) {
    static unsigned i;
    char name[64];
    (void)timeout; (void)referrer; (void)referrer_len; (void)type; (void)type_len;
    fprintf(stderr, "%.*s %.*s ", (int)method_len, method, (int)path_len, path);
    if (body_len && body_len < 4096 && !memchr(body, '\n', body_len)) fwrite(body, 1, body_len, stderr);
    fprintf(stderr,"\n");
    snprintf(name,sizeof name,"reply-%u",i++);
    FILE *f=fopen(name,"rb");
    if (!f) return 0;
    unsigned status=0;
    if (fscanf(f,"%u\n",&status)!=1) {fclose(f);return 0;}
    size_t n=fread(reply,1,capacity,f);
    fclose(f);
    return (((uint64_t)status)<<32)|n;
}
uint64_t bird_asset(const uint8_t *path, size_t length, uint64_t timeout_ms,
                    uint8_t *reply, size_t capacity) {
    return bird_http((const uint8_t *)"GET",3,path,length,NULL,0,NULL,0,NULL,0,timeout_ms,reply,capacity);
}
uint64_t bird_upload(const uint8_t *query, size_t query_len, const uint8_t *type, size_t type_len,
                     const uint8_t *body, size_t body_len, uint64_t timeout_ms,
                     uint8_t *reply, size_t capacity) {
    const uint8_t *method=(const uint8_t *)(query_len?"GET":"POST");
    const uint8_t *path=query_len?query:(const uint8_t *)"/upload";
    return bird_http(method,query_len?3:4,path,query_len?query_len:7,NULL,0,type,type_len,body,body_len,
                     timeout_ms,reply,capacity);
}
