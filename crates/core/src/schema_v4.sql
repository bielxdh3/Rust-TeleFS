-- Bytes added to every stored block by encryption (0 = plaintext part).
ALTER TABLE parts ADD COLUMN overhead INTEGER NOT NULL DEFAULT 0;
