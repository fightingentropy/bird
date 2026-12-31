#include "../native/Provider.h"
#include "bird_provider.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define TEXT(value) (const uint8_t *)(value), strlen(value)

int main(void) {
    uint8_t out[65536] = {0};
    assert(!birdprovider_thread_enter());
    assert(!bird_profile(TEXT("unknown"), out, sizeof out));
    size_t need = bird_profile(TEXT("homeTimeline"), out, 1);
    assert(need > 1 && !out[0] && need < sizeof out);
    assert(bird_profile(TEXT("homeTimeline"), out, sizeof out) == need);
    assert(strstr((const char *)out, "\"file_only\":true"));
    assert(strstr((const char *)out, "\"operation\":false"));
    assert(strstr((const char *)out, "\"inherited\":true"));
    memset(out,0,sizeof out);
    assert(bird_profile(TEXT("bookmarks"), out, sizeof out) > 1);
    assert(!strstr((const char *)out, "file_only"));
    size_t n = bird_query_id(TEXT("HomeTimeline"), 0, out, sizeof out);
    assert(n == 8 && !memcmp(out,"custom_X",8));
    n = bird_query_id(TEXT("HomeTimeline"), 1, out, sizeof out);
    assert(n == 11 && !memcmp(out,"custom_Bird",11));
    assert(bird_query_id(TEXT("HomeTimeline"), 2, out, sizeof out) == 22);
    assert(bird_query_id(TEXT("HomeTimeline"), 3, out, sizeof out) == 0);
    assert(!bird_query_id(TEXT("Viewer"), 0, out, sizeof out));
    assert(!bird_query_id(TEXT("Unknown"), UINT64_MAX, out, sizeof out));
    assert(bird_query_id(TEXT("UserByScreenName"), 0, out, sizeof out) == 22);
    assert(bird_session_source()==2);
    assert(bird_session_fd(0)==1 && bird_session_source()==1);
    assert(!bird_session_fd(999999) && !bird_session_source());
    bird_session_clear();
    assert(bird_session_source()==2);
    uint8_t token[64] = {0}, csrf[64] = {0};
    assert(!bird_session_record(TEXT("{\"authToken\":\"invalid;\",\"ct0\":\"test\"}"),0,token,64,csrf,64));
    assert(bird_session_record(TEXT("{\"auth_token\":\"a\",\"ct0\":\"b\",\"saved_at\":100}"),101,token,64,csrf,64));
    assert(token[0]=='a' && csrf[0]=='b');
    assert(!bird_session_record(TEXT("{\"auth_token\":\"a\",\"ct0\":\"b\",\"saved_at\":100}"),86400101,token,64,csrf,64));
    assert(!bird_http(TEXT("GET"), TEXT("//example.invalid"), TEXT("/"), TEXT(""), TEXT(""), 100, out, sizeof out));
    assert(!bird_http(TEXT("POST"), TEXT("/home"), TEXT("/"), TEXT(""), TEXT(""), 100, out, sizeof out));
    assert(!bird_http(TEXT("GET"), TEXT("/i/api/example\n"), TEXT("/"), TEXT(""), TEXT(""), 100, out, sizeof out));
    assert(!bird_asset(TEXT("/"),100,out,sizeof out));
    assert(!bird_asset(TEXT("/responsive-web/client-web/../x.js"),100,out,sizeof out));
    assert(!bird_asset(TEXT("https://x.com/fake.js"),100,out,sizeof out));
    assert(!bird_upload(TEXT("?command=STATUS&media_id=oops"),TEXT(""),TEXT(""),100,out,sizeof out));
    assert(!bird_upload(TEXT(""),TEXT("multipart/form-data; boundary=bird-1\n"),TEXT("abc"),100,out,sizeof out));
    assert(!birdprovider_last_trap_code());
    birdprovider_thread_leave();
    puts("Blood provider, overrides, query order, session and origin checks passed.");
}
