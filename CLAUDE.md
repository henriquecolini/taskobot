# taskobot

AI secretary on Telegram. Rust (Teloxide, axum, sqlx/SQLite, rmcp); Google Calendar and Tasks hold the
schedule; chat turns run `claude -p` with the bot's own MCP server.

## Commands

```sh
cargo test
cargo clippy --all-targets -- -D warnings && cargo fmt --check
cargo test --test real_claude -- --ignored --nocapture   # real CLI with this machine's login; uses quota
WHISPER_BIN=… SPEECH_SAMPLE=… cargo test --test real_speech -- --ignored   # real ffmpeg + whisper.cpp
docker build -t taskobot .
```

To run locally: copy `.env.example` to `.env`, fill it in, `set -a; . ./.env; set +a; cargo run`.

## Layout

- `src/domain/`: every change goes through here. Telegram handlers, MCP tools and the scheduler are callers.
- `src/telegram/`: commands, buttons, onboarding, and the per-user queue that runs chat turns.
- `src/agent/`: how `claude` is invoked, and the per-turn context and session rotation.
- `src/mcp/`: the tools Claude can call.
- `src/scheduler/`: reminders, briefings, follow-ups; `policy.rs` is pure and unit tested.
- `src/sync.rs`: notices changes made directly in Google.
- `tests/common/`: fake Google, fake Telegram and a fake `claude` that really calls the MCP server.

## Rules that must hold

- Every query is scoped by `user_id`. `tests/flows.rs` checks one user cannot reach another's rows.
- Undo, confirmation and guest checks are enforced in `domain/`, never left to the prompt.
- The agent process gets a cleared environment and `--restricted`; no server secret may reach it. Never add
  `--bare` (it ignores subscription logins) or tools that fetch URLs or run commands.
- Only the owner may store a Claude subscription token.
- Anything containing a secret is intercepted before it is stored or shown to a model.
- An alarm is only set when the user asks (or a preference of theirs says so), and never promised when it cannot ring.
- User-facing text goes in `src/i18n.rs`, in both languages.
- Text Claude wrote is sent with `render::send_markdown`; everything else with `render::send`, so that titles
  containing `*` or `_` stay as typed. Link previews stay off.
- The system prompt is fixed when a session starts: facts that change belong in the per-turn preamble.

## Conventions

- Runtime SQL is not checked at compile time, so a new query needs a test that runs it.
- `tests/sweep.rs` fails if a tool offered to Claude is never called by it.
- Migrations: add a new file; never edit one that may have run somewhere.
- There are no "categories": a ticked, writable calendar is where things go (`src/domain/calendars.rs`).
