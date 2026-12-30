// Windows media-key / Now Playing bridge placeholder and window-chrome hooks for Corti.
//
// The UI and app share the same `corti_media_*` C ABI on every platform. Windows System
// Media Transport Controls (SMTC) are not wired yet, so the media bridge compiles and no-ops:
// playback controls inside Corti work normally, while hardware media keys do nothing.
//
// `corti_win_*` wraps the window icons/titlebar API exported by Blood's Windows UI host
// (`ui_win.h`) so Blood code can configure the unified titlebar and set the taskbar icon.
#include <stdint.h>
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>

// Exported by pkg/ui's Windows host (win/shell_win.c).
extern void *blood_win_hwnd_for_host(uint64_t host);
extern uint32_t blood_win_set_titlebar(void *hwnd, float height_pt, uint32_t flags,
                                       const float *client_rects_xywh, uint32_t rect_count);

uint64_t corti_media_init(void) {
    return 0u;
}

uint64_t corti_media_poll(void) {
    return 0u;
}

uint64_t corti_media_update(const uint8_t *title, uint64_t title_len,
                            const uint8_t *artist, uint64_t artist_len,
                            const uint8_t *album, uint64_t album_len,
                            uint64_t duration_ms, uint64_t position_ms,
                            uint64_t playing, const uint8_t *art_path, uint64_t art_len) {
    (void)title;
    (void)title_len;
    (void)artist;
    (void)artist_len;
    (void)album;
    (void)album_len;
    (void)duration_ms;
    (void)position_ms;
    (void)playing;
    (void)art_path;
    (void)art_len;
    return 0u;
}

uint64_t corti_win_set_titlebar(uint64_t host, float height_pt,
                                const float *rects, uint64_t rect_len) {
    if (rect_len % 4u != 0u || rect_len / 4u > 256u) return 0u;
    if (rect_len > 0u && !rects) return 0u;
    void *hwnd = blood_win_hwnd_for_host(host);
    if (!hwnd) return 0u;
    uint32_t count = (uint32_t)(rect_len / 4u);
    return (uint64_t)blood_win_set_titlebar(hwnd, height_pt, 0u, rects, count);
}

uint64_t corti_win_set_window_icon(uint64_t host, const uint8_t *path, uint64_t path_len) {
    if (!path || path_len == 0u || path_len > 4096u) return 0u;
    void *hwnd = blood_win_hwnd_for_host(host);
    if (!hwnd) return 0u;
    wchar_t wpath[4096];
    int wlen = MultiByteToWideChar(CP_UTF8, 0u, (const char *)path, (int)path_len, wpath, 4095);
    if (wlen <= 0) return 0u;
    wpath[wlen] = L'\0';
    int big_w = GetSystemMetrics(SM_CXICON);
    int big_h = GetSystemMetrics(SM_CYICON);
    int sm_w = GetSystemMetrics(SM_CXSMICON);
    int sm_h = GetSystemMetrics(SM_CYSMICON);
    HICON big = (HICON)LoadImageW(NULL, wpath, IMAGE_ICON, big_w, big_h, LR_LOADFROMFILE);
    HICON small = (HICON)LoadImageW(NULL, wpath, IMAGE_ICON, sm_w, sm_h, LR_LOADFROMFILE);
    if (!big && !small) return 0u;
    if (big) {
        (void)SendMessageW((HWND)hwnd, WM_SETICON, (WPARAM)ICON_BIG, (LPARAM)big);
    }
    if (small) {
        (void)SendMessageW((HWND)hwnd, WM_SETICON, (WPARAM)ICON_SMALL, (LPARAM)small);
    }
    return 1u;
}
