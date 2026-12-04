# taskobot

A personal secretary on Telegram. Tell it things the way you would tell a person; it keeps your calendar,
remembers what you have to do and reminds you.

> "Bob invited me to come over this Friday."
> "Friday is clear, so I added it at 7pm under Personal. I'll tell you if anything changes."

Your schedule lives in **Google Calendar** and **Google Tasks**, so if you stop using the bot you keep
everything that has a date. What Google can't hold (loosely dated things, notes, people, lists) lives in the
bot's own SQLite database and can be exported with `/export`.

## What it does

- **Natural chat** in English or Brazilian Portuguese: text, voice notes, forwarded messages, photos and
  screenshots, PDFs and `.ics` files.
- **Calendar and tasks** in your own Google calendars. It reads every calendar you tick, so "am I free Friday?"
  is answered properly, adds things to the one that fits, and keeps each calendar's tasks in a task list of the
  same name. It can set up Personal, Work, Health and Home if you want them.
- **Manage calendars** by asking: rename, recolour or delete them. Deleting always asks first and is permanent.
- **Act, then undo.** Changes happen right away with an Undo button. Deleting, and changing events that have
  other guests, waits for you to press Confirm. It never invites anyone.
- **Loosely dated things** ("dentist in January", "in six months") are kept aside and brought up when the time
  comes.
- **Reminders** with lead times that depend on the kind of event, follow-ups for tasks, and persistent ones
  when you say "don't let me forget".
- **Loud phone alarms** when you ask for one ("wake me at 6:40"), through [Pushover](https://pushover.net).
- **A morning briefing**, a Sunday review, and alerts when something changed in your calendar moves or clashes
  with a plan.
- **Waiting-for tracking, routines, tentative plans, after-event check-ins.**
- **Memory:** notes (with files), people and birthdays, lists, and preferences such as "no meetings before 10".

## Commands

None of these use AI, so they work even when Claude is unavailable.

| Command | |
|---|---|
| `/today`, `/week` | Agenda for today or the next 7 days |
| `/tasks`, `/someday`, `/waiting` | Open tasks, undated things, things you're waiting for |
| `/notes [search]`, `/lists` | Memory |
| `/undo` | Undo the last change |
| `/mute 2h`, `/mute off` | Pause nudges |
| `/settings` | Language, timezone, briefing and review times, quiet hours, model |
| `/connect`, `/status` | Reconnect Google or Claude |
| `/alarm` | Connect, test or turn off phone alarms |
| `/export` | Download what only the bot holds, as Markdown |

## Running your own

You need a Telegram bot, a Google Cloud OAuth client, Claude, and a server with a public https address.
[docs/setup.md](docs/setup.md) walks through all of it, including Coolify.

## Claude

The bot runs [Claude Code](https://claude.com/claude-code) for each chat turn.

- The **server owner** (`OWNER_TELEGRAM_ID`) can use their own Claude subscription, with a token from
  `claude setup-token`.
- **Anyone else** you allow must use an Anthropic API key. Anthropic's
  [terms](https://code.claude.com/docs/en/legal-and-compliance) don't let an app hold other people's
  subscription logins.

## Privacy and safety

- Only the Telegram IDs in `ALLOWED_TELEGRAM_IDS` get any answer.
- Your messages, and whatever calendar entries or notes are needed to answer them, are sent to Anthropic.
  Voice notes are transcribed on your server. Telegram bot chats are not end-to-end encrypted.
- Google and Claude credentials are encrypted at rest. **Notes and other content are not**: protect the data
  volume and its backups.
- Claude gets no shell and no general file or network access. It can read the files of the current message,
  search the web, and call the bot's tools, which only ever see the current user's data. It cannot fetch pages.
  Text arriving in forwards, files or invitations is still untrusted input to a model; that is why deleting
  needs a button press.

## Limits

- One Google account per person.
- Google Tasks stores a due date but no time; the bot remembers the time itself.
- Changes made directly in Google are noticed within about five minutes.
- Telegram limits downloads to 20 MB.

## License

[MIT](LICENSE)
