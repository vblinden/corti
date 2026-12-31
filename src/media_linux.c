// Linux media-key / Now Playing bridge: MPRIS2 over the session D-Bus.
//
// Corti exposes org.mpris.MediaPlayer2.corti on the session bus. Desktop shells and
// media-key handlers call its Player methods and read its properties; we process incoming
// calls from the UI thread in corti_media_poll and enqueue transport commands for the app.
#include <dbus/dbus.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define CMD_CAP 64u
#define TEXT_CAP 512u
#define URL_CAP 1024u

static DBusConnection *g_conn = NULL;
static int g_inited = 0;
static int g_has_meta = 0;
static uint64_t g_playing = 0u;
static uint64_t g_duration_ms = 0u;
static uint64_t g_position_ms = 0u;
static char g_title[TEXT_CAP];
static char g_artist[TEXT_CAP];
static char g_album[TEXT_CAP];
static char g_art_url[URL_CAP];

static pthread_mutex_t g_q_mu = PTHREAD_MUTEX_INITIALIZER;
static uint64_t g_q[CMD_CAP];
static uint32_t g_q_head = 0u;
static uint32_t g_q_tail = 0u;

static void enqueue_cmd(uint32_t code, uint64_t value) {
    uint64_t packed = (value << 8u) | (uint64_t)(code & 0xFFu);
    pthread_mutex_lock(&g_q_mu);
    uint32_t next = (g_q_tail + 1u) % CMD_CAP;
    if (next != g_q_head) {
        g_q[g_q_tail] = packed;
        g_q_tail = next;
    }
    pthread_mutex_unlock(&g_q_mu);
}

static void copy_str(char *dst, size_t cap, const uint8_t *p, uint64_t n) {
    if (!p) n = 0u;
    if (n >= (uint64_t)cap) n = (uint64_t)cap - 1u;
    if (n > 0u) memcpy(dst, p, (size_t)n);
    dst[n] = '\0';
}

static int str_differs(const char *cached, const uint8_t *p, uint64_t n) {
    if (!p) n = 0u;
    size_t len = strlen(cached);
    return (uint64_t)len != n || (n > 0u && memcmp(cached, p, (size_t)n) != 0);
}

static const char *playback_status(void) {
    if (!g_has_meta) return "Stopped";
    return g_playing ? "Playing" : "Paused";
}

static void dict_add_string(DBusMessageIter *dict, const char *key, const char *val) {
    DBusMessageIter entry;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    DBusMessageIter var;
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "s", &var);
    dbus_message_iter_append_basic(&var, DBUS_TYPE_STRING, &val);
    dbus_message_iter_close_container(&entry, &var);
    dbus_message_iter_close_container(dict, &entry);
}

static void dict_add_bool(DBusMessageIter *dict, const char *key, dbus_bool_t val) {
    DBusMessageIter entry;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    DBusMessageIter var;
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "b", &var);
    dbus_message_iter_append_basic(&var, DBUS_TYPE_BOOLEAN, &val);
    dbus_message_iter_close_container(&entry, &var);
    dbus_message_iter_close_container(dict, &entry);
}

static void dict_add_int64(DBusMessageIter *dict, const char *key, dbus_int64_t val) {
    DBusMessageIter entry;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    DBusMessageIter var;
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "x", &var);
    dbus_message_iter_append_basic(&var, DBUS_TYPE_INT64, &val);
    dbus_message_iter_close_container(&entry, &var);
    dbus_message_iter_close_container(dict, &entry);
}

static void dict_add_double(DBusMessageIter *dict, const char *key, double val) {
    DBusMessageIter entry;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    DBusMessageIter var;
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "d", &var);
    dbus_message_iter_append_basic(&var, DBUS_TYPE_DOUBLE, &val);
    dbus_message_iter_close_container(&entry, &var);
    dbus_message_iter_close_container(dict, &entry);
}

static void dict_add_string_array(DBusMessageIter *dict, const char *key, const char *val) {
    DBusMessageIter entry;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    DBusMessageIter var;
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "as", &var);
    DBusMessageIter arr;
    dbus_message_iter_open_container(&var, DBUS_TYPE_ARRAY, "s", &arr);
    if (val && val[0] != '\0') dbus_message_iter_append_basic(&arr, DBUS_TYPE_STRING, &val);
    dbus_message_iter_close_container(&var, &arr);
    dbus_message_iter_close_container(&entry, &var);
    dbus_message_iter_close_container(dict, &entry);
}

static void dict_add_trackid(DBusMessageIter *dict, const char *path) {
    DBusMessageIter entry;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &entry);
    const char *key = "mpris:trackid";
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    DBusMessageIter var;
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "o", &var);
    dbus_message_iter_append_basic(&var, DBUS_TYPE_OBJECT_PATH, &path);
    dbus_message_iter_close_container(&entry, &var);
    dbus_message_iter_close_container(dict, &entry);
}

static void dict_add_metadata(DBusMessageIter *dict) {
    DBusMessageIter entry;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &entry);
    const char *key = "Metadata";
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    DBusMessageIter var;
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "a{sv}", &var);
    DBusMessageIter meta;
    dbus_message_iter_open_container(&var, DBUS_TYPE_ARRAY, "{sv}", &meta);
    const char *track = g_has_meta ? "/org/mpris/MediaPlayer2/track/0" : "/org/mpris/MediaPlayer2/TrackList/NoTrack";
    dict_add_trackid(&meta, track);
    if (g_has_meta) {
        dict_add_string(&meta, "xesam:title", g_title);
        dict_add_string_array(&meta, "xesam:artist", g_artist);
        if (g_album[0] != '\0') dict_add_string(&meta, "xesam:album", g_album);
        dict_add_int64(&meta, "mpris:length", (dbus_int64_t)(g_duration_ms * 1000u));
        if (g_art_url[0] != '\0') dict_add_string(&meta, "mpris:artUrl", g_art_url);
    }
    dbus_message_iter_close_container(&var, &meta);
    dbus_message_iter_close_container(&entry, &var);
    dbus_message_iter_close_container(dict, &entry);
}

static void append_player_properties(DBusMessageIter *dict) {
    dict_add_string(dict, "PlaybackStatus", playback_status());
    dict_add_metadata(dict);
    dict_add_int64(dict, "Position", (dbus_int64_t)(g_position_ms * 1000u));
    dict_add_bool(dict, "CanPlay", TRUE);
    dict_add_bool(dict, "CanPause", TRUE);
    dict_add_bool(dict, "CanGoNext", TRUE);
    dict_add_bool(dict, "CanGoPrevious", TRUE);
    dict_add_bool(dict, "CanSeek", TRUE);
    dict_add_bool(dict, "CanControl", TRUE);
    dict_add_double(dict, "Rate", 1.0);
}

static void append_root_properties(DBusMessageIter *dict) {
    dict_add_string(dict, "Identity", "Corti");
    dict_add_string(dict, "DesktopEntry", "corti");
    dict_add_bool(dict, "CanQuit", FALSE);
    dict_add_bool(dict, "CanRaise", FALSE);
    dict_add_bool(dict, "HasTrackList", FALSE);
}

static void append_empty_string_array(DBusMessageIter *dict, const char *key) {
    DBusMessageIter entry;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    DBusMessageIter var;
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "as", &var);
    DBusMessageIter arr;
    dbus_message_iter_open_container(&var, DBUS_TYPE_ARRAY, "s", &arr);
    dbus_message_iter_close_container(&var, &arr);
    dbus_message_iter_close_container(&entry, &var);
    dbus_message_iter_close_container(dict, &entry);
}

static void append_root_all(DBusMessageIter *dict) {
    append_root_properties(dict);
    append_empty_string_array(dict, "SupportedUriSchemes");
    append_empty_string_array(dict, "SupportedMimeTypes");
}

static void send_reply(DBusMessage *msg, DBusMessage *reply) {
    if (!g_conn || !reply) return;
    dbus_connection_send(g_conn, reply, NULL);
    dbus_message_unref(reply);
    (void)msg;
}

static void reply_empty(DBusMessage *msg) {
    send_reply(msg, dbus_message_new_method_return(msg));
}

static void send_error(DBusMessage *msg, const char *name, const char *text) {
    if (!g_conn) return;
    DBusMessage *reply = dbus_message_new_error(msg, name, text);
    if (reply) {
        dbus_connection_send(g_conn, reply, NULL);
        dbus_message_unref(reply);
    }
}

static void handle_properties_get_all(DBusMessage *msg, DBusMessageIter *args) {
    const char *iface = NULL;
    if (dbus_message_iter_get_arg_type(args) != DBUS_TYPE_STRING) return reply_empty(msg);
    dbus_message_iter_get_basic(args, &iface);
    DBusMessage *reply = dbus_message_new_method_return(msg);
    if (!reply) return;
    DBusMessageIter out, dict;
    dbus_message_iter_init_append(reply, &out);
    dbus_message_iter_open_container(&out, DBUS_TYPE_ARRAY, "{sv}", &dict);
    if (strcmp(iface, "org.mpris.MediaPlayer2.Player") == 0) {
        append_player_properties(&dict);
    } else if (strcmp(iface, "org.mpris.MediaPlayer2") == 0) {
        append_root_all(&dict);
    }
    dbus_message_iter_close_container(&out, &dict);
    send_reply(msg, reply);
}

static void handle_properties_get(DBusMessage *msg, DBusMessageIter *args) {
    const char *iface = NULL;
    const char *prop = NULL;
    if (dbus_message_iter_get_arg_type(args) != DBUS_TYPE_STRING) return reply_empty(msg);
    dbus_message_iter_get_basic(args, &iface);
    if (!dbus_message_iter_next(args) || dbus_message_iter_get_arg_type(args) != DBUS_TYPE_STRING) return reply_empty(msg);
    dbus_message_iter_get_basic(args, &prop);
    DBusMessage *reply = dbus_message_new_method_return(msg);
    if (!reply) return;
    DBusMessageIter out, dict;
    dbus_message_iter_init_append(reply, &out);
    dbus_message_iter_open_container(&out, DBUS_TYPE_ARRAY, "{sv}", &dict);
    if (strcmp(iface, "org.mpris.MediaPlayer2.Player") == 0) {
        if (strcmp(prop, "PlaybackStatus") == 0) dict_add_string(&dict, "PlaybackStatus", playback_status());
        else if (strcmp(prop, "Metadata") == 0) dict_add_metadata(&dict);
        else if (strcmp(prop, "Position") == 0) dict_add_int64(&dict, "Position", (dbus_int64_t)(g_position_ms * 1000u));
        else if (strcmp(prop, "Rate") == 0) dict_add_double(&dict, "Rate", 1.0);
        else if (strcmp(prop, "CanPlay") == 0 || strcmp(prop, "CanPause") == 0 || strcmp(prop, "CanGoNext") == 0 || strcmp(prop, "CanGoPrevious") == 0 || strcmp(prop, "CanSeek") == 0 || strcmp(prop, "CanControl") == 0) {
            dict_add_bool(&dict, prop, TRUE);
        }
    } else if (strcmp(iface, "org.mpris.MediaPlayer2") == 0) {
        if (strcmp(prop, "Identity") == 0) dict_add_string(&dict, "Identity", "Corti");
        else if (strcmp(prop, "DesktopEntry") == 0) dict_add_string(&dict, "DesktopEntry", "corti");
        else if (strcmp(prop, "CanQuit") == 0 || strcmp(prop, "CanRaise") == 0 || strcmp(prop, "HasTrackList") == 0) {
            dict_add_bool(&dict, prop, FALSE);
        } else if (strcmp(prop, "SupportedUriSchemes") == 0) append_empty_string_array(&dict, "SupportedUriSchemes");
        else if (strcmp(prop, "SupportedMimeTypes") == 0) append_empty_string_array(&dict, "SupportedMimeTypes");
    }
    dbus_message_iter_close_container(&out, &dict);
    send_reply(msg, reply);
}

static void handle_player_call(DBusMessage *msg, const char *member) {
    if (strcmp(member, "PlayPause") == 0) {
        enqueue_cmd(3u, 0u);
        reply_empty(msg);
    } else if (strcmp(member, "Play") == 0) {
        enqueue_cmd(1u, 0u);
        reply_empty(msg);
    } else if (strcmp(member, "Pause") == 0 || strcmp(member, "Stop") == 0) {
        enqueue_cmd(2u, 0u);
        reply_empty(msg);
    } else if (strcmp(member, "Next") == 0) {
        enqueue_cmd(4u, 0u);
        reply_empty(msg);
    } else if (strcmp(member, "Previous") == 0) {
        enqueue_cmd(5u, 0u);
        reply_empty(msg);
    } else if (strcmp(member, "Seek") == 0) {
        dbus_int64_t offset_us = 0;
        DBusMessageIter args;
        if (dbus_message_iter_init(msg, &args) && dbus_message_iter_get_arg_type(&args) == DBUS_TYPE_INT64) {
            dbus_message_iter_get_basic(&args, &offset_us);
            dbus_int64_t cur_us = (dbus_int64_t)(g_position_ms * 1000u);
            dbus_int64_t next_us = cur_us + offset_us;
            if (next_us < 0) next_us = 0;
            if (g_duration_ms > 0u && next_us > (dbus_int64_t)(g_duration_ms * 1000u)) next_us = (dbus_int64_t)(g_duration_ms * 1000u);
            enqueue_cmd(6u, (uint64_t)(next_us / 1000));
        }
        reply_empty(msg);
    } else if (strcmp(member, "SetPosition") == 0) {
        DBusMessageIter args;
        if (dbus_message_iter_init(msg, &args) && dbus_message_iter_get_arg_type(&args) == DBUS_TYPE_OBJECT_PATH) {
            if (dbus_message_iter_next(&args) && dbus_message_iter_get_arg_type(&args) == DBUS_TYPE_INT64) {
                dbus_int64_t pos_us = 0;
                dbus_message_iter_get_basic(&args, &pos_us);
                if (pos_us < 0) pos_us = 0;
                if (g_duration_ms > 0u && pos_us > (dbus_int64_t)(g_duration_ms * 1000u)) pos_us = (dbus_int64_t)(g_duration_ms * 1000u);
                enqueue_cmd(6u, (uint64_t)(pos_us / 1000));
            }
        }
        reply_empty(msg);
    } else {
        send_error(msg, DBUS_ERROR_UNKNOWN_METHOD, "Unknown MPRIS method");
    }
}

static void handle_call(DBusMessage *msg) {
    const char *path = dbus_message_get_path(msg);
    const char *iface = dbus_message_get_interface(msg);
    const char *member = dbus_message_get_member(msg);
    if (!path || !iface || !member || strcmp(path, "/org/mpris/MediaPlayer2") != 0) return;
    if (strcmp(iface, "org.freedesktop.DBus.Properties") == 0) {
        DBusMessageIter args;
        if (!dbus_message_iter_init(msg, &args)) return reply_empty(msg);
        if (strcmp(member, "Get") == 0) {
            handle_properties_get(msg, &args);
        } else if (strcmp(member, "GetAll") == 0) {
            handle_properties_get_all(msg, &args);
        } else if (strcmp(member, "Set") == 0) {
            reply_empty(msg);
        }
    } else if (strcmp(iface, "org.mpris.MediaPlayer2.Player") == 0) {
        handle_player_call(msg, member);
    } else if (strcmp(iface, "org.mpris.MediaPlayer2") == 0) {
        if (strcmp(member, "Raise") == 0 || strcmp(member, "Quit") == 0) {
            reply_empty(msg);
        }
    }
}

static void emit_properties_changed(void) {
    if (!g_conn) return;
    DBusMessage *sig = dbus_message_new_signal("/org/mpris/MediaPlayer2", "org.freedesktop.DBus.Properties", "PropertiesChanged");
    if (!sig) return;
    DBusMessageIter iter, dict, arr;
    dbus_message_iter_init_append(sig, &iter);
    const char *iface = "org.mpris.MediaPlayer2.Player";
    dbus_message_iter_append_basic(&iter, DBUS_TYPE_STRING, &iface);
    dbus_message_iter_open_container(&iter, DBUS_TYPE_ARRAY, "{sv}", &dict);
    dict_add_string(&dict, "PlaybackStatus", playback_status());
    dict_add_metadata(&dict);
    dbus_message_iter_close_container(&iter, &dict);
    dbus_message_iter_open_container(&iter, DBUS_TYPE_ARRAY, "s", &arr);
    dbus_message_iter_close_container(&iter, &arr);
    dbus_connection_send(g_conn, sig, NULL);
    dbus_message_unref(sig);
}

uint64_t corti_media_init(uint64_t host) {
    (void)host;
    if (g_inited) return 1u;
    DBusError err;
    dbus_error_init(&err);
    DBusConnection *c = dbus_bus_get(DBUS_BUS_SESSION, &err);
    if (!c) {
        dbus_error_free(&err);
        return 0u;
    }
    dbus_connection_set_exit_on_disconnect(c, FALSE);
    int ret = dbus_bus_request_name(c, "org.mpris.MediaPlayer2.corti", DBUS_NAME_FLAG_DO_NOT_QUEUE, &err);
    if (dbus_error_is_set(&err)) {
        dbus_error_free(&err);
        dbus_connection_unref(c);
        return 0u;
    }
    if (ret != DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER && ret != DBUS_REQUEST_NAME_REPLY_ALREADY_OWNER) {
        dbus_connection_unref(c);
        return 0u;
    }
    g_conn = c;
    g_inited = 1;
    return 1u;
}

uint64_t corti_media_poll(void) {
    if (g_conn) {
        (void)dbus_connection_read_write(g_conn, 0);
        DBusMessage *msg = NULL;
        while ((msg = dbus_connection_pop_message(g_conn)) != NULL) {
            if (dbus_message_is_method_call(msg, "org.freedesktop.DBus.Properties", "Get") ||
                dbus_message_is_method_call(msg, "org.freedesktop.DBus.Properties", "GetAll") ||
                dbus_message_is_method_call(msg, "org.freedesktop.DBus.Properties", "Set") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2.Player", "PlayPause") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2.Player", "Play") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2.Player", "Pause") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2.Player", "Stop") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2.Player", "Next") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2.Player", "Previous") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2.Player", "Seek") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2.Player", "SetPosition") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2", "Raise") ||
                dbus_message_is_method_call(msg, "org.mpris.MediaPlayer2", "Quit")) {
                handle_call(msg);
            }
            dbus_message_unref(msg);
        }
        dbus_connection_flush(g_conn);
    }
    uint64_t out = 0u;
    pthread_mutex_lock(&g_q_mu);
    if (g_q_head != g_q_tail) {
        out = g_q[g_q_head];
        g_q_head = (g_q_head + 1u) % CMD_CAP;
    }
    pthread_mutex_unlock(&g_q_mu);
    return out;
}

uint64_t corti_media_update(const uint8_t *title, uint64_t title_len,
                            const uint8_t *artist, uint64_t artist_len,
                            const uint8_t *album, uint64_t album_len,
                            uint64_t duration_ms, uint64_t position_ms,
                            uint64_t playing, const uint8_t *art_path, uint64_t art_path_len,
                            const uint8_t *art_url, uint64_t art_url_len) {
    (void)art_path;
    (void)art_path_len;
    int had_meta = g_has_meta;
    uint64_t prev_playing = g_playing;
    int meta_changed = !g_has_meta || str_differs(g_title, title, title_len) || str_differs(g_artist, artist, artist_len) ||
                       str_differs(g_album, album, album_len) || str_differs(g_art_url, art_url, art_url_len);
    int has_title = title && title_len > 0u;
    g_has_meta = has_title ? 1 : 0;
    g_playing = playing ? 1u : 0u;
    g_duration_ms = duration_ms;
    if (position_ms > duration_ms && duration_ms > 0u) position_ms = duration_ms;
    g_position_ms = position_ms;
    if (has_title) {
        copy_str(g_title, sizeof(g_title), title, title_len);
        copy_str(g_artist, sizeof(g_artist), artist, artist_len);
        copy_str(g_album, sizeof(g_album), album, album_len);
        copy_str(g_art_url, sizeof(g_art_url), art_url, art_url_len);
    } else if (meta_changed) {
        g_title[0] = '\0';
        g_artist[0] = '\0';
        g_album[0] = '\0';
        g_art_url[0] = '\0';
    }
    int status_changed = had_meta != g_has_meta || prev_playing != g_playing;
    if (meta_changed || status_changed) emit_properties_changed();
    return 1u;
}

// Stubs for the Windows-only window chrome hooks declared in src/media.blood; Linux uses the
// compositor's own window chrome and icon handling.
uint64_t corti_win_set_titlebar(uint64_t host, float height_pt, const float *rects, uint64_t rect_len) {
    (void)host;
    (void)height_pt;
    (void)rects;
    (void)rect_len;
    return 0u;
}

uint64_t corti_win_set_window_icon(uint64_t host, const uint8_t *path, uint64_t path_len) {
    (void)host;
    (void)path;
    (void)path_len;
    return 0u;
}

uint64_t corti_win_open_url(const uint8_t *url, uint64_t url_len) {
    (void)url;
    (void)url_len;
    return 0u;
}

uint64_t corti_win_prepare(void) {
    return 1u;
}

uint64_t corti_win_attach_cli(void) {
    return 0u;
}

uint64_t corti_win_process_has_name(uint64_t pid, const uint8_t *name, uint64_t name_len) {
    (void)pid;
    (void)name;
    (void)name_len;
    return 0u;
}
