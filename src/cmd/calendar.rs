//! `@calendar`: the calendars, from a terminal.
//!
//! The same two calendars the desktop shows — everybody's and your own — in
//! UTC, since a terminal has no zone to show them in. Reminders and the bell
//! are the hub's (`net::calendar`); this only reads and writes.

use super::{CmdError, CmdResult, Command, Ctx, fail};
use crate::db::calendar::{self as cal, Event, Wanted};
use crate::db::object::Dbref;
use crate::net::mailroom::when;
use crate::perm::lock;

pub static COMMANDS: &[Command] = &[
    Command {
        name: "@calendar",
        aliases: &[],
        help: "@calendar — the week ahead on your calendar and everybody's.  @calendar all — everything to come.",
        handler: cmd_calendar,
    },
    Command {
        name: "@calendar/add",
        aliases: &[],
        help: "@calendar/add <YYYY-MM-DD> <HH:MM> <title> — an event on your own calendar, in UTC.",
        handler: cmd_add,
    },
    Command {
        name: "@calendar/post",
        aliases: &[],
        help: "@calendar/post <YYYY-MM-DD> <HH:MM> <title> — an event on everybody's calendar, if its lock lets you.",
        handler: cmd_post,
    },
    Command {
        name: "@calendar/remove",
        aliases: &[],
        help: "@calendar/remove <n> — take an event off, by its number in @calendar all.",
        handler: cmd_remove,
    },
    Command {
        name: "@calendar/rsvp",
        aliases: &[],
        help: "@calendar/rsvp <n>=yes|no — say whether you are going to one of everybody's events.",
        handler: cmd_rsvp,
    },
];

const ADD_USAGE: &str = "@calendar/add <YYYY-MM-DD> <HH:MM> <title>";
const POST_USAGE: &str = "@calendar/post <YYYY-MM-DD> <HH:MM> <title>";

/// A time typed as `YYYY-MM-DD HH:MM`, taken as UTC.
pub fn parse_when(date: &str, time: &str) -> Option<i64> {
    let format = time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]");
    time::PrimitiveDateTime::parse(&format!("{date} {time}"), &format)
        .ok()
        .map(|t| t.assume_utc().unix_timestamp())
}

fn name_of(ctx: &Ctx<'_>, who: Dbref) -> String {
    ctx.world.get(who).map_or_else(|| "somebody".to_string(), |o| o.name.clone())
}

/// One row of the list. Numbered from the full list of what is to come, so
/// the number is the same whichever view it was read from.
fn describe(ctx: &Ctx<'_>, n: usize, holder: Dbref, event: &Event) -> String {
    let mut line = format!("{n:>3}  {} UTC  {} ({} min)", when(event.at), event.title, event.minutes);
    if !event.place.is_empty() {
        line.push_str(&format!(" at {}", event.place));
    }
    if holder == cal::GLOBAL {
        line.push_str(&format!(" — everybody's, by {}", name_of(ctx, event.by)));
        match event.yes.len() {
            0 => {}
            1 => line.push_str(", 1 going"),
            n => line.push_str(&format!(", {n} going")),
        }
    } else {
        line.push_str(" — yours");
    }
    line
}

fn cmd_calendar(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let now = crate::mail::now();
    let all = args.trim().eq_ignore_ascii_case("all");
    let week = now + 7 * 24 * 60 * 60;
    let lines: Vec<String> = cal::upcoming(ctx.world, ctx.actor, now)
        .iter()
        .enumerate()
        .filter(|(_, (_, event))| all || event.at < week)
        .map(|(n, (holder, event))| describe(ctx, n + 1, *holder, event))
        .collect();
    if lines.is_empty() {
        ctx.reply(if all {
            "Nothing is on the calendar."
        } else {
            "Nothing is on the calendar this week. @calendar all shows everything to come."
        });
        return Ok(());
    }
    ctx.reply(if all {
        "Calendar — everything to come:"
    } else {
        "Calendar — the week ahead:"
    });
    for line in lines {
        ctx.reply(line);
    }
    ctx.reply("@calendar/add <date> <time> <title> puts one on yours; @calendar/rsvp <n>=yes|no answers one of everybody's.");
    Ok(())
}

fn cmd_add(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    put(ctx, args, false)
}

fn cmd_post(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    put(ctx, args, true)
}

fn put(ctx: &mut Ctx<'_>, args: &str, global: bool) -> CmdResult {
    let usage = if global { POST_USAGE } else { ADD_USAGE };
    let mut parts = args.trim().splitn(3, char::is_whitespace);
    let (Some(date), Some(time), Some(title)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(CmdError::NeedsArgument(usage));
    };
    let at = parse_when(date, time)
        .ok_or_else(|| fail("The time is written like 2026-10-07 18:00, in UTC."))?;
    let holder = if global {
        let tool = cal::find(ctx.world).ok_or_else(|| fail("There is no Calendar here."))?;
        if !lock::may_put_into(ctx.world, ctx.actor, tool) {
            return Err(fail("You may not post on everybody's calendar."));
        }
        cal::GLOBAL
    } else {
        ctx.actor
    };
    let wanted = Wanted {
        title: title.to_string(),
        at,
        minutes: cal::DEFAULT_MINUTES,
        remind: cal::DEFAULT_REMIND,
        place: String::new(),
    };
    let actor = ctx.actor;
    let event = cal::add(ctx.world, holder, actor, wanted, crate::mail::now()).map_err(fail)?;
    ctx.reply(format!(
        "\"{}\" is on {} for {} UTC.",
        event.title,
        if global { "everybody's calendar" } else { "your calendar" },
        when(event.at)
    ));
    Ok(())
}

/// The event at a number in the list, as `@calendar all` numbers them.
fn numbered(ctx: &Ctx<'_>, text: &str, usage: &'static str) -> Result<(Dbref, Event), CmdError> {
    let n = text
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or(CmdError::NeedsArgument(usage))?;
    cal::upcoming(ctx.world, ctx.actor, crate::mail::now())
        .into_iter()
        .nth(n - 1)
        .ok_or_else(|| fail(format!("There is no event {n}.")))
}

fn cmd_remove(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (holder, event) = numbered(ctx, args, "@calendar/remove <n>")?;
    if holder == cal::GLOBAL && event.by != ctx.actor && ctx.actor != Dbref::GOD {
        return Err(fail("That is not yours to take off."));
    }
    cal::remove(ctx.world, holder, event.id, crate::mail::now());
    ctx.reply(format!("\"{}\" is off the calendar.", event.title));
    Ok(())
}

fn cmd_rsvp(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    const USAGE: &str = "@calendar/rsvp <n>=yes|no";
    let (n, answer) = args.split_once('=').ok_or(CmdError::NeedsArgument(USAGE))?;
    let going = match answer.trim().to_ascii_lowercase().as_str() {
        "yes" | "y" => true,
        "no" | "n" => false,
        _ => return Err(CmdError::NeedsArgument(USAGE)),
    };
    let (holder, event) = numbered(ctx, n, USAGE)?;
    if holder != cal::GLOBAL {
        return Err(fail("That is on your own calendar; there is nobody to tell."));
    }
    let actor = ctx.actor;
    cal::rsvp(ctx.world, holder, event.id, actor, going, crate::mail::now());
    ctx.reply(format!(
        "You are {}going to \"{}\".",
        if going { "" } else { "not " },
        event.title
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_time_is_utc_to_the_minute() {
        assert_eq!(parse_when("1970-01-01", "00:01"), Some(60));
        assert_eq!(parse_when("2026-10-07", "18:00"), Some(1_791_396_000));
        assert_eq!(parse_when("2026-13-07", "18:00"), None);
        assert_eq!(parse_when("tomorrow", "18:00"), None);
        assert_eq!(parse_when("2026-10-07", "6pm"), None);
    }
}
