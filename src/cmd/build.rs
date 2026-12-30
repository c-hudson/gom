//! Building: making rooms, things and ways between them.
//!
//! Every command here first asks whether the actor controls what they are
//! about to change. That check is [`super::controls`], which phase 5 replaces
//! with the full profile system — the commands themselves will not change,
//! because they already ask the question in exactly one place.

use super::{Command, Ctx, CmdError, CmdResult, controls, fail, look, may_destroy};
use crate::db::attr;
use crate::db::grid::{self, Direction};
use crate::db::object::{Dbref, ObjType, canon_attr_name};
use crate::db::world::World;
use crate::net::music;

pub static COMMANDS: &[Command] = &[
    Command {
        name: "@dig",
        aliases: &[],
        help: "@dig <name>=<direction> — make a new room that way, linked both ways.",
        handler: cmd_dig,
    },
    Command {
        name: "@open",
        aliases: &[],
        help: "@open <direction>=<room> — open a way to a room that already exists.",
        handler: cmd_open,
    },
    Command {
        name: "@create",
        aliases: &[],
        help: "@create <name> — make a thing and put it in your hands.",
        handler: cmd_create,
    },
    Command {
        name: "@name",
        aliases: &[],
        help: "@name <object>=<name>[;alias;alias] — rename something.",
        handler: cmd_name,
    },
    Command {
        name: "@describe",
        aliases: &["@desc"],
        help: "@describe <object>=<text> — set what is seen when it is looked at.",
        handler: cmd_describe,
    },
    Command {
        name: "@destroy",
        aliases: &[],
        help: "@destroy <object> — destroy something you own.",
        handler: cmd_destroy,
    },
    Command {
        name: "@link",
        aliases: &[],
        help: "@link <object>=<room> — point an exit somewhere, or set a home.",
        handler: cmd_link,
    },
    Command {
        name: "@set",
        aliases: &[],
        help: "@set <object>=<flag> or <object>/<attribute>=<value>. \
               Prefix a flag with ! to clear it.",
        handler: cmd_set,
    },
    Command {
        name: "@setattr",
        aliases: &[],
        help: "&<attribute> <object>=<value> — set an attribute.",
        handler: cmd_setattr,
    },
    Command {
        name: "@caption",
        aliases: &[],
        help: "@caption <object> — have its picture looked at and described. \
               @caption <object>=accept to keep it, =discard to throw it away.",
        handler: cmd_caption,
    },
    Command {
        name: "@download",
        aliases: &[],
        help: "@download <media player>=<YouTube link> — put a copy of a YouTube \
               video into a media player, for the ones YouTube will only play on \
               its own site.",
        handler: cmd_download,
    },
    Command {
        name: "@picture",
        aliases: &["@pic"],
        help: "@picture <object>=<image> — make it a picture object. \
               @picture <object>= to stop being one.",
        handler: cmd_picture,
    },
    Command {
        name: "@iconsize",
        aliases: &[],
        help: "@iconsize <object>=<pixels> — how large its icon is drawn.",
        handler: cmd_iconsize,
    },
    Command {
        name: "inventory",
        aliases: &["i", "inv"],
        help: "inventory — list what you are carrying.",
        handler: cmd_inventory,
    },
];

/// Split `left=right`.
fn split_eq(args: &str) -> Option<(&str, &str)> {
    let (left, right) = args.split_once('=')?;
    Some((left.trim(), right.trim()))
}

/// Find something the actor can see, and check they control it.
fn target(ctx: &Ctx<'_>, name: &str) -> Result<Dbref, CmdError> {
    let found = look::resolve(ctx.world, ctx.actor, name)
        .ok_or_else(|| fail(format!("You see no \"{name}\" here.")))?;
    if !controls(ctx.world, ctx.actor, found) {
        let what = ctx.world.expect(found)?.name.clone();
        return Err(fail(format!("You do not control {what}.")));
    }
    Ok(found)
}

/// A room named anywhere in the world, for linking. Accepts `#7` or a name.
fn find_room(ctx: &Ctx<'_>, name: &str) -> Result<Dbref, CmdError> {
    if let Some(found) = look::resolve(ctx.world, ctx.actor, name)
        && ctx.world.is_type(found, ObjType::Room)
    {
        return Ok(found);
    }
    let by_name = ctx
        .world
        .iter()
        .find(|o| o.otype == ObjType::Room && o.matches_name(name))
        .map(|o| o.id);
    by_name.ok_or_else(|| fail(format!("There is no room called \"{name}\".")))
}

/// Split `Name;alias;alias` into its parts.
///
/// The first segment is the name even when it is empty, so `=;alias` is a
/// missing name rather than a silent promotion of the first alias into it.
fn split_names(spec: &str) -> (String, Vec<String>) {
    let mut parts = spec.split(';');
    let name = parts.next().unwrap_or_default().trim().to_string();
    let aliases = parts
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    (name, aliases)
}

fn cmd_dig(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (name, dir_text) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@dig <name>=<direction>"))?;
    if name.is_empty() {
        return Err(CmdError::NeedsArgument("@dig <name>=<direction>"));
    }
    let dir = Direction::parse(dir_text)
        .ok_or_else(|| fail(format!("\"{dir_text}\" is not a direction.")))?;

    let here = ctx.location();
    if !controls(ctx.world, ctx.actor, here) {
        return Err(fail("You cannot dig from here."));
    }

    let room = grid::dig(ctx.world, here, dir, name, ctx.actor)?;
    ctx.reply(format!(
        "{name} created as {room}, {dir} of here. The way back is {}.",
        dir.opposite()
    ));
    Ok(())
}

fn cmd_open(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (dir_text, room_name) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@open <direction>=<room>"))?;
    let dir = Direction::parse(dir_text)
        .ok_or_else(|| fail(format!("\"{dir_text}\" is not a direction.")))?;
    let destination = find_room(ctx, room_name)?;

    let here = ctx.location();
    if !controls(ctx.world, ctx.actor, here) {
        return Err(fail("You cannot open a way out of here."));
    }

    let exit = grid::open_exit(ctx.world, here, destination, dir, ctx.actor)?;
    let to = ctx.world.expect(destination)?.name.clone();
    ctx.reply(format!("Opened {exit} leading {dir} to {to}."));
    Ok(())
}

fn cmd_create(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (name, aliases) = split_names(args);
    if name.is_empty() {
        return Err(CmdError::NeedsArgument("@create <name>"));
    }
    let thing = ctx.world.create(ObjType::Thing, &name, ctx.actor)?;
    if !aliases.is_empty() {
        ctx.world.set_aliases(thing, aliases)?;
    }
    let home = ctx.location();
    ctx.world.set_home(thing, home)?;
    ctx.world.move_to(thing, ctx.actor)?;
    ctx.reply(format!("{name} created as {thing}."));
    Ok(())
}

fn cmd_name(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (what, spec) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@name <object>=<name>[;alias]"))?;
    let id = target(ctx, what)?;
    let (name, aliases) = split_names(spec);
    let said = rename(ctx.world, ctx.actor, id, &name, aliases).map_err(fail)?;
    ctx.reply(said);
    Ok(())
}

/// Rename something, and say what it is called now.
///
/// From a name and a list of aliases rather than from `@name`'s text, so that
/// the two ways of asking — typing the command, and the box in a window — are
/// the same piece of code. The page used to build the line itself, which meant
/// knowing that the two are separated by semicolons, that omitting the aliases
/// clears them, and therefore that a name may not contain one. None of that is
/// a fact about a name; all of it is a fact about a command.
pub fn rename(
    world: &mut World,
    actor: Dbref,
    id: Dbref,
    name: &str,
    aliases: Vec<String>,
) -> Result<String, String> {
    if !controls(world, actor, id) {
        let what = world.get(id).map_or_else(|| id.to_string(), |o| o.name.clone());
        return Err(format!("You do not control {what}."));
    }
    let name = name.trim();
    if name.is_empty() {
        return Err("Everything needs a name.".to_string());
    }

    // An exit is renamed through the grid, which silently restores the cardinal
    // aliases it must answer to. Renaming it here directly could strand it.
    if world.is_type(id, ObjType::Exit) && grid::direction_of(world, id).is_some() {
        grid::rename_exit(world, id, name, aliases).map_err(|e| e.to_string())?;
        let restored = world
            .get(id)
            .map(|o| o.aliases.join(";"))
            .unwrap_or_default();
        return Ok(format!("Renamed to {name} ({restored})."));
    }

    world.set_name(id, name).map_err(|e| e.to_string())?;
    world.set_aliases(id, aliases).map_err(|e| e.to_string())?;
    Ok(format!("Renamed to {name}."))
}

fn cmd_describe(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (what, text) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@describe <object>=<text>"))?;
    let id = target(ctx, what)?;
    ctx.world.set_attr(id, "DESC", text, ctx.actor)?;
    ctx.reply("Described.");
    Ok(())
}

fn cmd_destroy(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("@destroy <object>"));
    }
    // Which one, and only if there is no doubt about it.
    //
    // `resolve` settles a tie by taking the first thing it comes across, and
    // in the same room with the same name that is the order they were created
    // in — which is not something anybody typing a name knows or should have
    // to. For looking, guessing costs a second look. For this, it costs the
    // wrong object, permanently. So it is refused, and the way past it is the
    // number, which can only mean one thing.
    let found = look::candidates(ctx.world, ctx.actor, what);
    let [id] = found[..] else {
        if found.is_empty() {
            return Err(fail(format!("You see no \"{what}\" here.")));
        }
        // Named, so the number is to hand rather than something to go and
        // look up. Capped because this is one line at a terminal and a script
        // can make a hundred of anything; past a few, the count is the useful
        // part and `@find` is the tool for the rest.
        const NAMED: usize = 6;
        let mut each: Vec<String> = found
            .iter()
            .take(NAMED)
            .filter_map(|id| ctx.world.get(*id))
            .map(|o| o.dbref_name())
            .collect();
        if found.len() > NAMED {
            each.push(format!("and {} more", found.len() - NAMED));
        }
        return Err(fail(format!(
            "There is more than one \"{what}\" here: {}. \
             Destroy it by number, so there is no doubt which.",
            each.join(", ")
        )));
    };
    let name = ctx.world.expect(id)?.name.clone();
    if !may_destroy(ctx.world, ctx.actor, id) {
        return Err(fail(format!("You are not allowed to destroy {name}.")));
    }

    // Destroying a room turns everyone in it out; they should be told why.
    if ctx.world.is_type(id, ObjType::Room) {
        let actor = ctx.actor;
        ctx.out.to_room(
            ctx.world,
            id,
            &[actor],
            format!("{name} crumbles away, and you are sent home."),
        );
    }

    ctx.world.destroy(id)?;
    ctx.reply(format!("{name} destroyed."));
    Ok(())
}

fn cmd_link(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (what, where_) = split_eq(args).ok_or(CmdError::NeedsArgument("@link <object>=<room>"))?;
    let id = target(ctx, what)?;
    let room = find_room(ctx, where_)?;
    let room_name = ctx.world.expect(room)?.name.clone();

    if ctx.world.is_type(id, ObjType::Exit) {
        ctx.world.set_destination(id, room)?;
        ctx.reply(format!("Linked to {room_name}."));
        return Ok(());
    }

    // Setting a home needs the room to be willing: your own, or one marked
    // ABODE. Anything else and you could squat in someone's private study.
    let welcome = ctx.world.expect(room)?.has_flag("ABODE")
        || controls(ctx.world, ctx.actor, room);
    if !welcome {
        return Err(fail(format!("{room_name} is not somewhere you can live.")));
    }
    ctx.world.set_home(id, room)?;
    ctx.reply(format!("Home set to {room_name}."));
    Ok(())
}

fn cmd_set(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (left, value) = split_eq(args).ok_or(CmdError::NeedsArgument(
        "@set <object>=<flag>, or @set <object>/<attribute>=<value>",
    ))?;

    // `@set thing/attr=value` sets an attribute; `@set thing=FLAG` sets a flag.
    if let Some((what, attribute)) = left.split_once('/') {
        let id = target(ctx, what.trim())?;
        return set_attribute(ctx, id, attribute.trim(), value);
    }

    let id = target(ctx, left)?;
    let (clearing, flag) = match value.strip_prefix('!') {
        Some(rest) => (true, rest.trim()),
        None => (false, value),
    };

    let mut flags = ctx.world.expect(id)?.flags;
    let result = if clearing {
        flags.clear(flag)
    } else {
        flags.set(flag)
    };
    result.map_err(|_| fail(format!("There is no flag called \"{flag}\".")))?;
    ctx.world.set_flags(id, flags)?;
    ctx.reply(if clearing { "Cleared." } else { "Set." });
    Ok(())
}

fn cmd_setattr(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    // Reached as `&<attribute> <object>=<value>`; the dispatcher hands the rest
    // of the line over intact.
    let (attribute, rest) = args
        .trim()
        .split_once(char::is_whitespace)
        .ok_or(CmdError::NeedsArgument("&<attribute> <object>=<value>"))?;
    let (what, value) =
        split_eq(rest).ok_or(CmdError::NeedsArgument("&<attribute> <object>=<value>"))?;
    let id = target(ctx, what)?;
    set_attribute(ctx, id, attribute, value)
}

fn set_attribute(ctx: &mut Ctx<'_>, id: Dbref, attribute: &str, value: &str) -> CmdResult {
    let canon = canon_attr_name(attribute);
    if canon.is_empty() {
        return Err(fail("Which attribute?"));
    }

    // An empty value clears, which for a registered attribute means putting it
    // back to its default rather than making it vanish.
    if value.is_empty() {
        ctx.world.clear_attr(id, &canon)?;
        ctx.reply(format!("{canon} cleared."));
        return Ok(());
    }

    ctx.world.set_attr(id, &canon, value, ctx.actor)?;
    ctx.reply(format!("{canon} set."));
    Ok(())
}

/// Make something a picture object, or stop it being one.
///
/// Both halves of what that means — the image and the flag — in one command,
/// so nobody has to know it takes two attributes to say one thing.
/// Have a picture looked at, or decide what to do with what was said.
///
/// Its own command rather than a form of `@picture`, whose right-hand side is
/// already the image: `@picture lamp=accept` would have to guess whether that
/// named a picture or answered a question about one.
///
/// A caption is a draft. It sits in `_CAPTION`, where only the server can write
/// it and only somebody who controls the object is shown it, until that person
/// says `accept` — at which point it becomes a description like any other,
/// written through the ordinary attribute path as them. A right-click should
/// not be able to overwrite prose somebody typed.
fn cmd_caption(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (what, verb) = match split_eq(args) {
        Some((what, verb)) => (what, verb.trim().to_lowercase()),
        None if !args.trim().is_empty() => (args.trim(), String::new()),
        None => return Err(CmdError::NeedsArgument("@caption <object>")),
    };
    // `target` resolves and checks control in one call, which is what every
    // other command that changes an object uses — including `=discard`, since
    // throwing away somebody else's draft is still touching their object.
    let id = target(ctx, what)?;
    let name = ctx.world.expect(id)?.name.clone();
    let draft = ctx.world.attr_value(id, "_CAPTION").unwrap_or_default().to_string();

    match verb.as_str() {
        "accept" => {
            if draft.is_empty() {
                return Err(fail(format!("There is no description waiting for {name}.")));
            }
            // Through `set_attr` as the actor, so the registry validates it and
            // the change is theirs — exactly as if they had typed it.
            let actor = ctx.actor;
            ctx.world.set_attr(id, "DESC", draft, actor)?;
            ctx.world.set_attr_internal(id, "_CAPTION", "")?;
            ctx.reply(format!("{name} is described by it now."));
            Ok(())
        }
        "discard" => {
            if draft.is_empty() {
                return Err(fail(format!("There is no description waiting for {name}.")));
            }
            ctx.world.set_attr_internal(id, "_CAPTION", "")?;
            ctx.reply(format!("Thrown away. {name} is as it was."));
            Ok(())
        }
        "" => {
            // Showing what is already there rather than writing over it. Asking
            // twice is something people do when the first answer is slow, and
            // spending another minute of the machine on it would be the wrong
            // answer to that.
            if !draft.is_empty() {
                ctx.reply(format!("Waiting to be accepted for {name}:"));
                for line in draft.lines() {
                    ctx.reply(format!("  {line}"));
                }
                ctx.reply("@caption <object>=accept to keep it, =discard to throw it away.");
                return Ok(());
            }
            let subject = picture_of(ctx, id)?;
            // Said the way it is actually happening. "Looking at" a recording
            // is the sort of small wrongness that makes somebody wonder
            // whether the right thing is running at all — and here it would
            // have been a fair question, since two different programs do these
            // two jobs.
            let doing = match subject {
                crate::caption::Subject::Sound(_) => "Listening to",
                _ => "Looking at",
            };
            ctx.caption_wanted = Some((id, subject, name.clone()));
            ctx.reply(format!("{doing} {name}. This can take a minute."));
            Ok(())
        }
        other => Err(fail(format!(
            "\"{other}\" is not something to do with a description. There is \
             accept, and discard."
        ))),
    }
}

/// Ask for a copy of a YouTube video to be put into a media player.
///
/// For the videos whose owners have told YouTube to play them nowhere but on
/// its own site, which the player's embed can only refuse. The copy becomes a
/// track like any file somebody dropped in: theirs, waiting for approval, and
/// held to the same rules — so this asks what an upload asks, in the same
/// order.
///
/// Only what can be seen from here is checked here. Whether downloading is
/// turned on at all, how many of the actor's sounds are already waiting, and
/// whether the same video is already on its way belong to the hub, which
/// gives the one answer.
fn cmd_download(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let Some((what, link)) = split_eq(args).filter(|(what, link)| !what.is_empty() && !link.is_empty())
    else {
        return Err(CmdError::NeedsArgument("@download <media player>=<YouTube link>"));
    };
    // A copy is an upload by another road.
    if !crate::perm::may_run(ctx.world, ctx.actor, "@upload") {
        return Err(fail("You are not allowed to upload."));
    }
    let player = target(ctx, what)?;
    let name = ctx.world.expect(player)?.name.clone();
    // The approval queue is a player too, and the one thing nobody adds to.
    if !music::is_player(ctx.world, player) || music::is_queue(ctx.world, player) {
        return Err(fail(format!("{name} is not a media player.")));
    }
    let Some(video) = music::youtube_video(link) else {
        return Err(fail("That is not a YouTube video."));
    };
    if music::holds_copy_of(ctx.world, player, &video) {
        return Err(fail(format!("There is already a copy of that in {name}.")));
    }
    ctx.download_wanted = Some((player, video));
    Ok(())
}

/// What there is on an object to describe, or why there is nothing.
///
/// Every kind counts: a picture somebody uploaded, one the server itself holds
/// — a room given one of the built-in scenes when it was dug has a picture in
/// every sense that matters here, and refusing to look at it was a rule about
/// where the bytes happened to be kept rather than about whether there were
/// any — and a sound, which a different program listens to. What is still
/// refused is a file on somebody else's machine, which this server cannot open
/// and so cannot hand over.
fn picture_of(ctx: &Ctx<'_>, id: Dbref) -> Result<crate::caption::Subject, CmdError> {
    let name = ctx.world.expect(id)?.name.clone();
    crate::caption::subject_of(ctx.world, id).ok_or_else(|| {
        fail(format!(
            "{name} has nothing this server can describe. Drop a picture or a \
             sound on it first."
        ))
    })
}

fn cmd_picture(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (what, image) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@picture <object>=<image>"))?;
    let id = target(ctx, what)?;
    let name = ctx.world.expect(id)?.name.clone();

    let mut flags = ctx.world.expect(id)?.flags;
    if image.is_empty() {
        ctx.world.clear_attr(id, "PICTURE")?;
        flags.clear("PICTURE").map_err(|e| fail(e.to_string()))?;
        ctx.world.set_flags(id, flags)?;
        ctx.reply(format!("{name} is no longer a picture."));
        return Ok(());
    }

    let actor = ctx.actor;
    ctx.world.set_attr(id, "PICTURE", image, actor)?;
    flags.set("PICTURE").map_err(|e| fail(e.to_string()))?;
    ctx.world.set_flags(id, flags)?;
    ctx.reply(format!(
        "{name} now shows {image}. Its icon will be that picture, \
         scaled down; @iconsize {name}=<pixels> to change how large."
    ));
    Ok(())
}

fn cmd_iconsize(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (what, size) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@iconsize <object>=<pixels>"))?;
    let id = target(ctx, what)?;
    // Validated by the attribute registry, which already knows the bounds a
    // desktop can show.
    set_attribute(ctx, id, "ICON_SIZE", size)
}

fn cmd_inventory(ctx: &mut Ctx<'_>, _: &str) -> CmdResult {
    let carried: Vec<String> = ctx
        .world
        .expect(ctx.actor)?
        .contents
        .iter()
        .filter_map(|c| ctx.world.get(*c))
        .map(|c| c.name.clone())
        .collect();

    if carried.is_empty() {
        ctx.reply("You are carrying nothing.");
        return Ok(());
    }
    ctx.reply("You are carrying:");
    for line in carried {
        ctx.reply(line);
    }
    Ok(())
}

/// Attributes a builder may usefully be shown for an object, in the order the
/// settings window will offer them. Consumed by step 7.8.
#[allow(dead_code)]
pub fn settable(world: &crate::db::world::World, id: Dbref) -> Vec<&'static attr::AttrSpec> {
    world
        .get(id)
        .map(|o| attr::settable_specs_for(o.otype).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Output, dispatch};
    use crate::db::bootstrap::bootstrap;
    use crate::db::world::World;
    use crate::session::Presence;

    fn scene() -> (World, Presence, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut w, alice, &["builder".into()]).unwrap();
        w.set_home(alice, Dbref::LIMBO).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        // Alice owns the room she is standing in, so she may build in it.
        w.set_owner(Dbref::LIMBO, alice).unwrap();
        let mut p = Presence::new();
        p.connect(alice, "10.0.0.1");
        (w, p, alice)
    }

    /// A thing of Alice's with a picture stored on it.
    fn with_a_picture(w: &mut World, alice: Dbref) -> Dbref {
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        let hash = crate::db::blob::BlobHash::of(b"pretend this is a photograph");
        w.set_attr_internal(lamp, "_PIC_FULL", hash.as_str()).unwrap();
        w.set_attr_internal(lamp, "_PIC_TYPE", "image/png").unwrap();
        lamp
    }

    #[test]
    fn asking_for_a_description_says_it_is_being_looked_at() {
        // The command records the wish and answers at once; the looking is
        // somebody else's job and takes as long as it takes.
        let (mut w, p, alice) = scene();
        let lamp = with_a_picture(&mut w, alice);
        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@caption #{}", lamp.as_i64()));
        assert!(
            ctx.caption_wanted.is_some(),
            "nothing was asked for, so nothing will ever be looked at"
        );
        assert_eq!(ctx.caption_wanted.as_ref().unwrap().0, lamp);
    }

    #[test]
    fn a_copy_is_asked_for_only_into_a_media_player_somebody_controls() {
        let (mut w, p, alice) = scene();
        let jukebox = w.create(ObjType::Thing, "Jukebox", alice).unwrap();
        w.move_to(jukebox, Dbref::LIMBO).unwrap();
        w.set_attr(jukebox, "VIEW", "media", alice).unwrap();
        let lamp = with_a_picture(&mut w, alice);
        let radio = w.create(ObjType::Thing, "Radio", Dbref::GOD).unwrap();
        w.move_to(radio, Dbref::LIMBO).unwrap();
        w.set_attr(radio, "VIEW", "media", Dbref::GOD).unwrap();
        // The link the owner pasted, playlist and all.
        let link = "https://www.youtube.com/watch?v=GWOIDN-akrY&list=RDGWOIDN-akrY&start_radio=1";

        for (line, refusal) in [
            ("@download".to_string(), "@download <media player>=<YouTube link>"),
            (format!("@download #{}=", jukebox.as_i64()), "@download <media player>=<YouTube link>"),
            (format!("@download #{}={link}", lamp.as_i64()), "Lamp is not a media player."),
            (format!("@download #{}={link}", radio.as_i64()), "You do not control Radio."),
            (
                format!("@download #{}=https://vimeo.com/76979871", jukebox.as_i64()),
                "That is not a YouTube video.",
            ),
        ] {
            let mut ctx = Ctx::new(&mut w, &p, alice);
            dispatch(&mut ctx, crate::cmd::commands(), &line);
            assert!(ctx.download_wanted.is_none(), "{line} was asked for");
            let said = ctx.out.lines_for(alice).join("\n");
            assert!(said.contains(refusal), "{line}: {said}");
        }

        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@download Jukebox={link}"));
        assert_eq!(ctx.download_wanted, Some((jukebox, "GWOIDN-akrY".to_string())));
        // Nothing said yet: the world answers, once it has checked what only
        // it can see.
        assert!(ctx.out.lines_for(alice).is_empty(), "{:?}", ctx.out.lines_for(alice));

        // A copy already in it, waiting or not, is a copy.
        let track = w.create(ObjType::Thing, "Lola Montez", alice).unwrap();
        w.move_to(track, jukebox).unwrap();
        w.set_attr_internal(track, "_SND_STATE", "pending").unwrap();
        w.set_attr_internal(track, "_SND_FROM", "GWOIDN-akrY").unwrap();
        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@download Jukebox={link}"));
        assert!(ctx.download_wanted.is_none());
        assert!(
            ctx.out.lines_for(alice).join("\n").contains("There is already a copy of that in Jukebox."),
            "{:?}",
            ctx.out.lines_for(alice)
        );

        // And the approval queue is the one player nobody adds to, God included.
        let queue = w
            .iter()
            .find(|o| o.attr_value("_TOOL").unwrap_or_default() == "sound-approval")
            .map(|o| (o.id, o.name.clone()))
            .unwrap();
        let mut ctx = Ctx::new(&mut w, &p, Dbref::GOD);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@download #{}={link}", queue.0.as_i64()));
        assert!(ctx.download_wanted.is_none());
        assert!(
            ctx.out.lines_for(Dbref::GOD).join("\n").contains(&format!("{} is not a media player.", queue.1)),
            "{:?}",
            ctx.out.lines_for(Dbref::GOD)
        );
    }

    #[test]
    fn a_link_pasted_out_of_a_terminal_can_be_copied() {
        let (mut w, p, alice) = scene();
        let jukebox = w.create(ObjType::Thing, "Jukebox", alice).unwrap();
        w.move_to(jukebox, Dbref::LIMBO).unwrap();
        w.set_attr(jukebox, "VIEW", "media", alice).unwrap();
        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(
            &mut ctx,
            crate::cmd::commands(),
            r"@download Jukebox=https://www.youtube.com/watch\?v=GWOIDN-akrY\&list=RDGWOIDN-akrY",
        );
        assert_eq!(
            ctx.download_wanted,
            Some((jukebox, "GWOIDN-akrY".to_string())),
            "{:?}",
            ctx.out.lines_for(alice)
        );
    }

    #[test]
    fn a_room_wearing_one_of_the_servers_own_scenes_can_be_described() {
        // Every room dug without a picture is given one of the built-in scenes,
        // which is a file on this disk. Refusing to look at it was a rule about
        // where the bytes were kept rather than about whether there were any,
        // and it meant most of the rooms in most worlds could not be described.
        let (mut w, p, alice) = scene();
        let library = w.create(ObjType::Room, "Library", alice).unwrap();
        w.set_attr_internal(library, "BACKGROUND", "/assets/backgrounds/library.jpg")
            .unwrap();
        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@caption #{}", library.as_i64()));
        assert_eq!(
            ctx.caption_wanted.as_ref().map(|(about, subject, _)| (*about, subject.clone())),
            Some((
                library,
                crate::caption::Subject::Shipped("/assets/backgrounds/library.jpg".to_string())
            )),
            "a room with a scene on its wall was not sent off to be looked at"
        );
    }

    #[test]
    fn a_sound_is_described_by_the_program_that_listens_to_one() {
        // A different model and different arguments — `--image` means nothing
        // to something reading audio — so which program runs is a property of
        // what is being described rather than a flag beside it.
        let (mut w, p, alice) = scene();
        let jukebox = w.create(ObjType::Thing, "Jukebox", alice).unwrap();
        w.move_to(jukebox, Dbref::LIMBO).unwrap();
        let hash = crate::db::blob::BlobHash::of(b"a song");
        w.set_attr_internal(jukebox, "_SND_FULL", hash.as_str()).unwrap();

        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@caption #{}", jukebox.as_i64()));
        assert_eq!(
            ctx.caption_wanted.as_ref().map(|(_, subject, _)| subject.clone()),
            Some(crate::caption::Subject::Sound(hash)),
            "a jukebox was not sent off to be listened to"
        );
    }

    #[test]
    fn a_picture_wins_over_a_sound_on_the_same_thing() {
        // An object wearing both is a thing you can see, and what a
        // description of it says is usually what it looks like.
        let (mut w, p, alice) = scene();
        let lamp = with_a_picture(&mut w, alice);
        w.set_attr_internal(lamp, "_SND_FULL", crate::db::blob::BlobHash::of(b"a hum").as_str())
            .unwrap();
        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@caption #{}", lamp.as_i64()));
        assert!(
            matches!(
                ctx.caption_wanted.as_ref().map(|(_, s, _)| s),
                Some(crate::caption::Subject::Uploaded(_))
            ),
            "the humming was described instead of the lamp"
        );
    }

    #[test]
    fn a_picture_on_somebody_elses_machine_is_refused() {
        // An address is not bytes. Handing one to a program that expects a file
        // would fail a minute later, so it is refused at the asking.
        let (mut w, p, alice) = scene();
        let sign = w.create(ObjType::Thing, "Sign", alice).unwrap();
        w.move_to(sign, Dbref::LIMBO).unwrap();
        w.set_attr(sign, "PICTURE", "https://example.com/sign.jpg", alice).unwrap();
        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@caption #{}", sign.as_i64()));
        assert!(ctx.caption_wanted.is_none(), "an address was sent off to be looked at");
    }

    #[test]
    fn an_object_with_no_picture_is_told_so_rather_than_queued() {
        // Otherwise a minute of somebody's machine is spent finding out.
        let (mut w, p, alice) = scene();
        let rock = w.create(ObjType::Thing, "Rock", alice).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@caption #{}", rock.as_i64()));
        assert!(ctx.caption_wanted.is_none(), "a rock was sent off to be described");
        let said = ctx.out.deliveries().iter().map(|d| d.text.as_str()).collect::<Vec<_>>().join(" ");
        assert!(said.contains("nothing this server can describe"), "{said}");
    }

    #[test]
    fn somebody_elses_picture_is_not_theirs_to_have_described() {
        // Looking at a picture costs real seconds of one machine, so it is not
        // something a passer-by sets off on a stranger's lamp.
        let (mut w, p, alice) = scene();
        let lamp = with_a_picture(&mut w, alice);
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut w, bob, &["player".into()]).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();

        let mut ctx = Ctx::new(&mut w, &p, bob);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@caption #{}", lamp.as_i64()));
        assert!(ctx.caption_wanted.is_none(), "Bob had Alice's lamp described");
    }

    #[test]
    fn a_description_is_accepted_into_the_one_that_shows() {
        let (mut w, p, alice) = scene();
        let lamp = with_a_picture(&mut w, alice);
        w.set_attr_internal(lamp, "_CAPTION", "A dented brass lamp.").unwrap();

        let said = said(&mut w, &p, alice, &format!("@caption #{}=accept", lamp.as_i64()));
        assert!(said.contains("described by it now"), "{said}");
        assert_eq!(w.attr_value(lamp, "DESC"), Some("A dented brass lamp."));
        // And the draft is gone, or the window would go on asking about a
        // question that has been answered.
        assert_eq!(w.attr_value(lamp, "_CAPTION").unwrap_or_default(), "");
    }

    #[test]
    fn a_description_thrown_away_leaves_the_written_one_alone() {
        let (mut w, p, alice) = scene();
        let lamp = with_a_picture(&mut w, alice);
        w.set_attr(lamp, "DESC", "Mine, and I like it.", alice).unwrap();
        w.set_attr_internal(lamp, "_CAPTION", "A dented brass lamp.").unwrap();

        said(&mut w, &p, alice, &format!("@caption #{}=discard", lamp.as_i64()));
        assert_eq!(w.attr_value(lamp, "DESC"), Some("Mine, and I like it."));
        assert_eq!(w.attr_value(lamp, "_CAPTION").unwrap_or_default(), "");
    }

    #[test]
    fn accepting_nothing_does_not_blank_the_description() {
        // The failure this exists for: `=accept` with no draft writing the
        // empty draft over prose somebody wrote.
        let (mut w, p, alice) = scene();
        let lamp = with_a_picture(&mut w, alice);
        w.set_attr(lamp, "DESC", "Mine, and I like it.", alice).unwrap();

        let said = said(&mut w, &p, alice, &format!("@caption #{}=accept", lamp.as_i64()));
        assert!(said.contains("no description waiting"), "{said}");
        assert_eq!(w.attr_value(lamp, "DESC"), Some("Mine, and I like it."));
    }

    #[test]
    fn asking_again_shows_what_is_waiting_rather_than_starting_over() {
        // Asking twice is what people do when the first answer is slow, and
        // another minute of the machine is the wrong answer to that.
        let (mut w, p, alice) = scene();
        let lamp = with_a_picture(&mut w, alice);
        w.set_attr_internal(lamp, "_CAPTION", "A dented brass lamp.").unwrap();

        let mut ctx = Ctx::new(&mut w, &p, alice);
        dispatch(&mut ctx, crate::cmd::commands(), &format!("@caption #{}", lamp.as_i64()));
        assert!(ctx.caption_wanted.is_none(), "it went off to be looked at again");
        let said = ctx.out.deliveries().iter().map(|d| d.text.as_str()).collect::<Vec<_>>().join(" ");
        assert!(said.contains("A dented brass lamp."), "{said}");
    }

    #[test]
    fn a_player_cannot_write_their_own_description_for_the_machine() {
        // `_CAPTION` is in the reserved namespace, so a draft arrives from the
        // thing that looked at the picture or not at all.
        let (mut w, _p, alice) = scene();
        let lamp = with_a_picture(&mut w, alice);
        assert!(w.set_attr(lamp, "_CAPTION", "whatever I like", alice).is_err());
    }

    fn run(world: &mut World, p: &Presence, actor: Dbref, line: &str) -> Output {
        let mut ctx = Ctx::new(world, p, actor);
        dispatch(&mut ctx, crate::cmd::commands(), line);
        ctx.out
    }

    fn said(world: &mut World, p: &Presence, actor: Dbref, line: &str) -> String {
        run(world, p, actor, line).lines_for(actor).join("\n")
    }

    // ---- @dig ----

    #[test]
    fn digging_makes_a_room_linked_both_ways() {
        let (mut w, p, alice) = scene();
        let reply = said(&mut w, &p, alice, "@dig Great Hall=north");
        assert!(reply.contains("Great Hall created"), "{reply}");

        let hall = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North)
            .and_then(|e| w.get(e).map(|o| o.destination))
            .expect("an exit north");
        assert_eq!(w.get(hall).unwrap().name, "Great Hall");
        assert!(grid::exit_in_direction(&w, hall, Direction::South).is_some());
        assert_eq!(w.get(hall).unwrap().owner, alice);
    }

    #[test]
    fn digging_needs_a_real_direction() {
        let (mut w, p, alice) = scene();
        assert!(
            said(&mut w, &p, alice, "@dig Hall=up").contains("not a direction"),
            "up was accepted"
        );
    }

    #[test]
    fn digging_shows_the_form_when_given_nothing_useful() {
        let (mut w, p, alice) = scene();
        for line in ["@dig", "@dig Hall", "@dig =north"] {
            assert!(
                said(&mut w, &p, alice, line).starts_with("Usage: @dig"),
                "on {line}"
            );
        }
    }

    #[test]
    fn digging_onto_an_occupied_square_is_reported() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@dig A=north");
        run(&mut w, &p, alice, "north");
        run(&mut w, &p, alice, "@dig B=east");
        run(&mut w, &p, alice, "east");
        run(&mut w, &p, alice, "@dig C=south");
        run(&mut w, &p, alice, "south");
        // West from here is Limbo, which already exists.
        let reply = said(&mut w, &p, alice, "@dig D=west");
        assert!(reply.contains("already a room"), "{reply}");
    }

    #[test]
    fn you_cannot_dig_out_of_a_room_you_do_not_control() {
        let (mut w, p, alice) = scene();
        w.set_owner(Dbref::LIMBO, Dbref::GOD).unwrap();
        assert_eq!(said(&mut w, &p, alice, "@dig Hall=north"), "You cannot dig from here.");
    }

    // ---- @open ----

    #[test]
    fn opening_links_to_a_room_that_already_exists() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@dig Hall=north");
        run(&mut w, &p, alice, "@dig Solar=east");
        // Hall is north of Limbo; Solar is east. Join Hall to Solar directly.
        run(&mut w, &p, alice, "north");
        let reply = said(&mut w, &p, alice, "@open east=Solar");
        assert!(reply.contains("leading east to Solar"), "{reply}");

        let here = w.get(alice).unwrap().location;
        assert!(grid::exit_in_direction(&w, here, Direction::East).is_some());
    }

    #[test]
    fn opening_to_a_room_that_is_not_there_says_so() {
        let (mut w, p, alice) = scene();
        assert!(
            said(&mut w, &p, alice, "@open north=Atlantis").contains("no room called"),
        );
    }

    // ---- @create ----

    #[test]
    fn creating_puts_the_thing_in_your_hands() {
        let (mut w, p, alice) = scene();
        let reply = said(&mut w, &p, alice, "@create Brass Lamp");
        assert!(reply.contains("Brass Lamp created"), "{reply}");

        let lamp = w.get(alice).unwrap().contents[0];
        assert_eq!(w.get(lamp).unwrap().name, "Brass Lamp");
        assert_eq!(w.get(lamp).unwrap().owner, alice);
        // Its home is where it was made, so it has somewhere to go back to.
        assert_eq!(w.get(lamp).unwrap().home, Dbref::LIMBO);
    }

    #[test]
    fn creating_accepts_aliases() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Brass Lamp;lamp;light");
        let lamp = w.get(alice).unwrap().contents[0];
        assert!(w.get(lamp).unwrap().matches_name("light"));
    }

    #[test]
    fn an_empty_name_slot_does_not_promote_the_first_alias() {
        assert_eq!(split_names(";alias"), (String::new(), vec!["alias".to_string()]));
        assert_eq!(
            split_names("Brass Lamp;lamp;light"),
            ("Brass Lamp".to_string(), vec!["lamp".to_string(), "light".to_string()])
        );
        assert_eq!(split_names(""), (String::new(), vec![]));
        // Empty segments in the middle are dropped, not kept as blank aliases.
        assert_eq!(
            split_names("Lamp;;light"),
            ("Lamp".to_string(), vec!["light".to_string()])
        );
    }

    #[test]
    fn creating_nothing_shows_the_form() {
        let (mut w, p, alice) = scene();
        assert!(said(&mut w, &p, alice, "@create").starts_with("Usage: @create"));
    }

    #[test]
    fn inventory_lists_what_you_hold() {
        let (mut w, p, alice) = scene();
        assert_eq!(said(&mut w, &p, alice, "i"), "You are carrying nothing.");
        run(&mut w, &p, alice, "@create Lamp");
        assert_eq!(said(&mut w, &p, alice, "inventory"), "You are carrying:\nLamp");
    }

    // ---- @name ----

    #[test]
    fn renaming_a_thing_works() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let lamp = w.get(alice).unwrap().contents[0];
        run(&mut w, &p, alice, "@name Lamp=Lantern;lant");
        assert_eq!(w.get(lamp).unwrap().name, "Lantern");
        assert!(w.get(lamp).unwrap().matches_name("lant"));
    }

    #[test]
    fn renaming_an_exit_keeps_its_cardinal_aliases() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@dig Hall=north");
        let reply = said(&mut w, &p, alice, "@name north=Oak Door;door");
        assert!(reply.contains("Oak Door"), "{reply}");

        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North)
            .expect("still findable by direction");
        let e = w.get(exit).unwrap();
        assert_eq!(e.name, "Oak Door");
        assert!(e.matches_name("door"));
        // The grid put these back, silently.
        assert!(e.matches_name("north"));
        assert!(e.matches_name("n"));
    }

    #[test]
    fn renaming_to_nothing_is_refused() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        assert_eq!(
            said(&mut w, &p, alice, "@name Lamp=;alias"),
            "Everything needs a name."
        );
    }

    // ---- @describe ----

    #[test]
    fn describing_changes_what_looking_shows() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        run(&mut w, &p, alice, "@describe Lamp=It is dented.");
        let lamp = look::resolve(&w, alice, "Lamp").unwrap();
        assert_eq!(
            said(&mut w, &p, alice, "look Lamp"),
            format!("Lamp(#{})\nIt is dented.", lamp.as_i64())
        );
    }

    #[test]
    fn the_short_form_describes_too() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@desc here=A grey nowhere.");
        assert!(said(&mut w, &p, alice, "look").contains("A grey nowhere."));
    }

    // ---- @destroy: the step's own requirement ----

    #[test]
    fn destroying_a_room_sends_its_occupants_home() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@dig Hall=north");
        run(&mut w, &p, alice, "north");
        let hall = w.get(alice).unwrap().location;

        // Bob is standing in the Hall with a home of his own.
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.set_home(bob, cottage).unwrap();
        w.move_to(bob, hall).unwrap();

        let out = run(&mut w, &p, alice, "@destroy here");
        assert!(out.lines_for(alice).join("\n").contains("Hall destroyed"));
        // Bob was told why the floor vanished.
        assert!(out.lines_for(bob).join("\n").contains("crumbles away"));

        assert!(!w.exists(hall));
        assert_eq!(w.get(bob).unwrap().location, cottage);
        // Alice had no home but Limbo, and that is where she landed.
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn destroying_a_room_falls_back_to_limbo_for_the_homeless() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@dig Hall=north");
        run(&mut w, &p, alice, "north");
        let hall = w.get(alice).unwrap().location;

        let rock = w.create(ObjType::Thing, "Rock", alice).unwrap();
        w.move_to(rock, hall).unwrap();
        assert_eq!(w.get(rock).unwrap().home, Dbref::NOTHING);

        run(&mut w, &p, alice, "@destroy here");
        assert_eq!(w.get(rock).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn you_cannot_destroy_what_you_do_not_control() {
        let (mut w, p, alice) = scene();
        let theirs = w.create(ObjType::Thing, "Idol", Dbref::GOD).unwrap();
        w.move_to(theirs, Dbref::LIMBO).unwrap();
        assert_eq!(
            said(&mut w, &p, alice, "@destroy Idol"),
            "You are not allowed to destroy Idol."
        );
        assert!(w.exists(theirs));
    }

    #[test]
    fn god_may_destroy_anything_that_is_destructible() {
        let (mut w, p, alice) = scene();
        let hers = w.create(ObjType::Thing, "Trinket", alice).unwrap();
        w.move_to(hers, Dbref::LIMBO).unwrap();
        w.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        run(&mut w, &p, Dbref::GOD, "@destroy Trinket");
        assert!(!w.exists(hers));
    }

    #[test]
    fn two_things_of_the_same_name_are_not_destroyed_by_guesswork() {
        // Reported: `@destroy "a sound"` with two of them in the room. One of
        // them went, and which one was decided by the order they happened to
        // be created in — which is not something the person typing the name
        // knows, or could have meant.
        let (mut w, p, alice) = scene();
        let first = w.create(ObjType::Thing, "a sound", alice).unwrap();
        let second = w.create(ObjType::Thing, "a sound", alice).unwrap();
        let here = w.get(alice).unwrap().location;
        w.move_to(first, here).unwrap();
        w.move_to(second, here).unwrap();

        let reply = said(&mut w, &p, alice, "@destroy a sound");
        assert!(reply.contains("more than one"), "{reply}");
        // Both still there. Refusing and then destroying one anyway would be
        // the worst of both.
        assert!(w.exists(first) && w.exists(second), "something was destroyed");

        // And it says which ones, by the number that can only mean one thing.
        assert!(
            reply.contains(&format!("#{}", first.as_i64()))
                && reply.contains(&format!("#{}", second.as_i64())),
            "it does not say which ones: {reply}"
        );

        // A script can make a hundred of anything, and this is one line at a
        // terminal. Past a few, the count is the useful part.
        let many: Vec<Dbref> = (0..9)
            .map(|_| {
                let it = w.create(ObjType::Thing, "a hum", alice).unwrap();
                w.move_to(it, here).unwrap();
                it
            })
            .collect();
        let crowded = said(&mut w, &p, alice, "@destroy a hum");
        assert!(crowded.contains("more than one"), "{crowded}");
        assert!(crowded.contains("and 3 more"), "it listed all nine: {crowded}");
        assert!(
            many.iter().all(|id| w.exists(*id)),
            "something was destroyed"
        );

        // That number is the way past it, and it takes the one it names.
        run(&mut w, &p, alice, &format!("@destroy #{}", second.as_i64()));
        assert!(!w.exists(second), "the number was not obeyed");
        assert!(w.exists(first), "it took the wrong one");

        // With only one left, the name is unambiguous again.
        run(&mut w, &p, alice, "@destroy a sound");
        assert!(!w.exists(first));
    }

    #[test]
    fn what_you_are_carrying_is_still_not_an_ambiguity() {
        // Nearest-first is a decision, not a tie. `@destroy lamp` while
        // holding one has always meant the one in your hands, and refusing
        // that as ambiguous would break a rule people rely on to say which
        // lamp they mean in the first place.
        let (mut w, p, alice) = scene();
        let mine = w.create(ObjType::Thing, "lamp", alice).unwrap();
        let theirs = w.create(ObjType::Thing, "lamp", alice).unwrap();
        let here = w.get(alice).unwrap().location;
        w.move_to(mine, alice).unwrap();
        w.move_to(theirs, here).unwrap();

        run(&mut w, &p, alice, "@destroy lamp");
        assert!(!w.exists(mine), "the one in her hands survived");
        assert!(w.exists(theirs), "it reached past the one she was holding");
    }

    #[test]
    fn the_founding_objects_survive_being_destroyed() {
        let (mut w, p, _) = scene();
        let reply = said(&mut w, &p, Dbref::GOD, "@destroy here");
        assert!(reply.contains("cannot be destroyed"), "{reply}");
        assert!(w.exists(Dbref::LIMBO));
    }

    // ---- @link ----

    #[test]
    fn linking_an_exit_points_it_somewhere() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@dig Hall=north");
        run(&mut w, &p, alice, "@dig Solar=east");
        run(&mut w, &p, alice, "@name north=Door");
        let door = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();

        run(&mut w, &p, alice, "@link Door=Solar");
        let solar = w.iter().find(|o| o.name == "Solar").unwrap().id;
        assert_eq!(w.get(door).unwrap().destination, solar);
    }

    #[test]
    fn setting_a_home_needs_the_room_to_be_willing() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let study = w.create(ObjType::Room, "Study", Dbref::GOD).unwrap();

        // Someone else's room, not marked ABODE.
        let reply = said(&mut w, &p, alice, "@link Lamp=Study");
        assert!(reply.contains("not somewhere you can live"), "{reply}");

        // Marked ABODE, and it is allowed.
        let mut flags = w.get(study).unwrap().flags;
        flags.set("ABODE").unwrap();
        w.set_flags(study, flags).unwrap();
        run(&mut w, &p, alice, "@link Lamp=Study");
        let lamp = w.get(alice).unwrap().contents[0];
        assert_eq!(w.get(lamp).unwrap().home, study);
    }

    #[test]
    fn your_own_room_is_always_somewhere_you_can_live() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        // Alice owns Limbo in this scene, and it is not flagged ABODE by her.
        run(&mut w, &p, alice, "@link Lamp=Limbo");
        let lamp = w.get(alice).unwrap().contents[0];
        assert_eq!(w.get(lamp).unwrap().home, Dbref::LIMBO);
    }

    // ---- @set ----

    #[test]
    fn setting_and_clearing_a_flag() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let lamp = w.get(alice).unwrap().contents[0];

        assert_eq!(said(&mut w, &p, alice, "@set Lamp=DARK"), "Set.");
        assert!(w.get(lamp).unwrap().has_flag("DARK"));

        assert_eq!(said(&mut w, &p, alice, "@set Lamp=!DARK"), "Cleared.");
        assert!(!w.get(lamp).unwrap().has_flag("DARK"));
    }

    #[test]
    fn an_invented_flag_is_refused() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        assert!(
            said(&mut w, &p, alice, "@set Lamp=SPARKLY").contains("no flag called"),
        );
    }

    #[test]
    fn setting_an_attribute_by_path() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let lamp = w.get(alice).unwrap().contents[0];
        assert_eq!(said(&mut w, &p, alice, "@set Lamp/ICON_SIZE=128"), "ICON_SIZE set.");
        assert_eq!(w.attr_value(lamp, "ICON_SIZE"), Some("128"));
    }

    #[test]
    fn the_ampersand_shorthand_sets_an_attribute() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let lamp = w.get(alice).unwrap().contents[0];
        run(&mut w, &p, alice, "&SMELL Lamp=Faintly of oil.");
        assert_eq!(w.attr_value(lamp, "SMELL"), Some("Faintly of oil."));
    }

    #[test]
    fn an_attribute_value_is_validated() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let reply = said(&mut w, &p, alice, "@set Lamp/ICON_SIZE=enormous");
        assert!(reply.contains("whole number"), "{reply}");
    }

    #[test]
    fn a_server_maintained_attribute_is_refused_to_everyone() {
        let (mut w, p, _) = scene();
        // God included.
        let reply = said(&mut w, &p, Dbref::GOD, "&_PASSWORD me=hunter2");
        assert!(reply.contains("maintained by the server"), "{reply}");
    }

    #[test]
    fn clearing_an_attribute_restores_its_default() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let lamp = w.get(alice).unwrap().contents[0];
        run(&mut w, &p, alice, "@describe Lamp=Dented.");
        run(&mut w, &p, alice, "@set Lamp/DESC=");
        assert_eq!(w.attr_value(lamp, "DESC"), Some("You see nothing special."));
    }

    #[test]
    fn clearing_an_invented_attribute_removes_it() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let lamp = w.get(alice).unwrap().contents[0];
        run(&mut w, &p, alice, "&SMELL Lamp=Oil.");
        run(&mut w, &p, alice, "&SMELL Lamp=");
        assert_eq!(w.attr_value(lamp, "SMELL"), None);
    }

    #[test]
    fn one_command_makes_something_a_picture() {
        // Nobody should have to know it takes two attributes to say one thing.
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Portrait");
        let portrait = w.get(alice).unwrap().contents[0];

        let reply = said(&mut w, &p, alice, "@picture Portrait=/assets/portrait.jpg");
        assert!(reply.contains("now shows"), "{reply}");
        assert_eq!(
            w.attr_value(portrait, "PICTURE"),
            Some("/assets/portrait.jpg")
        );
        assert!(w.get(portrait).unwrap().has_flag("PICTURE"));
    }

    #[test]
    fn a_picture_can_be_taken_back_down() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Portrait");
        let portrait = w.get(alice).unwrap().contents[0];
        run(&mut w, &p, alice, "@picture Portrait=/assets/portrait.jpg");

        let reply = said(&mut w, &p, alice, "@picture Portrait=");
        assert!(reply.contains("no longer a picture"), "{reply}");
        assert_eq!(w.attr_value(portrait, "PICTURE"), Some(""));
        assert!(!w.get(portrait).unwrap().has_flag("PICTURE"));
    }

    #[test]
    fn an_owner_says_how_large_their_icon_is_drawn() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Portrait");
        let portrait = w.get(alice).unwrap().contents[0];

        assert_eq!(
            said(&mut w, &p, alice, "@iconsize Portrait=192"),
            "ICON_SIZE set."
        );
        assert_eq!(w.attr_value(portrait, "ICON_SIZE"), Some("192"));

        // And a size no desktop could show is refused with the reason.
        let reply = said(&mut w, &p, alice, "@iconsize Portrait=5000");
        assert!(reply.contains("between 16 and 512"), "{reply}");
    }

    #[test]
    fn you_cannot_hang_a_picture_on_what_is_not_yours() {
        let (mut w, p, alice) = scene();
        let idol = w.create(ObjType::Thing, "Idol", Dbref::GOD).unwrap();
        w.move_to(idol, Dbref::LIMBO).unwrap();
        assert_eq!(
            said(&mut w, &p, alice, "@picture Idol=/assets/x.jpg"),
            "You do not control Idol."
        );
    }

    #[test]
    fn the_settings_list_never_offers_server_attributes() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, alice, "@create Lamp");
        let lamp = w.get(alice).unwrap().contents[0];
        let specs = settable(&w, lamp);
        assert!(!specs.is_empty());
        assert!(specs.iter().all(|s| !s.internal));
    }
}
