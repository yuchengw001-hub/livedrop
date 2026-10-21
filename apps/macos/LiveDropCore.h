#ifndef LIVEDROP_CORE_H
#define LIVEDROP_CORE_H
#include <stdint.h>
#include <stdbool.h>
// All strings are bounded UTF-8 JSON. No network messages or paths are commands.
// invoke must be thread-safe, may marshal to the main thread, and returns a
// newly allocated NUL-terminated response. release frees that response.
typedef char *(*LDInvoke)(void *context, const char *request);
typedef void (*LDRelease)(void *context, char *response);
char *ld_profile_new(void);
char *ld_local_info(const char *profile);
char *ld_peer_preview(const char *code);
void *ld_start(const char *profile, void *context, LDInvoke invoke, LDRelease release);
bool ld_command(void *handle, const char *json);
bool ld_capture(void *handle, const char *json);
char *ld_snapshot(void *handle);
void ld_free_string(char *text);
// Do not use handle after this call. Stop is asynchronous so worker callbacks
// cannot deadlock the GUI thread. Keep context alive until shutdown callback.
void ld_stop(void *handle);
#endif
