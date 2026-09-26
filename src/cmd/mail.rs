//! `@mail`: Messages, from a terminal.
//!
//! The same mailbox as the Messages window. The commands say what they want
//! and the hub does it, because the letters are the hub's and not the
//! world's — the same arrangement as everything else recorded rather than
//! done.

use super::{CmdError, CmdResult, Command, Ctx, MailAsk, fail};
use crate::mail::Folder;

pub static COMMANDS: &[Command] = &[
    Command {
        name: "@mail",
        aliases: &[],
        help: "@mail — your inbox.  @mail <n> — read one.  \
               @mail <names>=<subject>/<text> — send one. Names are separated \
               by commas; @<profile> writes to everybody holding it.",
        handler: cmd_mail,
    },
    Command {
        name: "@mail/sent",
        aliases: &[],
        help: "@mail/sent — what you have sent.  @mail/sent <n> — read one.",
        handler: cmd_mail_sent,
    },
    Command {
        name: "@mail/reply",
        aliases: &[],
        help: "@mail/reply <n>=<text> — answer message <n> in your inbox.",
        handler: cmd_mail_reply,
    },
    Command {
        name: "@mail/delete",
        aliases: &[],
        help: "@mail/delete <n> — delete message <n> from your inbox.",
        handler: cmd_mail_delete,
    },
];

fn number(args: &str, usage: &'static str) -> Result<usize, CmdError> {
    args.trim()
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or(CmdError::NeedsArgument(usage))
}

fn cmd_mail(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let args = args.trim();
    ctx.mail_wanted = Some(if args.is_empty() {
        MailAsk::List(Folder::Inbox)
    } else if let Some((to, text)) = args.split_once('=') {
        // `subject/text`, or just text: a letter with nothing to call it is
        // still a letter.
        let (subject, body) = match text.split_once('/') {
            Some((subject, body)) => (subject.trim(), body.trim()),
            None => ("", text.trim()),
        };
        MailAsk::Send {
            to: to.trim().to_string(),
            subject: subject.to_string(),
            body: body.to_string(),
        }
    } else if let Ok(n) = args.parse::<usize>() {
        MailAsk::Read(Folder::Inbox, n)
    } else {
        return Err(fail(
            "@mail on its own lists your inbox, @mail <number> reads one, and \
             @mail <names>=<subject>/<text> sends one.",
        ));
    });
    Ok(())
}

fn cmd_mail_sent(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    ctx.mail_wanted = Some(if args.trim().is_empty() {
        MailAsk::List(Folder::Sent)
    } else {
        MailAsk::Read(Folder::Sent, number(args, "@mail/sent [<number>]")?)
    });
    Ok(())
}

fn cmd_mail_reply(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (n, body) = args
        .split_once('=')
        .ok_or(CmdError::NeedsArgument("@mail/reply <number>=<text>"))?;
    let n = number(n, "@mail/reply <number>=<text>")?;
    if body.trim().is_empty() {
        return Err(CmdError::NeedsArgument("@mail/reply <number>=<text>"));
    }
    ctx.mail_wanted = Some(MailAsk::Reply { n, body: body.trim().to_string() });
    Ok(())
}

fn cmd_mail_delete(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    ctx.mail_wanted = Some(MailAsk::Delete(Folder::Inbox, number(args, "@mail/delete <number>")?));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::world::World;
    use crate::session::Presence;

    fn asked(line: &str) -> Option<MailAsk> {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut world, &presence, crate::db::object::Dbref::GOD);
        let _ = super::super::dispatch(&mut ctx, super::super::commands(), line);
        ctx.mail_wanted
    }

    #[test]
    fn each_form_asks_for_what_it_says() {
        assert_eq!(asked("@mail"), Some(MailAsk::List(Folder::Inbox)));
        assert_eq!(asked("@mail 3"), Some(MailAsk::Read(Folder::Inbox, 3)));
        assert_eq!(asked("@mail/sent"), Some(MailAsk::List(Folder::Sent)));
        assert_eq!(asked("@mail/sent 2"), Some(MailAsk::Read(Folder::Sent, 2)));
        assert_eq!(
            asked("@mail Ada, Bob=Tea/Four o'clock"),
            Some(MailAsk::Send { to: "Ada, Bob".into(), subject: "Tea".into(), body: "Four o'clock".into() })
        );
        assert_eq!(
            asked("@mail Ada=just a note"),
            Some(MailAsk::Send { to: "Ada".into(), subject: "".into(), body: "just a note".into() })
        );
        assert_eq!(asked("@mail/reply 1=yes"), Some(MailAsk::Reply { n: 1, body: "yes".into() }));
        assert_eq!(asked("@mail/delete 4"), Some(MailAsk::Delete(Folder::Inbox, 4)));
        assert_eq!(asked("@mail/delete none"), None);
        assert_eq!(asked("@mail nonsense"), None);
    }
}
