// macOS Now Playing / remote-command bridge for Corti.
// Registers MediaPlayer remote command handlers so the MacBook play/pause/next/previous
// keys (and Control Center / Lock Screen transport controls) drive Corti's player.
// Handler events are queued lock-free-ish (mutex) for the Blood UI loop to poll.
#import <Cocoa/Cocoa.h>
#import <MediaPlayer/MediaPlayer.h>
#import <pthread.h>
#import <stdint.h>
#import <string.h>

#define CORTI_MEDIA_CMD_CAP 64u

static pthread_mutex_t g_media_mu = PTHREAD_MUTEX_INITIALIZER;
static uint32_t g_media_cmd[CORTI_MEDIA_CMD_CAP];
static uint64_t g_media_val[CORTI_MEDIA_CMD_CAP];
static uint32_t g_media_head = 0u;
static uint32_t g_media_tail = 0u;
static int g_media_inited = 0;

static void media_enqueue(uint32_t cmd, uint64_t val) {
    pthread_mutex_lock(&g_media_mu);
    uint32_t next = (g_media_tail + 1u) % CORTI_MEDIA_CMD_CAP;
    if (next != g_media_head) {
        g_media_cmd[g_media_tail] = cmd;
        g_media_val[g_media_tail] = val;
        g_media_tail = next;
    }
    pthread_mutex_unlock(&g_media_mu);
}

static NSString *media_string(const uint8_t *p, uint64_t len) {
    if (!p || len == 0u) return @"";
    NSString *s = [[NSString alloc] initWithBytes:p length:(NSUInteger)len encoding:NSUTF8StringEncoding];
    return s ?: @"";
}

// Command codes shared with src/media.blood: 1 play, 2 pause, 3 toggle, 4 next, 5 prev, 6 seek.
uint64_t corti_media_init(uint64_t host) {
    (void)host;
    if (g_media_inited) return 1u;
    g_media_inited = 1;
    MPRemoteCommandCenter *cc = [MPRemoteCommandCenter sharedCommandCenter];
    void (^setup)(MPRemoteCommand *cmd, uint32_t code) = ^(MPRemoteCommand *cmd, uint32_t code) {
        cmd.enabled = YES;
        [cmd addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *event) {
            (void)event;
            media_enqueue(code, 0u);
            return MPRemoteCommandHandlerStatusSuccess;
        }];
    };
    setup(cc.playCommand, 1u);
    setup(cc.pauseCommand, 2u);
    setup(cc.togglePlayPauseCommand, 3u);
    setup(cc.nextTrackCommand, 4u);
    setup(cc.previousTrackCommand, 5u);
    cc.changePlaybackPositionCommand.enabled = YES;
    [cc.changePlaybackPositionCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *event) {
        MPChangePlaybackPositionCommandEvent *seek = (MPChangePlaybackPositionCommandEvent *)event;
        double ms = seek.positionTime * 1000.0;
        uint64_t value = ms > 0.0 ? (uint64_t)ms : 0u;
        media_enqueue(6u, value);
        return MPRemoteCommandHandlerStatusSuccess;
    }];
    return 1u;
}

// Packs one queued command as (value << 8) | code, or 0 when the queue is empty.
uint64_t corti_media_poll(void) {
    uint64_t out = 0u;
    pthread_mutex_lock(&g_media_mu);
    if (g_media_head != g_media_tail) {
        out = (g_media_val[g_media_head] << 8u) | (uint64_t)g_media_cmd[g_media_head];
        g_media_head = (g_media_head + 1u) % CORTI_MEDIA_CMD_CAP;
    }
    pthread_mutex_unlock(&g_media_mu);
    return out;
}

uint64_t corti_media_update(const uint8_t *title, uint64_t title_len,
                            const uint8_t *artist, uint64_t artist_len,
                            const uint8_t *album, uint64_t album_len,
                            uint64_t duration_ms, uint64_t position_ms,
                            uint64_t playing, const uint8_t *art_path, uint64_t art_len,
                            const uint8_t *art_url, uint64_t art_url_len) {
    (void)art_url;
    (void)art_url_len;
    @autoreleasepool {
        NSString *t = media_string(title, title_len);
        NSString *ar = media_string(artist, artist_len);
        NSString *al = media_string(album, album_len);
        NSString *ap = media_string(art_path, art_len);
        MPNowPlayingInfoCenter *center = [MPNowPlayingInfoCenter defaultCenter];
        if (t.length == 0u) {
            center.nowPlayingInfo = nil;
            center.playbackState = MPNowPlayingPlaybackStateStopped;
            return 1u;
        }
        NSMutableDictionary *info = [NSMutableDictionary dictionary];
        info[MPMediaItemPropertyTitle] = t;
        if (ar.length > 0u) info[MPMediaItemPropertyArtist] = ar;
        if (al.length > 0u) info[MPMediaItemPropertyAlbumTitle] = al;
        info[MPMediaItemPropertyPlaybackDuration] = @((double)duration_ms / 1000.0);
        info[MPNowPlayingInfoPropertyElapsedPlaybackTime] = @((double)position_ms / 1000.0);
        info[MPNowPlayingInfoPropertyPlaybackRate] = @(playing ? 1.0 : 0.0);
        if (ap.length > 0u) {
            NSImage *img = [[NSImage alloc] initWithContentsOfFile:ap];
            if (img) {
                MPMediaItemArtwork *art = [[MPMediaItemArtwork alloc] initWithBoundsSize:img.size requestHandler:^NSImage * _Nonnull(CGSize size) {
                    (void)size;
                    return img;
                }];
                info[MPMediaItemPropertyArtwork] = art;
            }
        }
        center.nowPlayingInfo = info;
        center.playbackState = playing ? MPNowPlayingPlaybackStatePlaying : MPNowPlayingPlaybackStatePaused;
        return 1u;
    }
}

// Stubs for the Windows-only window chrome hooks declared in src/media.blood; macOS uses the
// native unified title bar and bundle icon instead.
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
