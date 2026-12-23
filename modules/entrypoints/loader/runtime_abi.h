#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef void (*shroudforge_pass_progress_fn)(
    const char* stage,
    const char* mod_id,
    const char* mod_name,
    uint32_t current,
    uint32_t total,
    void* user);
typedef bool (*shroudforge_pass_cancel_fn)(void* user);

bool shroudforge_prepare_vanilla(const wchar_t* game);
bool shroudforge_prepare_startup(const wchar_t* game);
int32_t shroudforge_prepare_ahead(
    const wchar_t* game,
    const char* target,
    shroudforge_pass_progress_fn progress,
    shroudforge_pass_cancel_fn cancel,
    void* user,
    char* reason,
    size_t reason_size);
void shroudforge_set_pass_progress(shroudforge_pass_progress_fn progress, void* user);
void* shroudforge_create(const wchar_t* game);
bool shroudforge_update(void* handle, double delta_seconds);
void shroudforge_destroy(void* handle);
void shroudforge_game_profile_discovery_log(
    uint8_t level, const wchar_t* game_root, const char* message);

#ifdef __cplusplus
}
#endif
