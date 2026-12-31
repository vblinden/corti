// Windows media-key / Now Playing bridge (System Media Transport Controls) and window-chrome
// hooks for Corti.
//
// The WinRT SMTC interfaces are reached through their vtables, declared here slot by slot from
// the Windows SDK IDL (`windows.media.idl`, `windows.storage.streams.idl`,
// `windows.foundation.idl`), and combase.dll is loaded at runtime. That keeps the bridge a
// plain C file with no C++/WinRT or runtimeobject.lib dependency. Event handlers run on system
// threads and only enqueue commands for the UI thread (`corti_media_poll`).
//
// `corti_win_*` wraps the window icons/titlebar API exported by Blood's Windows UI host
// (`ui_win.h`) so Blood code can configure the unified titlebar and set the taskbar icon.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <shellapi.h>
#include <shobjidl.h>

// Exported by pkg/ui's Windows host (win/shell_win.c).
extern void *blood_win_hwnd_for_host(uint64_t host);
extern uint32_t blood_win_set_titlebar(void *hwnd, float height_pt, uint32_t flags,
                                       const float *client_rects_xywh, uint32_t rect_count);

#ifndef RPC_E_CHANGED_MODE
#define RPC_E_CHANGED_MODE ((HRESULT)0x80010106L)
#endif

typedef struct HSTRING__ *HStr;

static struct {
    HRESULT(WINAPI *RoInitialize)(int);
    HRESULT(WINAPI *RoGetActivationFactory)(HStr, REFIID, void **);
    HRESULT(WINAPI *RoActivateInstance)(HStr, void **);
    HRESULT(WINAPI *WindowsCreateString)(const wchar_t *, UINT32, HStr *);
    HRESULT(WINAPI *WindowsDeleteString)(HStr);
} g_rt;

// GUIDs from windows.media.idl / windows.foundation.idl / windows.storage.streams.idl.
static const GUID kIidUnknown = { 0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidAgile = { 0x94ea2b94, 0xe9cc, 0x49e0, { 0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90 } };
static const GUID kIidInterop = { 0xddb0472d, 0xc911, 0x4a1f, { 0x86, 0xd9, 0xdc, 0x3d, 0x71, 0xa9, 0x5f, 0x5a } };
static const GUID kIidControls = { 0x99fa3ff4, 0x1742, 0x42a6, { 0x90, 0x2e, 0x08, 0x7d, 0x41, 0xf9, 0x65, 0xec } };
static const GUID kIidControls2 = { 0xea98d2f6, 0x7f3c, 0x4af2, { 0xa5, 0x86, 0x72, 0x88, 0x98, 0x08, 0xef, 0xb1 } };
static const GUID kIidTimeline = { 0x5125316a, 0xc3a2, 0x475b, { 0x85, 0x07, 0x93, 0x53, 0x4d, 0xc8, 0x8f, 0x15 } };
static const GUID kIidMusic2 = { 0x00368462, 0x97d3, 0x44b9, { 0xb0, 0x0f, 0x00, 0x8a, 0xfc, 0xef, 0xaf, 0x18 } };
static const GUID kIidButtonHandler = { 0x0557e996, 0x7b23, 0x5bae, { 0xaa, 0x81, 0xea, 0x0d, 0x67, 0x11, 0x43, 0xa4 } };
static const GUID kIidSeekHandler = { 0x44e34f15, 0xbdc0, 0x50a7, { 0xac, 0xe4, 0x39, 0xe9, 0x1f, 0xb7, 0x53, 0xf1 } };
static const GUID kIidUriFactory = { 0x44a9796f, 0x723e, 0x4fdf, { 0xa2, 0x18, 0x03, 0x3e, 0x75, 0xb0, 0xc0, 0x84 } };
static const GUID kIidStreamRefStatics = { 0x857309dc, 0x3fbf, 0x4e7d, { 0x98, 0x6f, 0xef, 0x3b, 0x1a, 0x07, 0xa9, 0x64 } };

// A vtable slot: IUnknown 0-2, IInspectable 3-5, then the interface's own in IDL order.
#define SLOT(o, i, T) ((T)((*(void *const *const *)(o))[i]))

typedef HRESULT(STDMETHODCALLTYPE *FnQi)(void *, REFIID, void **);
typedef ULONG(STDMETHODCALLTYPE *FnRelease)(void *);
typedef HRESULT(STDMETHODCALLTYPE *FnU32)(void *, UINT32);
typedef HRESULT(STDMETHODCALLTYPE *FnI64)(void *, INT64);
typedef HRESULT(STDMETHODCALLTYPE *FnBool)(void *, unsigned char);
typedef HRESULT(STDMETHODCALLTYPE *FnHstr)(void *, HStr);
typedef HRESULT(STDMETHODCALLTYPE *FnObj)(void *, void *);
typedef HRESULT(STDMETHODCALLTYPE *FnOut)(void *, void **);
typedef HRESULT(STDMETHODCALLTYPE *FnHstrOut)(void *, HStr, void **);
typedef HRESULT(STDMETHODCALLTYPE *FnObjOut)(void *, void *, void **);
typedef HRESULT(STDMETHODCALLTYPE *FnNone)(void *);
typedef HRESULT(STDMETHODCALLTYPE *FnAdd)(void *, void *, INT64 *);
typedef HRESULT(STDMETHODCALLTYPE *FnWindow)(void *, HWND, REFIID, void **);
typedef HRESULT(STDMETHODCALLTYPE *FnGetU32)(void *, UINT32 *);
typedef HRESULT(STDMETHODCALLTYPE *FnGetI64)(void *, INT64 *);

enum {
    /* ISystemMediaTransportControls */
    C_PUT_STATUS = 7,
    C_GET_UPDATER = 8,
    C_PUT_ENABLED = 11,
    C_PUT_PLAY = 13,
    C_PUT_PAUSE = 17,
    C_PUT_PREV = 25,
    C_PUT_NEXT = 27,
    C_ADD_BUTTON = 32,
    /* ISystemMediaTransportControls2 */
    C2_UPDATE_TIMELINE = 12,
    C2_ADD_SEEK = 13,
    /* ISystemMediaTransportControlsDisplayUpdater */
    U_PUT_TYPE = 7,
    U_PUT_THUMBNAIL = 11,
    U_GET_MUSIC = 12,
    U_CLEAR = 16,
    U_UPDATE = 17,
    /* IMusicDisplayProperties / IMusicDisplayProperties2 */
    M_PUT_TITLE = 7,
    M_PUT_ALBUM_ARTIST = 9,
    M_PUT_ARTIST = 11,
    M2_PUT_ALBUM = 7,
    /* IUriRuntimeClassFactory, IRandomAccessStreamReferenceStatics */
    F_CREATE_URI = 6,
    S_FROM_URI = 7,
    /* ISystemMediaTransportControlsTimelineProperties */
    T_PUT_START = 7,
    T_PUT_END = 9,
    T_PUT_MIN = 11,
    T_PUT_MAX = 13,
    T_PUT_POS = 15,
    /* event args getters */
    A_GET = 6,
    /* ISystemMediaTransportControlsInterop */
    I_GET_FOR_WINDOW = 6
};

enum { ST_CLOSED = 0, ST_PLAYING = 3, ST_PAUSED = 4 }; /* MediaPlaybackStatus */
enum { B_PLAY = 0, B_PAUSE = 1, B_STOP = 2, B_NEXT = 6, B_PREV = 7 }; /* SMTC buttons */
enum { MUSIC_TYPE = 1 }; /* MediaPlaybackType.Music */

// Command codes shared with src/media.blood: 1 play, 2 pause, 4 next, 5 prev, 6 seek.
#define CMD_CAP 64u
static SRWLOCK g_q_mu = SRWLOCK_INIT;
static uint64_t g_q[CMD_CAP];
static uint32_t g_q_head = 0u;
static uint32_t g_q_tail = 0u;

static void enqueue_cmd(uint32_t code, uint64_t value) {
    uint64_t packed = (value << 8u) | (uint64_t)(code & 0xFFu);
    AcquireSRWLockExclusive(&g_q_mu);
    uint32_t next = (g_q_tail + 1u) % CMD_CAP;
    if (next != g_q_head) {
        g_q[g_q_tail] = packed;
        g_q_tail = next;
    }
    ReleaseSRWLockExclusive(&g_q_mu);
}

uint64_t corti_media_poll(void) {
    uint64_t out = 0u;
    AcquireSRWLockExclusive(&g_q_mu);
    if (g_q_head != g_q_tail) {
        out = g_q[g_q_head];
        g_q_head = (g_q_head + 1u) % CMD_CAP;
    }
    ReleaseSRWLockExclusive(&g_q_mu);
    return out;
}

// WinRT typed event handlers: static objects, kept for process lifetime.
typedef struct Handler Handler;
typedef struct {
    HRESULT(STDMETHODCALLTYPE *QueryInterface)(Handler *, REFIID, void **);
    ULONG(STDMETHODCALLTYPE *AddRef)(Handler *);
    ULONG(STDMETHODCALLTYPE *Release)(Handler *);
    HRESULT(STDMETHODCALLTYPE *Invoke)(Handler *, void *, void *);
} HandlerVtbl;
struct Handler {
    const HandlerVtbl *v;
    const GUID *iid;
};

static HRESULT STDMETHODCALLTYPE h_qi(Handler *h, REFIID r, void **out) {
    if (IsEqualGUID(r, &kIidUnknown) || IsEqualGUID(r, &kIidAgile) || IsEqualGUID(r, h->iid)) {
        *out = h;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE h_ref(Handler *h) {
    (void)h;
    return 1u;
}

static HRESULT STDMETHODCALLTYPE on_button(Handler *h, void *sender, void *args) {
    (void)h;
    (void)sender;
    UINT32 b = 0xFFFFFFFFu;
    if (!args || FAILED(SLOT(args, A_GET, FnGetU32)(args, &b))) return S_OK;
    switch (b) {
    case B_PLAY: enqueue_cmd(1u, 0u); break;
    case B_PAUSE: enqueue_cmd(2u, 0u); break;
    case B_STOP: enqueue_cmd(2u, 0u); break;
    case B_NEXT: enqueue_cmd(4u, 0u); break;
    case B_PREV: enqueue_cmd(5u, 0u); break;
    default: break;
    }
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE on_seek(Handler *h, void *sender, void *args) {
    (void)h;
    (void)sender;
    INT64 t = -1; // TimeSpan in 100 ns units
    if (args && SUCCEEDED(SLOT(args, A_GET, FnGetI64)(args, &t)) && t >= 0) {
        enqueue_cmd(6u, (uint64_t)(t / 10000));
    }
    return S_OK;
}

static const HandlerVtbl g_button_vtbl = { h_qi, h_ref, h_ref, on_button };
static const HandlerVtbl g_seek_vtbl = { h_qi, h_ref, h_ref, on_seek };
static Handler g_button_handler = { &g_button_vtbl, &kIidButtonHandler };
static Handler g_seek_handler = { &g_seek_vtbl, &kIidSeekHandler };

static void release_obj(void *o) {
    if (o) (void)SLOT(o, 2, FnRelease)(o);
}

static void load_proc(HMODULE mod, const char *name, void *out, size_t out_size) {
    FARPROC p = GetProcAddress(mod, name);
    memcpy(out, &p, out_size < sizeof(p) ? out_size : sizeof(p));
}

static HStr make_hstr_utf8(const uint8_t *p, uint64_t n) {
    HStr s = NULL;
    if (!g_rt.WindowsCreateString) return NULL;
    if (!p || n == 0u) {
        (void)g_rt.WindowsCreateString(L"", 0u, &s);
        return s;
    }
    if (n > 4096u) n = 4096u;
    wchar_t w[4097];
    int wlen = MultiByteToWideChar(CP_UTF8, 0u, (const char *)p, (int)n, w, 4096);
    if (wlen < 0) wlen = 0;
    if (FAILED(g_rt.WindowsCreateString(w, (UINT32)wlen, &s))) return NULL;
    return s;
}

static HStr make_hstr_wide(const wchar_t *w) {
    HStr s = NULL;
    if (!g_rt.WindowsCreateString || !w) return NULL;
    UINT32 n = 0u;
    while (w[n] != L'\0') n += 1u;
    if (FAILED(g_rt.WindowsCreateString(w, n, &s))) return NULL;
    return s;
}

static void free_hstr(HStr s) {
    if (s && g_rt.WindowsDeleteString) (void)g_rt.WindowsDeleteString(s);
}

static void *activation_factory(const wchar_t *cls, const GUID *iid) {
    HStr h = make_hstr_wide(cls);
    void *o = NULL;
    if (h) {
        if (FAILED(g_rt.RoGetActivationFactory(h, iid, &o))) o = NULL;
        free_hstr(h);
    }
    return o;
}

static void *activate_instance(const wchar_t *cls, const GUID *iid) {
    HStr h = make_hstr_wide(cls);
    void *o = NULL;
    void *out = NULL;
    if (h) {
        if (SUCCEEDED(g_rt.RoActivateInstance(h, &o)) && o) {
            if (SUCCEEDED(SLOT(o, 0, FnQi)(o, iid, &out))) {
                /* out is owned by the caller */
            } else {
                out = NULL;
            }
        }
        free_hstr(h);
    }
    release_obj(o);
    return out;
}

static int g_smtc_ready = 0;
static void *g_ctl = NULL;
static void *g_ctl2 = NULL;
static void *g_upd = NULL;
static void *g_music2 = NULL;
static void *g_timeline = NULL;
static void *g_uri_factory = NULL;
static void *g_ref_factory = NULL;
static int g_has_meta = 0;
static char g_last_title[512];
static char g_last_artist[512];
static char g_last_album[512];
static char g_last_art[2048];
static char g_last_art_path[4096];
static HANDLE g_instance_mutex = NULL;

uint64_t corti_media_init(uint64_t host) {
    if (g_smtc_ready) return 1u;
    void *hwnd = blood_win_hwnd_for_host(host);
    if (!hwnd) return 0u;

    HMODULE mod = LoadLibraryW(L"combase.dll");
    if (!mod) return 0u;
    load_proc(mod, "RoInitialize", &g_rt.RoInitialize, sizeof(g_rt.RoInitialize));
    load_proc(mod, "RoGetActivationFactory", &g_rt.RoGetActivationFactory, sizeof(g_rt.RoGetActivationFactory));
    load_proc(mod, "RoActivateInstance", &g_rt.RoActivateInstance, sizeof(g_rt.RoActivateInstance));
    load_proc(mod, "WindowsCreateString", &g_rt.WindowsCreateString, sizeof(g_rt.WindowsCreateString));
    load_proc(mod, "WindowsDeleteString", &g_rt.WindowsDeleteString, sizeof(g_rt.WindowsDeleteString));
    if (!g_rt.RoInitialize || !g_rt.RoGetActivationFactory || !g_rt.RoActivateInstance ||
        !g_rt.WindowsCreateString || !g_rt.WindowsDeleteString) {
        return 0u;
    }

    HRESULT hr = g_rt.RoInitialize(0); // single-threaded apartment, like the UI thread
    if (FAILED(hr) && hr != RPC_E_CHANGED_MODE) return 0u;

    void *interop = activation_factory(L"Windows.Media.SystemMediaTransportControls", &kIidInterop);
    if (!interop) return 0u;
    void *ctl = NULL;
    hr = SLOT(interop, I_GET_FOR_WINDOW, FnWindow)(interop, (HWND)hwnd, &kIidControls, &ctl);
    release_obj(interop);
    if (FAILED(hr) || !ctl) return 0u;

    INT64 token = 0;
    if (FAILED(SLOT(ctl, C_ADD_BUTTON, FnAdd)(ctl, &g_button_handler, &token))) {
        release_obj(ctl);
        return 0u;
    }
    SLOT(ctl, C_PUT_PLAY, FnBool)(ctl, 1u);
    SLOT(ctl, C_PUT_PAUSE, FnBool)(ctl, 1u);
    SLOT(ctl, C_PUT_NEXT, FnBool)(ctl, 1u);
    SLOT(ctl, C_PUT_PREV, FnBool)(ctl, 1u);
    SLOT(ctl, C_PUT_ENABLED, FnBool)(ctl, 0u);

    void *upd = NULL;
    if (SUCCEEDED(SLOT(ctl, C_GET_UPDATER, FnOut)(ctl, &upd)) && upd) {
        SLOT(upd, U_PUT_TYPE, FnU32)(upd, MUSIC_TYPE);
        void *music = NULL;
        if (SUCCEEDED(SLOT(upd, U_GET_MUSIC, FnOut)(upd, &music)) && music) {
            void *m2 = NULL;
            if (SUCCEEDED(SLOT(music, 0, FnQi)(music, &kIidMusic2, &m2)) && m2) {
                g_music2 = m2;
            }
            release_obj(music);
        }
        g_upd = upd;
    }

    void *ctl2 = NULL;
    if (SUCCEEDED(SLOT(ctl, 0, FnQi)(ctl, &kIidControls2, &ctl2)) && ctl2) {
        void *timeline = activate_instance(L"Windows.Media.SystemMediaTransportControlsTimelineProperties", &kIidTimeline);
        if (timeline) {
            INT64 seek_token = 0;
            if (SUCCEEDED(SLOT(ctl2, C2_ADD_SEEK, FnAdd)(ctl2, &g_seek_handler, &seek_token))) {
                g_ctl2 = ctl2;
                g_timeline = timeline;
            } else {
                release_obj(timeline);
                release_obj(ctl2);
            }
        } else {
            release_obj(ctl2);
        }
    }

    g_uri_factory = activation_factory(L"Windows.Foundation.Uri", &kIidUriFactory);
    g_ref_factory = activation_factory(L"Windows.Storage.Streams.RandomAccessStreamReference", &kIidStreamRefStatics);
    g_ctl = ctl;
    g_smtc_ready = 1;
    return 1u;
}

static int cached_matches(const char *cached, const uint8_t *p, uint64_t n) {
    if (!p) n = 0u;
    size_t len = strlen(cached);
    if ((uint64_t)len != n) return 0;
    return n == 0u || memcmp(cached, p, (size_t)n) == 0;
}

static void cache_copy(char *dst, size_t cap, const uint8_t *p, uint64_t n) {
    if (!p) n = 0u;
    if (n >= (uint64_t)cap) n = (uint64_t)cap - 1u;
    if (n > 0u) memcpy(dst, p, (size_t)n);
    dst[n] = '\0';
}

static void *thumbnail_from_uri_bytes(const uint8_t *url, uint64_t url_len) {
    if (!url || url_len < 8u || !g_uri_factory || !g_ref_factory) return NULL;
    HStr h = make_hstr_utf8(url, url_len);
    void *uri = NULL;
    void *ref = NULL;
    if (h && SUCCEEDED(SLOT(g_uri_factory, F_CREATE_URI, FnHstrOut)(g_uri_factory, h, &uri)) && uri) {
        if (FAILED(SLOT(g_ref_factory, S_FROM_URI, FnObjOut)(g_ref_factory, uri, &ref))) ref = NULL;
    }
    free_hstr(h);
    release_obj(uri);
    return ref;
}

static void *thumbnail_from_url(const uint8_t *url, uint64_t url_len) {
    if (!url || url_len < 8u) return NULL;
    int is_http = memcmp(url, "http://", 7u) == 0;
    int is_https = memcmp(url, "https://", 8u) == 0;
    if (!is_http && !is_https) return NULL;
    return thumbnail_from_uri_bytes(url, url_len);
}

static int utf8_to_wide_path(const uint8_t *path, uint64_t path_len, wchar_t *out, int cap) {
    if (!path || path_len == 0u || path_len > 4096u || !out || cap < 2) return 0;
    int wlen = MultiByteToWideChar(CP_UTF8, 0u, (const char *)path, (int)path_len, out, cap - 1);
    if (wlen <= 0) return 0;
    out[wlen] = L'\0';
    return wlen;
}

static int hex_digit(unsigned v) {
    return (int)(v < 10u ? ('0' + v) : ('A' + (v - 10u)));
}

static int append_uri_char(char *out, size_t cap, size_t *n, unsigned char c) {
    int unreserved = (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') ||
                     c == '-' || c == '.' || c == '_' || c == '~' || c == '/' || c == ':';
    if (unreserved) {
        if (*n + 1u >= cap) return 0;
        out[(*n)++] = (char)c;
        return 1;
    }
    if (*n + 3u >= cap) return 0;
    out[(*n)++] = '%';
    out[(*n)++] = (char)hex_digit((unsigned)c >> 4u);
    out[(*n)++] = (char)hex_digit((unsigned)c & 0xFu);
    return 1;
}

static void *thumbnail_from_file(const uint8_t *path, uint64_t path_len) {
    wchar_t wpath[4096];
    if (!utf8_to_wide_path(path, path_len, wpath, 4096)) return NULL;
    DWORD attr = GetFileAttributesW(wpath);
    if (attr == INVALID_FILE_ATTRIBUTES || (attr & FILE_ATTRIBUTE_DIRECTORY) != 0u) return NULL;
    char uri[8192];
    size_t n = 0u;
    const char *prefix = "file:///";
    memcpy(uri, prefix, 8u);
    n = 8u;
    for (uint64_t i = 0u; i < path_len; i++) {
        unsigned char c = path[i] == (uint8_t)'\\' ? (unsigned char)'/' : path[i];
        if (!append_uri_char(uri, sizeof(uri), &n, c)) return NULL;
    }
    uri[n] = '\0';
    return thumbnail_from_uri_bytes((const uint8_t *)uri, (uint64_t)n);
}

static void *thumbnail_for_art(const uint8_t *art_path, uint64_t art_path_len,
                               const uint8_t *art_url, uint64_t art_url_len) {
    void *thumb = thumbnail_from_file(art_path, art_path_len);
    if (thumb) return thumb;
    return thumbnail_from_url(art_url, art_url_len);
}

uint64_t corti_media_update(const uint8_t *title, uint64_t title_len,
                            const uint8_t *artist, uint64_t artist_len,
                            const uint8_t *album, uint64_t album_len,
                            uint64_t duration_ms, uint64_t position_ms,
                            uint64_t playing, const uint8_t *art_path, uint64_t art_path_len,
                            const uint8_t *art_url, uint64_t art_url_len) {
    if (!g_smtc_ready || !g_ctl) return 0u;

    int has_title = title && title_len > 0u;
    if (!has_title) {
        if (g_has_meta) {
            SLOT(g_ctl, C_PUT_STATUS, FnU32)(g_ctl, ST_CLOSED);
            SLOT(g_ctl, C_PUT_ENABLED, FnBool)(g_ctl, 0u);
            if (g_upd) {
                SLOT(g_upd, U_CLEAR, FnNone)(g_upd);
                SLOT(g_upd, U_PUT_TYPE, FnU32)(g_upd, MUSIC_TYPE);
            }
            g_has_meta = 0;
            g_last_title[0] = '\0';
            g_last_artist[0] = '\0';
            g_last_album[0] = '\0';
            g_last_art[0] = '\0';
            g_last_art_path[0] = '\0';
        }
        return 1u;
    }

    int changed = !g_has_meta || !cached_matches(g_last_title, title, title_len) ||
                  !cached_matches(g_last_artist, artist, artist_len) ||
                  !cached_matches(g_last_album, album, album_len) ||
                  !cached_matches(g_last_art, art_url, art_url_len) ||
                  !cached_matches(g_last_art_path, art_path, art_path_len);
    if (changed) {
        HStr ht = make_hstr_utf8(title, title_len);
        HStr ha = make_hstr_utf8(artist, artist_len);
        HStr hal = make_hstr_utf8(album, album_len);
        void *music = NULL;
        if (g_upd && SUCCEEDED(SLOT(g_upd, U_GET_MUSIC, FnOut)(g_upd, &music)) && music) {
            SLOT(music, M_PUT_TITLE, FnHstr)(music, ht);
            SLOT(music, M_PUT_ARTIST, FnHstr)(music, ha);
            SLOT(music, M_PUT_ALBUM_ARTIST, FnHstr)(music, ha);
            if (g_music2) SLOT(g_music2, M2_PUT_ALBUM, FnHstr)(g_music2, hal);
            release_obj(music);
        }
        void *thumb = thumbnail_for_art(art_path, art_path_len, art_url, art_url_len);
        if (g_upd) {
            SLOT(g_upd, U_PUT_TYPE, FnU32)(g_upd, MUSIC_TYPE);
            SLOT(g_upd, U_PUT_THUMBNAIL, FnObj)(g_upd, thumb);
            SLOT(g_upd, U_UPDATE, FnNone)(g_upd);
        }
        release_obj(thumb);
        free_hstr(ht);
        free_hstr(ha);
        free_hstr(hal);
        cache_copy(g_last_title, sizeof(g_last_title), title, title_len);
        cache_copy(g_last_artist, sizeof(g_last_artist), artist, artist_len);
        cache_copy(g_last_album, sizeof(g_last_album), album, album_len);
        cache_copy(g_last_art, sizeof(g_last_art), art_url, art_url_len);
        cache_copy(g_last_art_path, sizeof(g_last_art_path), art_path, art_path_len);
        g_has_meta = 1;
    }

    SLOT(g_ctl, C_PUT_ENABLED, FnBool)(g_ctl, 1u);
    SLOT(g_ctl, C_PUT_STATUS, FnU32)(g_ctl, playing ? ST_PLAYING : ST_PAUSED);
    if (g_ctl2 && g_timeline) {
        INT64 end = (INT64)(duration_ms * 10000u);
        INT64 pos = (INT64)(position_ms * 10000u);
        if (end < 0) end = 0;
        if (pos < 0) pos = 0;
        if (end > 0 && pos > end) pos = end;
        SLOT(g_timeline, T_PUT_START, FnI64)(g_timeline, 0);
        SLOT(g_timeline, T_PUT_END, FnI64)(g_timeline, end);
        SLOT(g_timeline, T_PUT_MIN, FnI64)(g_timeline, 0);
        SLOT(g_timeline, T_PUT_MAX, FnI64)(g_timeline, end);
        SLOT(g_timeline, T_PUT_POS, FnI64)(g_timeline, pos);
        SLOT(g_ctl2, C2_UPDATE_TIMELINE, FnObj)(g_ctl2, g_timeline);
    }
    return 1u;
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
    HICON big_icon = (HICON)LoadImageW(NULL, wpath, IMAGE_ICON, big_w, big_h, LR_LOADFROMFILE);
    HICON small_icon = (HICON)LoadImageW(NULL, wpath, IMAGE_ICON, sm_w, sm_h, LR_LOADFROMFILE);
    if (!big_icon && !small_icon) return 0u;
    if (big_icon) (void)SendMessageW((HWND)hwnd, WM_SETICON, (WPARAM)ICON_BIG, (LPARAM)big_icon);
    if (small_icon) (void)SendMessageW((HWND)hwnd, WM_SETICON, (WPARAM)ICON_SMALL, (LPARAM)small_icon);
    return 1u;
}

static int utf8_to_wide(const uint8_t *p, uint64_t n, wchar_t *out, int cap) {
    if (!p || n == 0u || n > 4096u || !out || cap < 2) return 0;
    int wlen = MultiByteToWideChar(CP_UTF8, 0u, (const char *)p, (int)n, out, cap - 1);
    if (wlen <= 0) return 0;
    out[wlen] = L'\0';
    return wlen;
}

uint64_t corti_win_open_url(const uint8_t *url, uint64_t url_len) {
    wchar_t wurl[4096];
    if (!utf8_to_wide(url, url_len, wurl, 4096)) return 0u;
    HINSTANCE rc = ShellExecuteW(NULL, L"open", wurl, NULL, NULL, SW_SHOWNORMAL);
    return ((INT_PTR)rc > 32) ? 1u : 0u;
}

static void activate_corti_window(void) {
    HWND hwnd = NULL;
    for (int i = 0; i < 40; i++) {
        hwnd = FindWindowW(NULL, L"Corti");
        if (hwnd) break;
        Sleep(50);
    }
    if (!hwnd) return;
    if (IsIconic(hwnd)) (void)ShowWindow(hwnd, SW_RESTORE);
    (void)ShowWindow(hwnd, SW_SHOW);
    (void)SetForegroundWindow(hwnd);
}

uint64_t corti_win_prepare(void) {
    (void)SetCurrentProcessExplicitAppUserModelID(L"vblinden.Corti");
    if (!g_instance_mutex) {
        SetLastError(0);
        g_instance_mutex = CreateMutexW(NULL, TRUE, L"Local\\Corti.SingleInstance");
        if (g_instance_mutex && GetLastError() == ERROR_ALREADY_EXISTS) {
            activate_corti_window();
            return 0u;
        }
    }
    return 1u;
}

uint64_t corti_win_attach_cli(void) {
    if (!AttachConsole(ATTACH_PARENT_PROCESS)) return 0u;
    FILE *out_file = NULL;
    FILE *err_file = NULL;
    (void)freopen_s(&out_file, "CONOUT$", "w", stdout);
    (void)freopen_s(&err_file, "CONOUT$", "w", stderr);
    HANDLE out = CreateFileW(L"CONOUT$", GENERIC_WRITE, FILE_SHARE_WRITE, NULL, OPEN_EXISTING, 0u, NULL);
    if (out != INVALID_HANDLE_VALUE) {
        (void)SetStdHandle(STD_OUTPUT_HANDLE, out);
        (void)SetStdHandle(STD_ERROR_HANDLE, out);
    }
    return 1u;
}

uint64_t corti_win_process_has_name(uint64_t pid, const uint8_t *name, uint64_t name_len) {
    if (pid == 0u || !name || name_len == 0u || name_len > 260u) return 0u;
    HANDLE proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, (DWORD)pid);
    if (!proc) return 0u;
    wchar_t image[1024];
    DWORD n = 1024u;
    BOOL ok = QueryFullProcessImageNameW(proc, 0u, image, &n);
    CloseHandle(proc);
    if (!ok || n == 0u) return 0u;
    char utf8[2048];
    int bytes = WideCharToMultiByte(CP_UTF8, 0u, image, (int)n, utf8, 2047, NULL, NULL);
    if (bytes <= 0) return 0u;
    utf8[bytes] = '\0';
    char needle[261];
    memcpy(needle, name, (size_t)name_len);
    needle[name_len] = '\0';
    for (int i = 0; utf8[i] != '\0'; i++) {
        if (utf8[i] >= 'A' && utf8[i] <= 'Z') utf8[i] = (char)(utf8[i] - 'A' + 'a');
    }
    for (uint64_t i = 0u; i < name_len; i++) {
        if (needle[i] >= 'A' && needle[i] <= 'Z') needle[i] = (char)(needle[i] - 'A' + 'a');
    }
    return strstr(utf8, needle) ? 1u : 0u;
}
