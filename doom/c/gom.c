// GOM's front end for doomgeneric.
//
// One of these runs for each person playing, and every one of them runs the
// same game. The server hands them all the same commands for every tic, in
// the same order, so they stay identical the way Doom's own network game
// kept four PCs identical — and each draws the world from its own player's
// eyes, with its own status bar, messages and map. Nothing here knows how
// many others there are.
//
// It speaks over stdin and stdout, one message at a time:
//
//     [kind: u8][length: u32 LE][payload: length bytes]
//
// From the server:
//     'k'  key       [down u8][doom key u8][character u8]
//     'm'  mouse     [buttons u8][dx i16][dy i16]
//     'a'  ask       [tic u32] — build this player's command for that tic
//     't'  tic       [tic u32][in game mask u8][flags u8][4 × command]
//                    flags bit 0: draw a frame afterwards
//     'y'  sync      [anything] — answered with the same, once everything
//                    before it has been done
//     'q'  quit
// To the server:
//     'r'  ready     [slot u8] — the level is loaded
//     'c'  command   [tic u32][command]
//     'f'  frame     [320 × 200 palette indices]
//     'p'  palette   [256 × RGB]
//     'S'  sounds    [events], since the last frame, sent just before it:
//                    's' start  [channel][volume][separation][len][name]
//                    'u' update [channel][volume][separation]
//                    'x' stop   [channel]
//     'y'  synced    [whatever the sync carried]
//
// A command is eight bytes: forward i8, side i8, turn i16 LE, chat u8,
// buttons u8, consistency u8, zero.
//
// The server paces the game. This does nothing on a clock of its own, which
// is what keeps every copy the same: a tic happens when it is told to.

#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "doomgeneric.h"
#include "doomkeys.h"
#include "doomstat.h"
#include "d_event.h"
#include "d_player.h"
#include "d_ticcmd.h"
#include "g_game.h"
#include "i_sound.h"
#include "i_video.h"
#include "m_argv.h"
#include "m_misc.h"
#include "s_sound.h"
#include "w_wad.h"
#include "z_zone.h"
#include "p_local.h"

#define COMMAND_BYTES 8
#define FRAME_BYTES (SCREENWIDTH * SCREENHEIGHT)

// Set by the patched engine: `gom_mode` turns off everything that would run
// the game on a clock of its own or take input from anywhere but here.
extern int gom_mode;
extern int gom_slot;
extern int gom_players;
extern boolean singletics;
extern ticcmd_t *netcmds;
extern gamestate_t wipegamestate;
void D_Display(void);
void D_ProcessEvents(void);

// Where messages go. Not fd 1 itself: the engine prints to stdout freely, and
// every line of that would be read by the server as a message. So the real
// stdout is kept here and fd 1 is pointed at stderr.
static int out_fd = -1;

static void fail(const char *why)
{
    fprintf(stderr, "gom-doom: %s\n", why);
    exit(1);
}

static void write_all(const void *data, size_t len)
{
    const uint8_t *p = data;
    while (len > 0)
    {
        ssize_t n = write(out_fd, p, len);
        if (n < 0)
        {
            if (errno == EINTR)
                continue;
            // The server has gone. There is nobody to play for.
            exit(0);
        }
        p += n;
        len -= (size_t) n;
    }
}

static void send_message(uint8_t kind, const void *payload, uint32_t len)
{
    uint8_t head[5] = {
        kind, (uint8_t) len, (uint8_t) (len >> 8),
        (uint8_t) (len >> 16), (uint8_t) (len >> 24)
    };
    write_all(head, sizeof head);
    if (len)
        write_all(payload, len);
}

static int read_all(void *data, size_t len)
{
    uint8_t *p = data;
    while (len > 0)
    {
        ssize_t n = read(0, p, len);
        if (n == 0)
            return 0;
        if (n < 0)
        {
            if (errno == EINTR)
                continue;
            return 0;
        }
        p += n;
        len -= (size_t) n;
    }
    return 1;
}

static uint32_t le32(const uint8_t *p)
{
    return (uint32_t) p[0] | ((uint32_t) p[1] << 8)
         | ((uint32_t) p[2] << 16) | ((uint32_t) p[3] << 24);
}

static int16_t le16(const uint8_t *p)
{
    return (int16_t) (p[0] | (p[1] << 8));
}

static void pack_command(uint8_t *out, const ticcmd_t *cmd)
{
    out[0] = (uint8_t) cmd->forwardmove;
    out[1] = (uint8_t) cmd->sidemove;
    out[2] = (uint8_t) (cmd->angleturn & 0xff);
    out[3] = (uint8_t) ((cmd->angleturn >> 8) & 0xff);
    out[4] = cmd->chatchar;
    out[5] = cmd->buttons;
    out[6] = cmd->consistancy;
    out[7] = 0;
}

static void unpack_command(ticcmd_t *cmd, const uint8_t *in)
{
    memset(cmd, 0, sizeof *cmd);
    cmd->forwardmove = (signed char) in[0];
    cmd->sidemove = (signed char) in[1];
    cmd->angleturn = le16(in + 2);
    cmd->chatchar = in[4];
    cmd->buttons = in[5];
    cmd->consistancy = in[6];
}

// ---- What the engine asks of a platform ----

void DG_Init(void) {}

// Frames are sent from I_FinishUpdate, which knows the palette indices; the
// true-colour buffer this would draw is never used.
void DG_DrawFrame(void) {}

void DG_SleepMs(uint32_t ms)
{
    usleep(ms * 1000);
}

uint32_t DG_GetTicksMs(void)
{
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint32_t) (now.tv_sec * 1000 + now.tv_nsec / 1000000);
}

// Input arrives as messages and is posted straight onto the event queue.
int DG_GetKey(int *pressed, unsigned char *key)
{
    (void) pressed;
    (void) key;
    return 0;
}

void DG_SetWindowTitle(const char *title)
{
    (void) title;
}

// Called by the patched I_FinishUpdate with the finished picture.
void gom_frame(const uint8_t *screen)
{
    send_message('f', screen, FRAME_BYTES);
}

// Called by the patched I_SetPalette with the colours after gamma.
void gom_palette(const uint8_t *rgb)
{
    send_message('p', rgb, 768);
}

// ---- Sound ----
//
// Nothing is played here: the server has no speakers, and the people
// listening are somewhere else. Each sound becomes a few bytes saying which
// sample, on which channel, how loud and how far to one side — worked out, by
// the engine, from where this copy's own player is standing — and the page
// plays Doom's own samples, which it fetches once.

#define SOUND_CHANNELS 16

// The tic each channel's sound ends on, so the engine can ask whether one is
// still playing: it frees channels, and moves sounds with their sources, on
// the strength of the answer.
static int sound_ends[SOUND_CHANNELS];
static uint8_t sounds[4096];
static uint32_t sounds_len;

static void sound_event(const uint8_t *bytes, uint32_t len)
{
    // A copy not drawing — catching up, or between pictures at a low frame
    // rate — keeps them until it next draws. Past this many, a burst is
    // dropped rather than grown without limit.
    if (sounds_len + len > sizeof sounds)
        return;
    memcpy(sounds + sounds_len, bytes, len);
    sounds_len += len;
}

static void send_sounds(void)
{
    if (sounds_len)
        send_message('S', sounds, sounds_len);
    sounds_len = 0;
}

static sfxinfo_t *real_sound(sfxinfo_t *sfx)
{
    return sfx->link ? sfx->link : sfx;
}

static boolean gom_sound_init(boolean use_prefix)
{
    (void) use_prefix;
    return gom_mode != 0;
}

static void gom_sound_shutdown(void) {}
static void gom_sound_update(void) {}
static void gom_sound_cache(sfxinfo_t *all, int count)
{
    (void) all;
    (void) count;
}

static int gom_sound_lump(sfxinfo_t *sfx)
{
    char name[16];
    M_snprintf(name, sizeof name, "ds%s", real_sound(sfx)->name);
    return W_CheckNumForName(name);
}

static int gom_sound_start(sfxinfo_t *sfx, int channel, int vol, int sep)
{
    uint8_t event[5 + 8];
    const char *name = real_sound(sfx)->name;
    size_t len = strlen(name);
    int lump = gom_sound_lump(sfx);
    int tics = 35;

    if (channel < 0 || channel >= SOUND_CHANNELS || lump < 0 || len > 8)
        return -1;

    // How long it lasts, from its own header: format 3, rate, sample count.
    if (W_LumpLength(lump) >= 8)
    {
        const uint8_t *data = W_CacheLumpNum(lump, PU_STATIC);
        uint32_t rate = data[2] | (data[3] << 8);
        uint32_t samples = le32(data + 4);
        if (data[0] == 3 && rate > 0)
            tics = (int) (samples * 35 / rate) + 1;
        W_ReleaseLumpNum(lump);
    }
    sound_ends[channel] = gametic + tics;

    event[0] = 's';
    event[1] = (uint8_t) channel;
    event[2] = (uint8_t) vol;
    event[3] = (uint8_t) sep;
    event[4] = (uint8_t) len;
    memcpy(event + 5, name, len);
    sound_event(event, 5 + (uint32_t) len);
    return channel;
}

static void gom_sound_params(int channel, int vol, int sep)
{
    uint8_t event[4] = { 'u', (uint8_t) channel, (uint8_t) vol, (uint8_t) sep };
    if (channel >= 0 && channel < SOUND_CHANNELS)
        sound_event(event, sizeof event);
}

static void gom_sound_stop(int channel)
{
    uint8_t event[2] = { 'x', (uint8_t) channel };
    if (channel < 0 || channel >= SOUND_CHANNELS)
        return;
    sound_ends[channel] = 0;
    sound_event(event, sizeof event);
}

static boolean gom_sound_playing(int channel)
{
    return channel >= 0 && channel < SOUND_CHANNELS
        && gametic < sound_ends[channel];
}

static snddevice_t gom_sound_devices[] = {
    SNDDEVICE_SB, SNDDEVICE_PAS, SNDDEVICE_GUS, SNDDEVICE_WAVEBLASTER,
    SNDDEVICE_SOUNDCANVAS, SNDDEVICE_AWE32,
};

sound_module_t gom_sound_module = {
    gom_sound_devices,
    sizeof gom_sound_devices / sizeof gom_sound_devices[0],
    gom_sound_init,
    gom_sound_shutdown,
    gom_sound_lump,
    gom_sound_update,
    gom_sound_params,
    gom_sound_start,
    gom_sound_stop,
    gom_sound_playing,
    gom_sound_cache,
};

// ---- The loop ----

static void run_tic(const uint8_t *payload, uint32_t len)
{
    static ticcmd_t commands[MAXPLAYERS];
    uint8_t mask;
    uint8_t flags;
    int i;

    if (len < 6 + MAXPLAYERS * COMMAND_BYTES)
        fail("a tic message was too short");

    if ((int) le32(payload) != gametic)
        fail("a tic arrived out of order");
    mask = payload[4];
    flags = payload[5];

    for (i = 0; i < MAXPLAYERS; ++i)
    {
        boolean wanted = (mask >> i) & 1;
        unpack_command(&commands[i], payload + 6 + i * COMMAND_BYTES);

        // Somebody arriving. Every copy does this on the same tic, so every
        // copy puts them in the same place: the engine's own respawn, which
        // in a network game finds them a free start.
        if (wanted && !playeringame[i])
        {
            playeringame[i] = true;
            memset(&players[i], 0, sizeof players[i]);
            players[i].playerstate = PST_REBORN;
        }
        // Somebody leaving takes their marine with them, rather than
        // leaving it standing where they were for the others to trip over.
        else if (!wanted && playeringame[i])
        {
            playeringame[i] = false;
            if (players[i].mo)
            {
                players[i].mo->player = NULL;
                P_RemoveMobj(players[i].mo);
                players[i].mo = NULL;
            }
        }
    }

    netcmds = commands;
    G_Ticker();
    gametic++;

    // Sounds follow whatever made them, and channels whose sound has ended
    // are freed. Only with a body to hear from.
    if (playeringame[consoleplayer] && players[consoleplayer].mo)
        S_UpdateSounds(players[consoleplayer].mo);

    if (flags & 1)
    {
        // Heard just before the picture they go with.
        send_sounds();
        // No melt between levels: it runs on the clock, for a second, and
        // every copy would sit in it while the others waited.
        wipegamestate = gamestate;
        D_Display();
    }
}

static void post_key(const uint8_t *payload, uint32_t len)
{
    event_t ev;
    if (len < 3)
        return;
    memset(&ev, 0, sizeof ev);
    ev.type = payload[0] ? ev_keydown : ev_keyup;
    ev.data1 = payload[1];
    ev.data2 = payload[2];
    D_PostEvent(&ev);
}

static void post_mouse(const uint8_t *payload, uint32_t len)
{
    event_t ev;
    if (len < 5)
        return;
    memset(&ev, 0, sizeof ev);
    ev.type = ev_mouse;
    ev.data1 = payload[0];
    ev.data2 = le16(payload + 1);
    ev.data3 = le16(payload + 3);
    D_PostEvent(&ev);
}

static void build_command(const uint8_t *payload, uint32_t len)
{
    ticcmd_t cmd;
    uint8_t out[4 + COMMAND_BYTES];
    uint32_t tic;

    if (len < 4)
        fail("an ask message was too short");
    tic = le32(payload);

    // Everything typed since the last command, through the game's own
    // responders — which is also how chat, the automap and the status bar
    // hear about keys. Never the menu: it could quit the program or pause
    // the game for everybody.
    D_ProcessEvents();
    G_BuildTiccmd(&cmd, (int) tic);

    memcpy(out, payload, 4);
    pack_command(out + 4, &cmd);
    send_message('c', out, sizeof out);
}

// Called from the Rust `main` in ../src/main.rs, which is all that is there.
int gom_doom_main(int argc, char **argv)
{
    static uint8_t payload[64 + MAXPLAYERS * COMMAND_BYTES];
    uint8_t head[5];
    uint8_t slot;

    out_fd = dup(1);
    if (out_fd < 0 || dup2(2, 1) < 0)
        fail("could not set aside stdout");

    gom_mode = 1;
    singletics = true;

    // `-gomslot N` is which player this copy is; `-gomplayers MASK` is who is
    // in the game when it starts.
    {
        int i;
        for (i = 1; i + 1 < argc; ++i)
        {
            if (!strcmp(argv[i], "-gomslot"))
                gom_slot = atoi(argv[i + 1]);
            else if (!strcmp(argv[i], "-gomplayers"))
                gom_players = atoi(argv[i + 1]);
        }
    }
    if (gom_slot < 0 || gom_slot >= MAXPLAYERS)
        fail("-gomslot must be 0 to 3");

    doomgeneric_Create(argc, argv);
    // As loud as the engine goes: how loud it is to somebody listening is
    // their page's business, and a quiet start only throws away resolution.
    S_SetSfxVolume(127);

    slot = (uint8_t) gom_slot;
    send_message('r', &slot, 1);

    for (;;)
    {
        uint32_t len;
        if (!read_all(head, sizeof head))
            return 0;
        len = le32(head + 1);
        if (len > sizeof payload)
            fail("a message was too long");
        if (!read_all(payload, len))
            return 0;

        switch (head[0])
        {
            case 'k': post_key(payload, len); break;
            case 'm': post_mouse(payload, len); break;
            case 'a': build_command(payload, len); break;
            case 't': run_tic(payload, len); break;
            case 'y':
                // Whatever was heard while catching up was heard by nobody.
                sounds_len = 0;
                send_message('y', payload, len);
                break;
            case 'q': return 0;
            default: fail("an unknown message arrived");
        }
    }
}
