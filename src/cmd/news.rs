//! `@news`: News, from a terminal.
//!
//! The same folder the desktop shows. Unlike letters, news is in the world,
//! so this does its own work; announcing a post is left to the sweep that
//! follows every command (`net::newsroom`), which is what announces a drag.

use super::{CmdError, CmdResult, Command, Ctx, fail};
use crate::colour;
use crate::db::news;
use crate::db::object::ObjType;
use crate::perm::lock;

pub static COMMANDS: &[Command] = &[
    Command {
        name: "@news",
        aliases: &[],
        help: "@news — what is in News, unread marked *.  @news <n> — read one.",
        handler: cmd_news,
    },
    Command {
        name: "@news/post",
        aliases: &[],
        help: "@news/post <title>=<text> — put an item in News, if its lock lets you.",
        handler: cmd_news_post,
    },
];

fn cmd_news(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    if news::find(ctx.world).is_none() {
        return Err(fail("There is no News here."));
    }
    let items = news::items(ctx.world);
    let args = args.trim();

    if args.is_empty() {
        if items.is_empty() {
            ctx.reply("There is no news.");
            return Ok(());
        }
        let unread = items.iter().filter(|i| !news::is_seen(ctx.world, ctx.actor, i)).count();
        let mut lines = vec![format!("News — {unread} unread:")];
        for (n, item) in items.iter().enumerate() {
            let mark = if news::is_seen(ctx.world, ctx.actor, item) { ' ' } else { '*' };
            let author = ctx.world.get(item.author).map_or("?", |o| o.name.as_str());
            lines.push(format!(
                "{:>3}{mark} {:<24} {:<16} {}",
                n + 1,
                clip(&item.title, 24),
                clip(author, 16),
                crate::net::mailroom::when(item.posted)
            ));
        }
        lines.push("@news <number> to read one.".to_string());
        for line in lines {
            ctx.reply(line);
        }
        return Ok(());
    }

    let n = args
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or(CmdError::NeedsArgument("@news <number>"))?;
    let item = items
        .get(n - 1)
        .ok_or_else(|| fail(format!("There is no item {n}.")))?
        .clone();
    let author = ctx
        .world
        .get(item.author)
        .map_or_else(|| item.author.to_string(), |o| o.name.clone());
    let body = ["TEXT", "DESC"]
        .iter()
        .filter_map(|name| ctx.world.attr_value(item.id, name))
        .map(str::trim)
        .find(|text| !text.is_empty())
        .map(colour::strip)
        .unwrap_or_default();
    ctx.reply(format!("Title: {}", item.title));
    ctx.reply(format!("From:  {author}"));
    ctx.reply(format!("Date:  {}", crate::net::mailroom::when(item.posted)));
    ctx.reply("");
    for line in body.lines() {
        ctx.reply(line.to_string());
    }
    let actor = ctx.actor;
    news::mark_seen(ctx.world, actor, item.id);
    Ok(())
}

fn clip(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        text.to_string()
    } else {
        let mut cut: String = text.chars().take(width - 1).collect();
        cut.push('…');
        cut
    }
}

fn cmd_news_post(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    const USAGE: &str = "@news/post <title>=<text>";
    let (title, text) = args.split_once('=').ok_or(CmdError::NeedsArgument(USAGE))?;
    let (title, text) = (title.trim(), text.trim());
    if title.is_empty() || text.is_empty() {
        return Err(CmdError::NeedsArgument(USAGE));
    }
    let news = news::find(ctx.world).ok_or_else(|| fail("There is no News here."))?;
    if !lock::may_put_into(ctx.world, ctx.actor, news) {
        return Err(fail("You may not post in News."));
    }

    let actor = ctx.actor;
    let id = ctx.world.create(ObjType::Thing, title, actor)?;
    ctx.world.set_attr(id, "VIEW", "note", actor)?;
    ctx.world.set_attr(id, "TEXT", text, actor)?;
    ctx.world.set_home(id, news)?;
    ctx.world.move_to(id, news)?;
    ctx.reply(format!("You post \"{title}\" in News."));
    Ok(())
}
