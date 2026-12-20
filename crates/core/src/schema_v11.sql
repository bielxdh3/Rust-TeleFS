-- Distinguish a journal row durable before dispatch from a remote publication whose outcome
-- may be uncertain. Existing rows predate this distinction and must be reconciled conservatively.
ALTER TABLE upload_attempts
    ADD COLUMN dispatched INTEGER NOT NULL DEFAULT 1 CHECK(dispatched IN (0, 1));
