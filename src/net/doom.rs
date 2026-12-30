//! Doom, played in a room.
//!
//! The world decides who is playing and who is watching; this is the half that
//! plays. It lives in the gate because the gate holds the sockets, and a game
//! sends each player thirty-five pictures a second — none of which should go
//! near the world, its lock, or its ten-a-second tick.
//!
//! Each player gets their own copy of the game: a `gom-doom` process, which
//! says nothing and does nothing until told (see `doom/c/gom.c`). Every tic,
//! each copy is asked for its player's command; every copy is then handed all
//! of them. That is how Doom's own network game kept four PCs identical, and
//! it keeps these identical for the same reason — and each draws what its own
//! player sees, with its own status bar, messages and map.
//!
//! Somebody arriving after the start gets a copy that replays every tic so far
//! without drawing anything. Once it says it has caught up, the next tic puts
//! them in the game, which every copy does on the same tic.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

use crate::db::object::Dbref;
use crate::ipc::protocol::DoomTable;

/// Doom's four players.
pub const SLOTS: usize = 4;
/// Doom thinks thirty-five times a second, whatever else is going on.
const TICS_PER_SECOND: u32 = 35;
const FRAME_BYTES: usize = 320 * 200;
const PALETTE_BYTES: usize = 768;
const COMMAND_BYTES: usize = 8;
/// How long a copy may take to answer before it is given up on.
///
/// Generous: a copy that is slow for one tic holds up everybody for that tic,
/// but a copy given up on takes its player out of the game.
const ANSWER: Duration = Duration::from_secs(3);
/// The first byte of a picture sent to a page. Everything else a page is sent
/// is text; this is the only binary message there is.
pub const FRAME_KIND: u8 = b'F';

/// What a game needs to know that is not about the room.
#[derive(Debug, Clone)]
pub struct Settings {
    pub program: PathBuf,
    pub wad: PathBuf,
    pub fps: u32,
    pub skill: u8,
    /// Where the copies run. Doom makes a directory for saved games wherever
    /// it is started, whether or not anybody saves.
    pub run_dir: PathBuf,
}

impl Settings {
    pub fn from_config(config: &crate::config::Config) -> Self {
        // Made whole here, against where the server was started. A copy runs
        // in `run_dir`, and `data/doom/freedoom2.wad` read from there is
        // `data/doom/data/doom/freedoom2.wad` — which is how every game on the
        // first real server failed to start.
        let whole = |path: &std::path::Path| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        Settings {
            program: whole(&config.doom.program()),
            wad: whole(&config.doom_wad()),
            fps: config.doom.fps.clamp(1, TICS_PER_SECOND),
            skill: config.doom.skill.clamp(1, 5),
            run_dir: whole(&config.db.dir.join("doom")),
        }
    }
}

/// Where pictures and words go. The gate, or a test.
pub trait Screens: Send + Sync + 'static {
    /// Put a picture in front of somebody, on every page they have open.
    fn show(&self, who: Dbref, frame: Arc<[u8]>);
    /// Tell somebody something, wherever they are.
    fn say(&self, who: Dbref, text: &str);
    /// Sounds to play, on every page they have open with a game showing.
    fn sounds(&self, who: Dbref, event: serde_json::Value);
}

/// Something a running game is told.
enum Order {
    Table(DoomTable),
    Input { who: Dbref, input: Vec<u8> },
    Stop,
}

/// Every game being played, by room.
#[derive(Default)]
pub struct Hall {
    settings: Mutex<Option<Settings>>,
    games: Mutex<HashMap<Dbref, mpsc::UnboundedSender<Order>>>,
    /// Which room each player is playing in, so a key can be sent to the right
    /// game without asking the world.
    playing: Mutex<HashMap<Dbref, Dbref>>,
    /// Sound effects already turned into something a browser can play, by
    /// name. `None` for a name the data does not have, so it is not looked
    /// for twice.
    samples: Mutex<HashMap<String, Option<Arc<[u8]>>>>,
}

impl Hall {
    /// Say where the program and the data are. Until this is called no game
    /// can start.
    pub fn configure(&self, settings: Settings) {
        if let Ok(mut held) = self.settings.lock() {
            *held = Some(settings);
        }
    }

    /// What games will be started with.
    #[cfg(test)]
    pub fn settings(&self) -> Option<Settings> {
        self.settings.lock().ok().and_then(|held| held.clone())
    }

    /// Make one room's game match what the world wants.
    pub fn table(&self, table: DoomTable, screens: Arc<dyn Screens>) {
        let room = table.room;
        let anybody = table.players.iter().any(Option::is_some);
        if let Ok(mut playing) = self.playing.lock() {
            playing.retain(|_, r| *r != room);
            for who in table.players.iter().flatten() {
                playing.insert(*who, room);
            }
        }
        let Ok(mut games) = self.games.lock() else { return };
        if !anybody {
            if let Some(game) = games.remove(&room) {
                let _ = game.send(Order::Stop);
            }
            return;
        }
        if let Some(game) = games.get(&room)
            && game.send(Order::Table(table.clone())).is_ok()
        {
            return;
        }
        let Some(settings) = self.settings.lock().ok().and_then(|s| s.clone()) else {
            return;
        };
        let (tx, rx) = mpsc::unbounded_channel();
        games.insert(room, tx);
        tokio::spawn(play(settings, table, rx, screens));
    }

    /// A key or a mouse movement from somebody's page.
    pub fn input(&self, who: Dbref, input: &[u8]) {
        let Some(room) = self.playing.lock().ok().and_then(|p| p.get(&who).copied()) else {
            return;
        };
        if let Some(game) = self.games.lock().ok().and_then(|g| g.get(&room).cloned()) {
            let _ = game.send(Order::Input {
                who,
                input: input.to_vec(),
            });
        }
    }

    /// One of Doom's sound effects, as a WAV file, by the name the engine
    /// calls it (`pistol`, `oof`). `None` for a name that is not a sound in
    /// the game data, or for no game data at all.
    pub fn sample(&self, name: &str) -> Option<Arc<[u8]>> {
        let name = name.to_ascii_lowercase();
        if name.is_empty() || name.len() > 6 || !name.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        if let Some(known) = self.samples.lock().ok()?.get(&name) {
            return known.clone();
        }
        let wad = self.settings.lock().ok()?.as_ref()?.wad.clone();
        let found = read_lump(&wad, &format!("DS{}", name.to_ascii_uppercase()))
            .and_then(|lump| wav_from_dmx(&lump))
            .map(Arc::from);
        if let Ok(mut samples) = self.samples.lock() {
            samples.insert(name, found.clone());
        }
        found
    }

    /// End every game. For a world being replaced: the new one will not know
    /// any of them are being played.
    pub fn stop_all(&self) {
        if let Ok(mut games) = self.games.lock() {
            for (_, game) in games.drain() {
                let _ = game.send(Order::Stop);
            }
        }
        if let Ok(mut playing) = self.playing.lock() {
            playing.clear();
        }
    }
}

/// One lump out of a WAD, by name: the last of that name, as Doom reads them.
///
/// Only the directory and the one lump are read, not the whole 28 MB.
fn read_lump(wad: &std::path::Path, wanted: &str) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(wad).ok()?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head).ok()?;
    if &head[1..4] != b"WAD" {
        return None;
    }
    let count = u32::from_le_bytes(head[4..8].try_into().ok()?) as usize;
    let at = u32::from_le_bytes(head[8..12].try_into().ok()?) as u64;
    if count > 100_000 {
        return None;
    }
    let mut directory = vec![0u8; count * 16];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.read_exact(&mut directory).ok()?;
    let (pos, size) = directory.chunks_exact(16).rev().find_map(|entry| {
        let name = &entry[8..16];
        let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(8)];
        name.eq_ignore_ascii_case(wanted.as_bytes()).then(|| {
            (
                u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]) as u64,
                u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]) as usize,
            )
        })
    })?;
    if size > 4 * 1024 * 1024 {
        return None;
    }
    let mut lump = vec![0u8; size];
    file.seek(SeekFrom::Start(pos)).ok()?;
    file.read_exact(&mut lump).ok()?;
    Some(lump)
}

/// A Doom sound lump as a WAV file.
///
/// Doom's own format is eight bytes of header — 3, the rate, the number of
/// samples — then unsigned 8-bit mono, with sixteen bytes of padding at each
/// end that were never meant to be heard. A WAV of the same samples is a
/// header away, and every browser can play one.
fn wav_from_dmx(lump: &[u8]) -> Option<Vec<u8>> {
    if lump.len() < 8 || lump[0] != 3 || lump[1] != 0 {
        return None;
    }
    let rate = u16::from_le_bytes([lump[2], lump[3]]) as u32;
    let count = u32::from_le_bytes([lump[4], lump[5], lump[6], lump[7]]) as usize;
    let data = lump.get(8..8 + count.min(lump.len() - 8))?;
    let data = if data.len() > 32 { &data[16..data.len() - 16] } else { data };
    if rate == 0 || data.is_empty() {
        return None;
    }
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes()); // bytes a second, at one a sample
    wav.extend_from_slice(&1u16.to_le_bytes()); // bytes a frame
    wav.extend_from_slice(&8u16.to_le_bytes()); // bits a sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(data);
    Some(wav)
}

/// One message to a copy: `[kind][length u32 LE][payload]`.
fn message(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Turn what a page sent into what a copy understands, or nothing.
///
/// A page sends `k` with pressed, key and character, or `m` with buttons and
/// two movements. Anything else is dropped here rather than handed to C.
fn from_page(input: &[u8]) -> Option<Vec<u8>> {
    match input {
        [b'k', down, key, ch] if *key != 0 => Some(message(b'k', &[*down, *key, *ch])),
        [b'm', rest @ ..] if rest.len() == 5 => Some(message(b'm', rest)),
        _ => None,
    }
}

/// Whether a picture is wanted after this tic.
///
/// Spread evenly: at 20 a second, a picture after about every seventh tic in
/// every four, not twenty in a row and then nothing.
fn draws(tic: u32, fps: u32) -> bool {
    let fps = fps.clamp(1, TICS_PER_SECOND) as u64;
    let tic = tic as u64;
    (tic + 1) * fps / TICS_PER_SECOND as u64 != tic * fps / TICS_PER_SECOND as u64
}

/// A command a copy built, with anything that would act for everybody taken
/// out.
///
/// The special buttons pause the game and save it, for every player at once.
/// Nobody asked for either, and one person should not be able to stop four.
fn tamed(mut command: [u8; COMMAND_BYTES]) -> [u8; COMMAND_BYTES] {
    const SPECIAL: u8 = 0x80;
    if command[5] & SPECIAL != 0 {
        command[5] = 0;
    }
    command
}

/// A picture as a page is sent it: the kind, which player, the tic, and then
/// the palette and the picture deflated together.
///
/// The palette goes with every picture rather than when it changes, because a
/// page too slow to keep up is sent only the newest picture — and a palette
/// sent on its own would be dropped the same way, leaving somebody looking
/// through a red haze long after the damage was over. It costs a few hundred
/// bytes a picture, deflated.
fn picture(slot: u8, tic: u32, palette: &[u8], frame: &[u8]) -> Arc<[u8]> {
    let mut out = vec![FRAME_KIND, slot];
    out.extend_from_slice(&tic.to_le_bytes());
    let mut deflate = flate2::write::DeflateEncoder::new(out, flate2::Compression::fast());
    let _ = deflate.write_all(palette);
    let _ = deflate.write_all(frame);
    deflate.finish().unwrap_or_default().into()
}

/// A copy's sounds, as a page is sent them: which channel, what to play, how
/// loud (0–127) and how far to one side (0 left, 128 centre, 254 right).
///
/// Words rather than bytes, and on the ordinary queue rather than beside the
/// pictures: a picture may be skipped for a page that cannot keep up, and a
/// sound skipped with it would be a gunshot nobody heard. They are few enough
/// that it costs nothing.
fn sounds_event(slot: u8, bytes: &[u8]) -> Option<serde_json::Value> {
    let mut heard = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match &bytes[at..] {
            [b's', channel, volume, sep, len, rest @ ..] if rest.len() >= *len as usize => {
                let name = &rest[..*len as usize];
                // Six letters or so, as the engine names them. Anything else
                // is not passed on to a page that will ask for it by name.
                if !name.is_empty() && name.iter().all(|c| c.is_ascii_alphanumeric()) {
                    heard.push(serde_json::json!({
                        "c": channel, "v": volume, "s": sep,
                        "n": String::from_utf8_lossy(name).to_ascii_lowercase(),
                    }));
                }
                at += 5 + *len as usize;
            }
            [b'u', channel, volume, sep, ..] => {
                heard.push(serde_json::json!({ "c": channel, "v": volume, "s": sep }));
                at += 4;
            }
            [b'x', channel, ..] => {
                heard.push(serde_json::json!({ "c": channel, "stop": true }));
                at += 2;
            }
            _ => break,
        }
    }
    (!heard.is_empty()).then(|| serde_json::json!({ "type": "doom_sound", "seat": slot, "sounds": heard }))
}

/// One player's copy of the game.
struct Copy {
    who: Dbref,
    to: mpsc::UnboundedSender<Vec<u8>>,
    from: mpsc::UnboundedReceiver<(u8, Vec<u8>)>,
    /// Caught up with everybody else and playing.
    live: bool,
    palette: Vec<u8>,
    /// Sounds heard since the last picture, as the copy sent them.
    sounds: Vec<u8>,
    _child: Child,
}

impl Copy {
    fn start(settings: &Settings, slot: usize, deathmatch: bool) -> std::io::Result<Copy> {
        let _ = std::fs::create_dir_all(&settings.run_dir);
        let log = std::fs::File::create(settings.run_dir.join(format!("slot{slot}.log")))
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());
        let mut command = Command::new(&settings.program);
        command
            .arg("-iwad")
            .arg(&settings.wad)
            .args(["-warp", "1", "-skill", &settings.skill.to_string()])
            .args(["-gomslot", &slot.to_string(), "-gomplayers", "0"])
            // An error is said on stderr, which goes to the log, and ends the
            // copy. Without this the engine puts up a dialog box on whatever
            // screen the server's machine has, and waits for somebody there
            // to press OK.
            .arg("-nogui")
            .current_dir(&settings.run_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .kill_on_drop(true);
        if deathmatch {
            command.arg("-deathmatch");
        }
        let mut child = command.spawn()?;
        let mut stdin = child.stdin.take().expect("stdin was piped");
        let mut stdout = child.stdout.take().expect("stdout was piped");

        let (to, mut outgoing) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(bytes) = outgoing.recv().await {
                if stdin.write_all(&bytes).await.is_err() {
                    break;
                }
            }
        });
        let (incoming, from) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut head = [0u8; 5];
            loop {
                if stdout.read_exact(&mut head).await.is_err() {
                    break;
                }
                let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
                if len > FRAME_BYTES {
                    break;
                }
                let mut payload = vec![0u8; len];
                if stdout.read_exact(&mut payload).await.is_err() {
                    break;
                }
                if incoming.send((head[0], payload)).is_err() {
                    break;
                }
            }
        });
        Ok(Copy {
            who: Dbref::NOTHING,
            to,
            from,
            live: false,
            palette: vec![0; PALETTE_BYTES],
            sounds: Vec::new(),
            _child: child,
        })
    }

    fn send(&self, kind: u8, payload: &[u8]) -> bool {
        self.to.send(message(kind, payload)).is_ok()
    }

    /// Wait for one kind of message, keeping the palette up to date on the
    /// way. `None` when the copy has died or taken too long.
    async fn expect(&mut self, kind: u8) -> Option<Vec<u8>> {
        let deadline = tokio::time::Instant::now() + ANSWER;
        loop {
            let (got, payload) = tokio::time::timeout_at(deadline, self.from.recv())
                .await
                .ok()??;
            if got == kind {
                return Some(payload);
            }
            if got == b'S' {
                self.sounds.extend_from_slice(&payload);
            } else if got == b'p' && payload.len() == PALETTE_BYTES {
                self.palette = payload;
            }
        }
    }
}

/// Play one room's game until nobody is left in it.
async fn play(
    settings: Settings,
    table: DoomTable,
    mut orders: mpsc::UnboundedReceiver<Order>,
    screens: Arc<dyn Screens>,
) {
    let room = table.room;
    let mut game = Game {
        settings,
        deathmatch: table.deathmatch,
        table: table.clone(),
        copies: Default::default(),
        tic: 0,
        log: Vec::new(),
        screens,
    };
    game.take(table);
    tracing::info!(%room, "doom started");

    let period = Duration::from_nanos(1_000_000_000 / TICS_PER_SECOND as u64);
    let mut clock = tokio::time::interval(period);
    // Behind is behind: a game that fell back a second does not then play a
    // second of tics at once to catch up.
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    'playing: loop {
        tokio::select! {
            _ = clock.tick() => {}
            order = orders.recv() => {
                match order {
                    Some(order) => if !game.obey(order) { break 'playing },
                    None => break 'playing,
                }
                continue;
            }
        }
        while let Ok(order) = orders.try_recv() {
            if !game.obey(order) {
                break 'playing;
            }
        }
        if game.copies.iter().all(Option::is_none) {
            break;
        }
        game.tic().await;
    }
    for copy in game.copies.iter().flatten() {
        copy.send(b'q', &[]);
    }
    tracing::info!(%room, tics = game.tic, "doom ended");
}

struct Game {
    settings: Settings,
    deathmatch: bool,
    table: DoomTable,
    copies: [Option<Copy>; SLOTS],
    tic: u32,
    /// Every tic so far, as sent, for somebody arriving late to replay.
    log: Vec<Vec<u8>>,
    screens: Arc<dyn Screens>,
}

impl Game {
    /// Act on an order. `false` means stop.
    fn obey(&mut self, order: Order) -> bool {
        match order {
            Order::Table(table) => self.take(table),
            Order::Input { who, input } => {
                if let (Some(copy), Some(bytes)) = (
                    self.copies.iter().flatten().find(|c| c.who == who),
                    from_page(&input),
                ) {
                    let _ = copy.to.send(bytes);
                }
            }
            Order::Stop => return false,
        }
        true
    }

    /// Make the copies match who the world says is playing.
    fn take(&mut self, table: DoomTable) {
        for slot in 0..SLOTS {
            let wanted = table.players[slot];
            let held = self.copies[slot].as_ref().map(|c| c.who);
            if held == wanted {
                continue;
            }
            // Somebody else in this seat, or nobody: the old copy goes.
            if let Some(copy) = self.copies[slot].take() {
                copy.send(b'q', &[]);
            }
            let Some(who) = wanted else { continue };
            match Copy::start(&self.settings, slot, self.deathmatch) {
                Ok(mut copy) => {
                    copy.who = who;
                    // Everything so far, without pictures, then a question it
                    // answers once it has done all of it.
                    for tic in &self.log {
                        copy.send(b't', tic);
                    }
                    copy.send(b'y', &self.tic.to_le_bytes());
                    self.copies[slot] = Some(copy);
                }
                Err(e) => {
                    tracing::warn!(error = %e, program = %self.settings.program.display(), "could not start gom-doom");
                    self.screens.say(who, "Doom could not be started here.");
                }
            }
        }
        self.table = table;
    }

    /// Run one tic.
    async fn tic(&mut self) {
        // Anybody who has caught up is in from this tic. Anybody who died
        // trying is out.
        for slot in 0..SLOTS {
            let Some(copy) = self.copies[slot].as_mut().filter(|c| !c.live) else { continue };
            loop {
                match copy.from.try_recv() {
                    Ok((b'y', _)) => copy.live = true,
                    Ok((b'p', palette)) if palette.len() == PALETTE_BYTES => copy.palette = palette,
                    Ok(_) => {}
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        self.lose(slot);
                        break;
                    }
                }
            }
        }
        let mut mask = 0u8;
        for (slot, copy) in self.copies.iter().enumerate() {
            if copy.as_ref().is_some_and(|c| c.live) {
                mask |= 1 << slot;
            }
        }
        if mask == 0 {
            // Nobody has caught up yet — which at the start is everybody.
            return;
        }

        // Each player's command, from their own copy.
        let tic = self.tic;
        let mut commands = [[0u8; COMMAND_BYTES]; SLOTS];
        for copy in self.copies.iter().flatten().filter(|c| c.live) {
            copy.send(b'a', &tic.to_le_bytes());
        }
        let mut lost = Vec::new();
        for (slot, command) in commands.iter_mut().enumerate() {
            let Some(copy) = self.copies[slot].as_mut().filter(|c| c.live) else { continue };
            match copy.expect(b'c').await {
                Some(answer) if answer.len() == 4 + COMMAND_BYTES => {
                    command.copy_from_slice(&answer[4..]);
                    *command = tamed(*command);
                }
                _ => lost.push(slot),
            }
        }
        for slot in lost {
            self.lose(slot);
            mask &= !(1 << slot);
        }

        // All of them, to every copy — including any still catching up,
        // which must see every tic in order.
        let draw = draws(tic, self.settings.fps);
        let mut payload = Vec::with_capacity(6 + SLOTS * COMMAND_BYTES);
        payload.extend_from_slice(&tic.to_le_bytes());
        payload.push(mask);
        payload.push(0);
        for command in &commands {
            payload.extend_from_slice(command);
        }
        for copy in self.copies.iter().flatten() {
            let mut sent = payload.clone();
            sent[5] = u8::from(draw && copy.live);
            copy.send(b't', &sent);
        }
        self.log.push(payload);
        self.tic += 1;

        if !draw {
            return;
        }
        for slot in 0..SLOTS {
            let Some(copy) = self.copies[slot].as_mut().filter(|c| c.live) else { continue };
            let Some(frame) = copy.expect(b'f').await.filter(|f| f.len() == FRAME_BYTES) else {
                self.lose(slot);
                continue;
            };
            let shown = picture(slot as u8, tic, &copy.palette, &frame);
            let heard = sounds_event(slot as u8, &std::mem::take(&mut copy.sounds));
            for who in self.viewers(slot) {
                self.screens.show(who, Arc::clone(&shown));
                if let Some(heard) = &heard {
                    self.screens.sounds(who, heard.clone());
                }
            }
        }
    }

    /// Everybody looking through one player's eyes: the player, and whoever
    /// is watching them.
    fn viewers(&self, slot: usize) -> Vec<Dbref> {
        let mut viewers: Vec<Dbref> = self.table.players[slot].into_iter().collect();
        viewers.extend(
            self.table
                .watchers
                .iter()
                .filter(|(_, watched)| *watched as usize == slot)
                .map(|(who, _)| *who),
        );
        viewers
    }

    /// A copy that died or stopped answering. Its player is out; the others
    /// carry on.
    fn lose(&mut self, slot: usize) {
        if let Some(copy) = self.copies[slot].take() {
            tracing::warn!(slot, player = %copy.who, tic = self.tic, "a copy of doom stopped answering");
            self.screens.say(copy.who, "Your game of Doom stopped.");
            self.table.players[slot] = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pictures and words, caught instead of shown.
    #[derive(Default)]
    struct Caught {
        pictures: Mutex<Vec<(Dbref, Arc<[u8]>)>>,
        said: Mutex<Vec<(Dbref, String)>>,
        heard: Mutex<Vec<(Dbref, serde_json::Value)>>,
    }

    impl Screens for Caught {
        fn show(&self, who: Dbref, frame: Arc<[u8]>) {
            self.pictures.lock().unwrap().push((who, frame));
        }
        fn say(&self, who: Dbref, text: &str) {
            self.said.lock().unwrap().push((who, text.to_string()));
        }
        fn sounds(&self, who: Dbref, event: serde_json::Value) {
            self.heard.lock().unwrap().push((who, event));
        }
    }

    /// The real program and the real data, when both are here. `None` — and
    /// the test says so — on a machine without the game data, which is not
    /// committed.
    fn real() -> Option<Settings> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad = std::env::var_os("GOM_DOOM_WAD")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("data/doom/freedoom2.wad"));
        let program = root.join("target/debug/gom-doom");
        if !wad.exists() || !program.exists() {
            eprintln!("skipped: needs {} and {}", wad.display(), program.display());
            return None;
        }
        let run_dir = std::env::temp_dir().join(format!("gom-doom-test-{}", std::process::id()));
        Some(Settings { program, wad, fps: 35, skill: 3, run_dir })
    }

    fn inflate(picture: &[u8]) -> Vec<u8> {
        use std::io::Read;
        let mut out = Vec::new();
        flate2::read::DeflateDecoder::new(&picture[6..]).read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn the_pistol_is_in_the_game_data() {
        let Some(settings) = real() else { return };
        let hall = Hall::default();
        hall.configure(settings);
        let pistol = hall.sample("pistol").expect("no pistol");
        assert_eq!(&pistol[..4], b"RIFF");
        assert!(pistol.len() > 1000);
        assert!(hall.sample("nosuchsound").is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_people_see_their_own_game_and_a_third_arrives_late() {
        let Some(settings) = real() else { return };
        let caught = Arc::new(Caught::default());
        let hall = Hall::default();
        hall.configure(settings);
        let (ada, bob, cyd, eve) = (Dbref::new(10), Dbref::new(11), Dbref::new(12), Dbref::new(13));
        let room = Dbref::new(2);
        let table = |players: [Option<Dbref>; 4]| DoomTable {
            room,
            deathmatch: false,
            players,
            watchers: vec![(eve, 1)],
        };
        hall.table(table([Some(ada), Some(bob), None, None]), caught.clone());
        // Bob walks forward; Ada does nothing.
        hall.input(bob, b"k\x01\xad\x00");
        tokio::time::sleep(Duration::from_secs(2)).await;

        let seen = |who: Dbref| -> Vec<Arc<[u8]>> {
            caught.pictures.lock().unwrap().iter().filter(|(w, _)| *w == who).map(|(_, p)| p.clone()).collect()
        };
        let ada_saw = seen(ada);
        let bob_saw = seen(bob);
        assert!(ada_saw.len() > 30, "Ada saw {} pictures in two seconds", ada_saw.len());
        assert!(ada_saw.iter().all(|p| p[1] == 0), "Ada was shown somebody else's view");
        assert!(bob_saw.iter().all(|p| p[1] == 1));
        // Eve watches Bob, and sees what he sees.
        assert_eq!(seen(eve).len(), bob_saw.len());
        // Bob moved and Ada did not, so they are not looking at the same thing
        // — and the palette came with the picture, so it is not all black.
        let (a, b) = (inflate(ada_saw.last().unwrap()), inflate(bob_saw.last().unwrap()));
        assert_ne!(a[PALETTE_BYTES..], b[PALETTE_BYTES..]);
        assert!(a[..PALETTE_BYTES].iter().any(|c| *c != 0), "no palette");

        // Cyd arrives: a new copy catches up, then joins.
        hall.table(table([Some(ada), Some(bob), Some(cyd), None]), caught.clone());
        tokio::time::sleep(Duration::from_secs(2)).await;
        let cyd_saw = seen(cyd);
        assert!(cyd_saw.len() > 20, "Cyd saw {} pictures", cyd_saw.len());
        assert!(cyd_saw.iter().all(|p| p[1] == 2));
        assert!(caught.said.lock().unwrap().is_empty(), "{:?}", caught.said.lock().unwrap());

        // Everybody leaves: the game ends, and the pictures stop.
        hall.table(table([None, None, None, None]), caught.clone());
        tokio::time::sleep(Duration::from_millis(300)).await;
        let before = caught.pictures.lock().unwrap().len();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(caught.pictures.lock().unwrap().len(), before, "pictures after the game ended");
        // What each copy said on stderr, which would include a game that
        // came apart: every copy has to agree on every tic.
        let run_dir = hall.settings.lock().unwrap().as_ref().unwrap().run_dir.clone();
        for slot in 0..3 {
            let said = std::fs::read_to_string(run_dir.join(format!("slot{slot}.log"))).unwrap_or_default();
            assert!(!said.contains("consistency failure"), "copy {slot} fell out of step:\n{said}");
        }
        let _ = std::fs::remove_dir_all(run_dir);
    }

    #[test]
    fn paths_from_the_config_are_made_whole_before_a_copy_moves_elsewhere() {
        let mut config = crate::config::Config::default();
        config.db.dir = PathBuf::from("data");
        let settings = Settings::from_config(&config);
        assert!(settings.wad.is_absolute(), "{}", settings.wad.display());
        assert!(settings.run_dir.is_absolute());
        assert!(settings.program.is_absolute());
        assert!(settings.wad.ends_with("data/doom/freedoom2.wad"), "the default is the data folder's");
    }

    #[test]
    fn a_doom_sound_becomes_a_wav_without_its_padding() {
        let mut lump = vec![3, 0, 0x11, 0x2b]; // 11025 a second
        let samples: Vec<u8> = (0..100).collect();
        lump.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        lump.extend_from_slice(&samples);
        let wav = wav_from_dmx(&lump).unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 11025);
        assert_eq!(&wav[44..], &samples[16..84]);
        assert!(wav_from_dmx(b"not a sound").is_none());
    }

    #[test]
    fn a_name_that_is_not_a_sound_is_not_looked_for() {
        let hall = Hall::default();
        assert!(hall.sample("../../etc").is_none());
        assert!(hall.sample("").is_none());
        assert!(hall.sample("toolongname").is_none());
    }

    #[test]
    fn sounds_are_read_into_words_and_nothing_strange_gets_through() {
        let mut bytes = vec![b'x', 0];
        bytes.extend_from_slice(&[b's', 0, 127, 128, 6]);
        bytes.extend_from_slice(b"pistol");
        bytes.extend_from_slice(&[b'u', 3, 40, 20]);
        bytes.extend_from_slice(&[b's', 1, 9, 9, 3]);
        bytes.extend_from_slice(b"../");
        let event = sounds_event(2, &bytes).unwrap();
        assert_eq!(event["seat"], 2);
        let heard = event["sounds"].as_array().unwrap();
        assert_eq!(heard.len(), 3, "{heard:?}");
        assert_eq!(heard[0]["stop"], true);
        assert_eq!(heard[1]["n"], "pistol");
        assert_eq!(heard[1]["s"], 128);
        assert_eq!(heard[2]["v"], 40);
        assert!(sounds_event(0, &[]).is_none());
    }

    #[test]
    fn a_message_is_its_kind_its_length_and_itself() {
        assert_eq!(message(b'a', &[7, 0, 0, 0]), vec![b'a', 4, 0, 0, 0, 7, 0, 0, 0]);
        assert_eq!(message(b'q', &[]), vec![b'q', 0, 0, 0, 0]);
    }

    #[test]
    fn only_keys_and_the_mouse_get_through_from_a_page() {
        assert_eq!(from_page(b"k\x01\xad\x00"), Some(message(b'k', &[1, 0xad, 0])));
        assert_eq!(from_page(&[b'm', 1, 5, 0, 0, 0]), Some(message(b'm', &[1, 5, 0, 0, 0])));
        // A tic, a quit, or a key with no code: nothing a page may send.
        assert_eq!(from_page(b"t\x00\x00\x00"), None);
        assert_eq!(from_page(b"q"), None);
        assert_eq!(from_page(b"k\x01\x00\x00"), None);
        assert_eq!(from_page(&[b'm', 1, 5, 0]), None);
    }

    #[test]
    fn pictures_are_spread_across_the_second() {
        let count = |fps| (0..TICS_PER_SECOND).filter(|t| draws(*t, fps)).count();
        assert_eq!(count(35), 35);
        assert_eq!(count(20), 20);
        assert_eq!(count(1), 1);
        // Never two missing in a row at 20: evenly spread, not bunched.
        let drawn: Vec<bool> = (0..70).map(|t| draws(t, 20)).collect();
        assert!(!drawn.windows(3).any(|w| w == [false, false, false]));
    }

    #[test]
    fn nobody_can_pause_or_save_for_everybody() {
        // forward, side, turn, turn, chat, buttons, consistency, zero
        let pause = [0, 0, 0, 0, 0, 0x80 | 1, 9, 0];
        assert_eq!(tamed(pause)[5], 0);
        let fire = [25, 0, 0, 0, 0, 1, 9, 0];
        assert_eq!(tamed(fire), fire);
    }

    #[test]
    fn a_picture_carries_its_palette_and_inflates_back() {
        use std::io::Read;
        let palette = vec![3u8; PALETTE_BYTES];
        let frame = vec![7u8; FRAME_BYTES];
        let shown = picture(2, 99, &palette, &frame);
        assert_eq!(shown[0], FRAME_KIND);
        assert_eq!(shown[1], 2);
        assert_eq!(u32::from_le_bytes([shown[2], shown[3], shown[4], shown[5]]), 99);
        let mut inflated = Vec::new();
        flate2::read::DeflateDecoder::new(&shown[6..])
            .read_to_end(&mut inflated)
            .unwrap();
        assert_eq!(&inflated[..PALETTE_BYTES], &palette[..]);
        assert_eq!(&inflated[PALETTE_BYTES..], &frame[..]);
        assert!(shown.len() < 2000, "a flat picture should deflate to almost nothing");
    }
}
