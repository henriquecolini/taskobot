-- Categories and calendars become one thing: every ticked calendar the user can edit is a place to put
-- things. Its task list is created when first needed.

ALTER TABLE calendars ADD COLUMN is_main INTEGER NOT NULL DEFAULT 0;
ALTER TABLE calendars ADD COLUMN tasklist_id TEXT;

UPDATE calendars SET tasklist_id = (
  SELECT c.tasklist_id FROM categories c
  WHERE c.user_id = calendars.user_id AND c.calendar_id = calendars.calendar_id
);
DROP TABLE categories;

ALTER TABLE someday RENAME COLUMN category TO calendar;
ALTER TABLE routines RENAME COLUMN category TO calendar;
UPDATE journal SET undo = replace(undo, '"category":', '"calendar":');

UPDATE users SET step = 'starter' WHERE step = 'categories';
-- A running conversation still has the old instructions and tool names.
DELETE FROM sessions;
