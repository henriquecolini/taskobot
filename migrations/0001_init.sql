-- Every user-owned table carries user_id; every query filters on it.

CREATE TABLE users (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  telegram_id INTEGER NOT NULL UNIQUE,
  chat_id INTEGER NOT NULL,
  name TEXT NOT NULL DEFAULT '',
  lang TEXT NOT NULL DEFAULT 'en',
  timezone TEXT NOT NULL DEFAULT 'UTC',
  step TEXT NOT NULL DEFAULT 'language',
  settings TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL
);

CREATE TABLE credentials (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  data BLOB NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (user_id, kind)
);

CREATE TABLE oauth_states (
  state_hash TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  expires_at INTEGER NOT NULL
);

CREATE TABLE categories (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name TEXT NOT NULL COLLATE NOCASE,
  calendar_id TEXT NOT NULL,
  tasklist_id TEXT NOT NULL,
  UNIQUE (user_id, name)
);

CREATE TABLE calendars (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  calendar_id TEXT NOT NULL,
  summary TEXT NOT NULL,
  selected INTEGER NOT NULL DEFAULT 0,
  writable INTEGER NOT NULL DEFAULT 0,
  synced INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, calendar_id)
);

-- Last seen state of upcoming events, used only to notice changes made outside the bot.
CREATE TABLE events_cache (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  calendar_id TEXT NOT NULL,
  event_id TEXT NOT NULL,
  title TEXT NOT NULL,
  start_ts INTEGER NOT NULL,
  end_ts INTEGER NOT NULL,
  all_day INTEGER NOT NULL,
  PRIMARY KEY (user_id, calendar_id, event_id)
);

-- What Google can't hold about an event or task.
CREATE TABLE item_meta (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  container_id TEXT NOT NULL,
  item_id TEXT NOT NULL,
  due_time TEXT,
  offsets TEXT NOT NULL DEFAULT '[]',
  persistent INTEGER NOT NULL DEFAULT 0,
  checkin INTEGER NOT NULL DEFAULT 0,
  routine_id INTEGER,
  PRIMARY KEY (user_id, kind, item_id)
);

CREATE TABLE reminders (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  container_id TEXT,
  item_id TEXT,
  title TEXT NOT NULL,
  -- Start (event) or due (task) of the subject, and how long before it to fire.
  subject_ts INTEGER,
  offset_min INTEGER,
  fire_at INTEGER NOT NULL,
  persistent INTEGER NOT NULL DEFAULT 0,
  attempts INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'pending'
);
CREATE INDEX reminders_due ON reminders (status, fire_at);
CREATE UNIQUE INDEX reminders_subject ON reminders (user_id, kind, item_id, offset_min)
  WHERE kind IN ('event', 'task', 'tentative', 'checkin', 'waiting');

CREATE TABLE someday (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  notes TEXT NOT NULL DEFAULT '',
  category TEXT NOT NULL DEFAULT '',
  window_start TEXT NOT NULL,
  window_end TEXT NOT NULL,
  window_label TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'open',
  surfaced INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE waiting (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  what TEXT NOT NULL,
  who TEXT NOT NULL DEFAULT '',
  follow_up TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'open'
);

CREATE TABLE routines (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  category TEXT NOT NULL,
  mode TEXT NOT NULL,
  every INTEGER NOT NULL,
  unit TEXT NOT NULL,
  anchor TEXT NOT NULL,
  next_due TEXT NOT NULL,
  last_done TEXT,
  tasklist_id TEXT,
  task_id TEXT,
  active INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE notes (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  -- Attached files as JSON: [{"stored": ..., "name": ...}]
  files TEXT NOT NULL DEFAULT '[]',
  updated_at INTEGER NOT NULL
);
CREATE VIRTUAL TABLE notes_fts USING fts5(title, body, content='notes', content_rowid='id', tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER notes_ai AFTER INSERT ON notes BEGIN
  INSERT INTO notes_fts(rowid, title, body) VALUES (new.id, new.title, new.body);
END;
CREATE TRIGGER notes_ad AFTER DELETE ON notes BEGIN
  INSERT INTO notes_fts(notes_fts, rowid, title, body) VALUES ('delete', old.id, old.title, old.body);
END;
CREATE TRIGGER notes_au AFTER UPDATE ON notes BEGIN
  INSERT INTO notes_fts(notes_fts, rowid, title, body) VALUES ('delete', old.id, old.title, old.body);
  INSERT INTO notes_fts(rowid, title, body) VALUES (new.id, new.title, new.body);
END;

CREATE TABLE people (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name TEXT NOT NULL COLLATE NOCASE,
  relation TEXT NOT NULL DEFAULT '',
  details TEXT NOT NULL DEFAULT '',
  birthday TEXT NOT NULL DEFAULT '',
  UNIQUE (user_id, name)
);

CREATE TABLE list_items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  list TEXT NOT NULL COLLATE NOCASE,
  text TEXT NOT NULL,
  done INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE preferences (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  text TEXT NOT NULL
);

-- Every change, with what is needed to reverse it.
CREATE TABLE journal (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  turn TEXT NOT NULL,
  summary TEXT NOT NULL,
  undo TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  undone INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX journal_turn ON journal (user_id, turn);

-- Changes that only a button press may execute.
CREATE TABLE pending_actions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  turn TEXT NOT NULL,
  summary TEXT NOT NULL,
  action TEXT NOT NULL,
  expires_at INTEGER NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending'
);

-- Recent conversation, for context when a Claude session is replaced.
CREATE TABLE messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  text TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

-- Incoming messages waiting for the agent, kept so a failed turn can be retried.
CREATE TABLE inbox (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  text TEXT NOT NULL,
  files TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL DEFAULT 'queued',
  created_at INTEGER NOT NULL
);

CREATE TABLE sessions (
  user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL,
  turns INTEGER NOT NULL,
  last_used INTEGER NOT NULL
);

-- Once-per-period markers (daily briefing, weekly review, backups, warnings).
CREATE TABLE runs (
  user_id INTEGER NOT NULL,
  kind TEXT NOT NULL,
  period TEXT NOT NULL,
  PRIMARY KEY (user_id, kind, period)
);
