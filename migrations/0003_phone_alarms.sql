-- Reminders that also ring the phone through Pushover.
ALTER TABLE reminders ADD COLUMN alarm INTEGER NOT NULL DEFAULT 0;
-- Set while a Pushover emergency alert is out, so it can be cancelled.
ALTER TABLE reminders ADD COLUMN receipt TEXT;
-- JSON array of minutes before the start at which to ring.
ALTER TABLE item_meta ADD COLUMN alarms TEXT NOT NULL DEFAULT '[]';
-- So that conversations pick up the new instructions.
DELETE FROM sessions;
