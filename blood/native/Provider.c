// Native I/O for Blood's provider. Session bytes stay local to this process.
// The HTTP boundary takes relative paths, never arbitrary destinations.
#include "Provider.h"
#ifdef __APPLE__
#include <CoreFoundation/CoreFoundation.h>
#include <Security/Security.h>
#endif
#include <curl/curl.h>
#include <errno.h>
#include <limits.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

extern uint64_t bird_session_record(const uint8_t *, size_t, uint64_t,
                                    uint8_t *, size_t, uint8_t *, size_t);

#define ORIGIN "https://x.com"
#define BIRD_BEARER "AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA"

typedef struct {
    char token[4096], csrf[4096];
} Credentials;

static _Thread_local Credentials supplied;
static _Thread_local int explicit_input;

// Keep the wipe observable even when the buffer is about to leave scope.
static void clear_data(void *data, size_t size) {
    volatile unsigned char *p = data;
    while (size) {
        *p++ = 0;
        size--;
    }
}

void bird_session_clear(void) {
    clear_data(&supplied, sizeof supplied);
    explicit_input = 0;
}

static int decode(Credentials *out, const uint8_t *data, size_t length, uint64_t now) {
    return length > 0 && length <= 65536 &&
           bird_session_record(data, length, now, (uint8_t *)out->token, sizeof out->token,
                               (uint8_t *)out->csrf, sizeof out->csrf) == 1;
}

uint64_t bird_session_fd(uint64_t fd) {
    bird_session_clear();
    explicit_input = 1; // Bad explicit input must not silently use a different account.
    if (fd > INT_MAX) return 0;
    uint8_t json[16385];
    size_t used = 0;
    while (used < sizeof json) {
        ssize_t n = read((int)fd, json + used, sizeof json - used);
        if (n == 0) break;
        if (n < 0) {
            if (errno == EINTR) continue;
            used = 0;
            break;
        }
        used += (size_t)n;
    }
    int ok = decode(&supplied, json, used, 0);
    clear_data(json, sizeof json);
    return ok;
}

static int app_session(Credentials *out) {
#ifdef __APPLE__
    const void *keys[] = { kSecClass, kSecAttrService, kSecAttrAccount,
                           kSecReturnData, kSecMatchLimit };
    const void *values[] = { kSecClassGenericPassword, CFSTR("dev.fightingentropy.bird"),
                             CFSTR("twitter-session"), kCFBooleanTrue, kSecMatchLimitOne };
    CFDictionaryRef query = CFDictionaryCreate(NULL, keys, values, 5,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    if (!query) return 0;
    CFTypeRef item = NULL;
    OSStatus status = SecItemCopyMatching(query, &item);
    CFRelease(query);
    int ok = status == errSecSuccess && item && CFGetTypeID(item) == CFDataGetTypeID() &&
             decode(out, CFDataGetBytePtr(item), (size_t)CFDataGetLength(item),
                    (uint64_t)time(NULL) * 1000);
    if (item) CFRelease(item);
    return ok;
#else
    (void)out;
    return 0;
#endif
}

static int valid_value(const char *text) {
    if (!text || !*text || strlen(text) >= 4096) return 0;
    for (const unsigned char *p = (const unsigned char *)text; *p; ++p)
        if (*p < 33 || *p >= 127 || strchr("\",;\\", *p)) return 0;
    return 1;
}

static int credentials(Credentials *out) {
    if (explicit_input) {
        *out = supplied;
        return out->token[0] && out->csrf[0] ? 1 : 0;
    }
    const char *a = getenv("AUTH_TOKEN"), *c = getenv("CT0");
    if (!a || !*a) a = getenv("TWITTER_AUTH_TOKEN");
    if (!c || !*c) c = getenv("TWITTER_CT0");
    if (!a && !c) return app_session(out) ? 3 : 0;
    if (!a || !c || !valid_value(a) || !valid_value(c)) return 0;
    memcpy(out->token, a, strlen(a) + 1);
    memcpy(out->csrf, c, strlen(c) + 1);
    return 2;
}

uint64_t bird_session_source(void) {
    Credentials login;
    int result = credentials(&login);
    clear_data(&login, sizeof login);
    return result;
}

typedef struct {
    uint8_t *data;
    size_t used, capacity;
    int exceeded;
} Sink;

static size_t append(char *source, size_t width, size_t n, void *user) {
    Sink *sink = user;
    if (width != 1 || n > sink->capacity - sink->used) {
        sink->exceeded = 1;
        return 0;
    }
    if (n) memcpy(sink->data + sink->used, source, n);
    sink->used += n;
    return n;
}

static int field_ok(const uint8_t *s, size_t n) {
    if (!s || !n || n > 1024 * 1024 || s[0] != '/' || (n > 1 && s[1] == '/')) return 0;
    for (size_t i = 0; i < n; ++i)
        if (s[i] < 33 || s[i] > 126 || s[i] == '\\' || s[i] == '#') return 0;
    return 1;
}

static char *absolute_path(const char *base, const uint8_t *path, size_t length) {
    size_t prefix = strlen(base);
    char *url = malloc(prefix + length + 1);
    if (url) {
        memcpy(url, base, prefix);
        memcpy(url + prefix, path, length);
        url[prefix + length] = 0;
    }
    return url;
}

static pthread_once_t setup = PTHREAD_ONCE_INIT;
static int available;
static void start_curl(void) { available = curl_global_init(CURL_GLOBAL_DEFAULT) == CURLE_OK; }

#define MATCH(s,n,literal) ((n) == sizeof(literal)-1 && !memcmp((s), (literal), (n)))
#define OPTION(key, value) do { if (curl_easy_setopt(curl, key, value) != CURLE_OK) goto done; } while (0)
#define HEADER(value) do { struct curl_slist *next = curl_slist_append(headers, value); \
                           if (!next) goto done; headers = next; } while (0)

typedef enum { X_API, SCRIPT, UPLOAD } Destination;

static uint64_t transfer(Destination destination, int post, const uint8_t *path, size_t path_len,
                         const uint8_t *referrer, size_t referrer_len, const uint8_t *type,
                         size_t type_len, const uint8_t *body, size_t body_len, uint64_t timeout_ms,
                         uint8_t *reply, size_t capacity) {
    if (!timeout_ms || timeout_ms>LONG_MAX || !reply || !capacity) return 0;
    const char *base = destination==X_API ? ORIGIN :
        destination==SCRIPT ? "https://abs.twimg.com" : "https://upload.twitter.com/i/media/upload.json";
    pthread_once(&setup, start_curl);
    if (!available) return 0;
    CURL *curl = curl_easy_init();
    if (!curl) return 0;
    Credentials login;
    char cookie[8256], csrf[4128], content_type[96];
    char *url = absolute_path(base, path, path_len);
    char *origin = absolute_path(ORIGIN, referrer, referrer_len);
    const char *proxy = getenv("TWITTER_PROXY");
    struct curl_slist *headers = NULL;
    Sink sink = {reply, 0, capacity < UINT32_MAX ? capacity : UINT32_MAX, 0};
    long status = 0;
    uint64_t result = 0;
    if (!url || !origin) goto done;
    if (destination != SCRIPT) {
        if (!credentials(&login)) goto done;
        snprintf(cookie, sizeof cookie, "Cookie: auth_token=%s; ct0=%s", login.token, login.csrf);
        snprintf(csrf, sizeof csrf, "X-CSRF-Token: %s", login.csrf);
        HEADER(cookie);
        HEADER(csrf);
        HEADER("Authorization: Bearer " BIRD_BEARER);
        HEADER("X-Twitter-Auth-Type: OAuth2Session");
        HEADER("X-Twitter-Active-User: yes");
        HEADER("X-Twitter-Client-Language: en");
        HEADER("Origin: " ORIGIN);
    }
    if (type_len) {
        snprintf(content_type, sizeof content_type, "Content-Type: %.*s", (int)type_len, (const char *)type);
        HEADER(content_type);
    }

    OPTION(CURLOPT_URL, url);
    OPTION(CURLOPT_REFERER, origin);
    OPTION(CURLOPT_FOLLOWLOCATION, 0L);
    OPTION(CURLOPT_NOSIGNAL, 1L);
    OPTION(CURLOPT_TIMEOUT_MS, (long)timeout_ms);
    OPTION(CURLOPT_PROXY, proxy ? proxy : "");
    OPTION(CURLOPT_ACCEPT_ENCODING, "");
    OPTION(CURLOPT_HTTPHEADER, headers);
    OPTION(CURLOPT_WRITEFUNCTION, append);
    OPTION(CURLOPT_WRITEDATA, &sink);
    if (post) {
        OPTION(CURLOPT_POSTFIELDSIZE, (long)body_len);
        OPTION(CURLOPT_POSTFIELDS, body_len ? (const char *)body : "");
    }
    if (curl_easy_perform(curl) == CURLE_OK &&
        curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &status) == CURLE_OK &&
        status >= 100 && status < 600) {
        result = ((uint64_t)status << 32) | sink.used;
    } else if (sink.exceeded) result = UINT64_MAX;
done:
    curl_easy_cleanup(curl);
    for (struct curl_slist *p = headers; p; p = p->next) {
        size_t len = strlen(p->data);
        clear_data(p->data, len);
    }
    curl_slist_free_all(headers);
    clear_data(&login, sizeof login);
    clear_data(cookie, sizeof cookie);
    clear_data(csrf, sizeof csrf);
    free(url);
    free(origin);
    return result;
}

uint64_t bird_http(const uint8_t *method, size_t method_len, const uint8_t *path, size_t path_len,
                   const uint8_t *referrer, size_t referrer_len, const uint8_t *type,
                   size_t type_len, const uint8_t *body, size_t body_len, uint64_t timeout_ms,
                   uint8_t *reply, size_t capacity) {
    if (!method || !field_ok(path, path_len) || !field_ok(referrer, referrer_len) ||
        !reply || !capacity || (body_len && !body) || body_len > INT_MAX ||
        (type_len && !type) || !timeout_ms || timeout_ms > LONG_MAX) return 0;
    int post = MATCH(method, method_len, "POST");
    if (!post && (!MATCH(method, method_len, "GET") || body_len)) return 0;
    if (!(path_len >= 7 && !memcmp(path, "/i/api/", 7)) &&
        (post || !MATCH(path, path_len, "/home"))) return 0;
    if (type_len && !MATCH(type, type_len, "application/json") &&
        !MATCH(type, type_len, "application/x-www-form-urlencoded") &&
        !MATCH(type, type_len, "application/x-www-form-urlencoded;charset=UTF-8")) return 0;

    return transfer(X_API,post,path,path_len,referrer,referrer_len,type,type_len,
                    body,body_len,timeout_ms,reply,capacity);
}

uint64_t bird_asset(const uint8_t *path, size_t length, uint64_t timeout_ms,
                    uint8_t *reply, size_t capacity) {
    static const char prefix[] = "/responsive-web/client-web/";
    static const char legacy[] = "/responsive-web/client-web-legacy/";
    if (!field_ok(path,length) || length<4 || length>2048 || memcmp(path+length-3,".js",3)) return 0;
    size_t begin = 0;
    if (length > sizeof prefix && !memcmp(path,prefix,sizeof prefix-1)) begin = sizeof prefix-1;
    if (length > sizeof legacy && !memcmp(path,legacy,sizeof legacy-1)) begin = sizeof legacy-1;
    if (!begin) return 0;
    for (size_t i=begin; i<length; i++) {
        uint8_t b=path[i];
        if (!((b>='A' && b<='Z') || (b>='a' && b<='z') || (b>='0' && b<='9') ||
              b=='-' || b=='.' || b=='_' || b=='~')) return 0;
    }
    return transfer(SCRIPT,0,path,length,(const uint8_t *)"/",1,NULL,0,NULL,0,
                    timeout_ms,reply,capacity);
}

uint64_t bird_upload(const uint8_t *query, size_t query_len, const uint8_t *type, size_t type_len,
                     const uint8_t *body, size_t body_len, uint64_t timeout_ms,
                     uint8_t *reply, size_t capacity) {
    static const char status[]="?command=STATUS&media_id=";
    static const char multipart[]="multipart/form-data; boundary=bird-";
    if (query_len) {
        if (!query || body_len || type_len || query_len<sizeof status || query_len>96 ||
            memcmp(query,status,sizeof status-1)) return 0;
        for (size_t i=sizeof status-1;i<query_len;i++) if (query[i]<'0'||query[i]>'9') return 0;
    } else {
        query=(const uint8_t *)"";
        if (!body || !body_len || body_len>5243904 || !type || type_len>80) return 0;
        if (!MATCH(type,type_len,"application/x-www-form-urlencoded")) {
            if (type_len<sizeof multipart || memcmp(type,multipart,sizeof multipart-1)) return 0;
            for (size_t i=sizeof multipart-1;i<type_len;i++) if (type[i]<'0'||type[i]>'9') return 0;
        }
    }
    return transfer(UPLOAD,!query_len,query,query_len,(const uint8_t *)"/",1,type,type_len,
                    body,body_len,timeout_ms,reply,capacity);
}
