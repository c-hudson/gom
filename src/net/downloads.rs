//! Copies from YouTube: the world's half.
//!
//! The runner is in [`crate::download`] and knows nothing about the world.
//! This is asking it for a copy on somebody's behalf, and keeping what comes
//! back as a track in the player it was asked for — after asking again
//! whether it still may be, because a download takes minutes and a lot can
//! change in a minute.

use super::Hub;
use crate::db::object::Dbref;
use crate::download::{Answer, Downloader, Keep, Request};
use crate::net::music;
use crate::perm;

/// The downloader, and what the world needs to know beside it.
pub struct Downloads {
    downloader: Downloader,
    /// What a copy keeps unless its player says otherwise.
    keep: Keep,
    /// How many sounds one person may have waiting to be approved. A copy is
    /// one more, so it counts against the same number an upload does.
    pending_limit: usize,
    /// Asked for and not yet back: who asked, into what, and which video.
    ///
    /// So the same video is not fetched twice into one player because the
    /// button was pressed twice, and so somebody's copies still on their way
    /// count against their limit before they arrive rather than after.
    going: Vec<(Dbref, Dbref, String)>,
}

impl Downloads {
    pub fn new(downloader: Downloader, keep: Keep, pending_limit: usize) -> Self {
        Downloads {
            downloader,
            keep,
            pending_limit,
            going: Vec::new(),
        }
    }
}

impl Hub {
    /// Let people ask for copies, through this.
    pub fn attach_downloader(&mut self, downloads: Downloads) {
        self.downloads = Some(downloads);
    }

    /// Whether the page should offer a copy at all.
    pub(super) fn downloads_enabled(&self) -> bool {
        self.downloads
            .as_ref()
            .is_some_and(|d| d.downloader.configured())
    }

    /// Ask for a copy of a YouTube video, for a player.
    ///
    /// Called where a command's wishes are read out: `@download` has checked
    /// what a command can see, and this checks the rest — whether there is a
    /// program to ask, whether the same video is already on its way, and how
    /// many of this person's sounds are waiting — then gives the one answer.
    pub(super) fn want_download(&mut self, who: Dbref, player: Dbref, video: String) {
        let name = self.name_of(player);
        let moderator = perm::may_moderate(&self.world, who);
        let waiting = crate::net::pictures::pending_sounds_for(&self.world, who);
        // The player's own choice, or the server's. Decided now rather than
        // when it arrives, so what was promised is what comes.
        let server = self.downloads.as_ref().map_or(Keep::Audio, |d| d.keep);
        let keep = music::keeps(&self.world, player, server);

        let (state, said) = match self.downloads.as_mut().filter(|d| d.downloader.configured()) {
            None => (
                "refused",
                "Nobody has told this server how to download from YouTube.".to_string(),
            ),
            Some(downloads)
                if downloads
                    .going
                    .iter()
                    .any(|(_, into, v)| *into == player && *v == video) =>
            {
                // Still going, which is what the window should go on saying.
                ("going", format!("A copy of that is already on its way into {name}."))
            }
            Some(downloads)
                if !moderator
                    && waiting + downloads.going.iter().filter(|(by, ..)| *by == who).count()
                        >= downloads.pending_limit =>
            {
                let coming = downloads.going.iter().filter(|(by, ..)| *by == who).count();
                let allowed = downloads.pending_limit;
                let have = waiting + coming;
                (
                    "refused",
                    format!(
                        "You already have {have} sound{} waiting to be approved{}, and \
                         {allowed} at a time is the limit. Once one of them is approved \
                         or removed you can ask for another.",
                        if have == 1 { "" } else { "s" },
                        if coming > 0 { " or on the way" } else { "" },
                    ),
                )
            }
            Some(downloads) => {
                let request = Request {
                    who,
                    player,
                    video: video.clone(),
                    keep,
                };
                if downloads.downloader.send(request) {
                    downloads.going.push((who, player, video.clone()));
                    let what = match keep {
                        Keep::Audio => "the sound of that video",
                        Keep::Video => "that video",
                    };
                    (
                        "going",
                        format!(
                            "Getting {what} from YouTube for {name}. This can take a minute or two."
                        ),
                    )
                } else {
                    // Bounded on purpose, like the captioner: being told now is
                    // kinder than joining the end of a queue an hour long.
                    (
                        "refused",
                        "Too many copies are waiting to be made. Try again in a few minutes."
                            .to_string(),
                    )
                }
            }
        };
        self.tell_download(who, player, &video, state, &said);
    }

    /// Say how a copy is going: in words, and to the player's window.
    ///
    /// Both, because whoever pressed the button is looking at the window and
    /// not at the text — on a phone the text is another tab — and somebody at
    /// a terminal has only the words. Every connection they have, since the
    /// window may be open on more than one.
    fn tell_download(&mut self, who: Dbref, player: Dbref, video: &str, state: &str, said: &str) {
        self.send_text(who, said);
        let event = serde_json::json!({
            "type": "download",
            "dbref": player.as_i64(),
            "video": video,
            "state": state,
            "text": said,
        });
        for session in self.presence.sessions_for(who).to_vec() {
            if self.browsers.contains(&session.id) {
                self.send_event(session.id, event.clone());
            }
        }
    }

    /// Take in whatever copies have come back since the last tick.
    pub(super) fn take_downloads(&mut self) {
        let Some(downloads) = self.downloads.as_mut() else {
            return;
        };
        let answers = downloads.downloader.drain();
        for answer in &answers {
            if let Some(at) = downloads.going.iter().position(|(by, into, video)| {
                *by == answer.who && *into == answer.player && *video == answer.video
            }) {
                downloads.going.remove(at);
            }
        }
        for answer in answers {
            self.take_download(answer);
        }
    }

    /// Keep one copy, or say why not.
    fn take_download(&mut self, answer: Answer) {
        let Answer {
            who,
            player,
            video,
            keep,
            result,
        } = answer;
        if !self.world.exists(who) {
            return;
        }
        let name = self.name_of(player);
        let copy = match result {
            Ok(copy) => copy,
            Err(why) => {
                let said = format!("The copy for {name} did not work. {why}");
                self.tell_download(who, player, &video, "failed", &said);
                return;
            }
        };
        if let Err(why) = self.may_still_keep(who, player, &video, &name) {
            let said = format!("{why} The copy of \"{}\" was thrown away.", copy.title);
            self.tell_download(who, player, &video, "failed", &said);
            return;
        }

        let was = self.playing_src(player);
        self.world.set_actor(who);
        let title = copy.title.clone();
        let track = match crate::net::pictures::keep_named(
            &mut self.world,
            player,
            who,
            copy.title,
            copy.content_type,
            copy.bytes,
        ) {
            Ok(track) => track,
            Err(why) => {
                let said = format!("The copy for {name} could not be kept: {why}");
                self.tell_download(who, player, &video, "failed", &said);
                return;
            }
        };
        // Which video it is a copy of, so nobody fetches it into here again
        // and the page knows to stop offering.
        let _ = self.world.set_attr_internal(track, "_SND_FROM", &video);
        let waiting = self.world.attr_value(track, "_SND_STATE") == Some("pending");
        self.refresh_player(player, was);
        self.push_views();
        let what = match keep {
            Keep::Audio => format!("The sound of \"{title}\""),
            Keep::Video => format!("\"{title}\""),
        };
        let said = format!(
            "{what} is in {name}, {}.",
            if waiting { "waiting to be approved" } else { "ready to play" }
        );
        self.tell_download(who, player, &video, "kept", &said);
    }

    /// The questions `@download` asked, asked again of the world as it is now.
    fn may_still_keep(&self, who: Dbref, player: Dbref, video: &str, name: &str) -> Result<(), String> {
        if !self.world.exists(player)
            || !music::is_player(&self.world, player)
            || music::is_queue(&self.world, player)
        {
            return Err(format!("{name} is not a media player any more."));
        }
        if !perm::may_run(&self.world, who, "@upload") {
            return Err("You are not allowed to upload any more.".to_string());
        }
        if !perm::can(&self.world, who, player, perm::Access::Write) {
            return Err(format!("You do not control {name} any more."));
        }
        if music::holds_copy_of(&self.world, player, video) {
            return Err(format!("{name} already has a copy of it."));
        }
        if !perm::may_moderate(&self.world, who)
            && let Some(downloads) = self.downloads.as_ref()
        {
            let waiting = crate::net::pictures::pending_sounds_for(&self.world, who);
            if waiting >= downloads.pending_limit {
                return Err(format!(
                    "You have {waiting} sound{} waiting to be approved already.",
                    if waiting == 1 { "" } else { "s" }
                ));
            }
        }
        Ok(())
    }

    /// Whether somebody may put tracks into a player: drop a file on it, or
    /// ask for a copy of something.
    ///
    /// What the page needs to know before it offers to, and only the page of
    /// the person asking — which is why it is never part of the `sound` event
    /// everybody in the room shares.
    pub(super) fn may_add_tracks(&self, who: Dbref, player: Dbref) -> bool {
        music::is_player(&self.world, player)
            && !music::is_queue(&self.world, player)
            && perm::may_run(&self.world, who, "@upload")
            && perm::may_run(&self.world, who, "@download")
            && perm::can(&self.world, who, player, perm::Access::Write)
    }

    fn name_of(&self, id: Dbref) -> String {
        self.world
            .get(id)
            .map_or_else(|| "that media player".to_string(), |o| o.name.clone())
    }
}
