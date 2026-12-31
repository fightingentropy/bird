#ifndef BIRD_PROVIDER_API_H
#define BIRD_PROVIDER_API_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

// Length includes only the UTF-8 payload. A short output receives no bytes.
// Missing feature names and exhausted query ID lists return zero.
uint64_t bird_profile(const uint8_t *label, size_t label_len, uint8_t *out, size_t capacity);
uint64_t bird_query_id(const uint8_t *op, size_t op_len, uint64_t index, uint8_t *out, size_t capacity);

// Reads one JSON credential pair from an inherited descriptor on the calling
// thread. In its absence the process environment or Bird keychain is used.
uint64_t bird_session_fd(uint64_t fd);
uint64_t bird_session_source(void);
void bird_session_clear(void);

// Fixed https://x.com origin. Returns (status << 32) | byte_count, zero on
// failure or UINT64_MAX on overflow. Never replay a mutation on failure.
uint64_t bird_http(const uint8_t *method, size_t method_len, const uint8_t *path, size_t path_len,
                   const uint8_t *referrer_path, size_t referrer_len, const uint8_t *content_type,
                   size_t type_len, const uint8_t *body, size_t body_len, uint64_t timeout_ms,
                   uint8_t *reply, size_t capacity);

// Public script GET only, no session headers. The path must be under
// abs.twimg.com's /responsive-web/client-web[-legacy]/ directory.
uint64_t bird_asset(const uint8_t *path, size_t length, uint64_t timeout_ms,
                    uint8_t *reply, size_t capacity);

// Media transfer is restricted to the existing upload endpoint.
uint64_t bird_upload(const uint8_t *query, size_t query_len, const uint8_t *type, size_t type_len,
                     const uint8_t *body, size_t body_len, uint64_t timeout_ms,
                     uint8_t *reply, size_t capacity);

#ifdef __cplusplus
}
#endif
#endif
