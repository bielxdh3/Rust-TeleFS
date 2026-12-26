-- The size of every shared document, so that a mostly dead one can be found and rewritten.
CREATE TABLE bundle_documents(
    remote_ref TEXT PRIMARY KEY,
    len INTEGER NOT NULL);
