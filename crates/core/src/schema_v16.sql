-- A process crash during a cache write must not make its reserved blocks uploadable.
ALTER TABLE cache_entries ADD COLUMN write_pending INTEGER NOT NULL DEFAULT 0
    CHECK (write_pending IN (0, 1));
