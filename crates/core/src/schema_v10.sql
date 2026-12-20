-- In-flight part identities survive a lost response so retries can reconcile remote accepts.
CREATE TABLE upload_attempts(
    upload_id       BLOB PRIMARY KEY CHECK(length(upload_id) = 16),
    publication_id  BLOB NOT NULL CHECK(length(publication_id) = 16),
    node            INTEGER NOT NULL,
    version     INTEGER NOT NULL,
    idx         INTEGER NOT NULL CHECK(idx >= 0),
    offset      INTEGER NOT NULL CHECK(offset >= 0),
    len         INTEGER NOT NULL CHECK(len > 0),
    block_size  INTEGER NOT NULL CHECK(block_size > 0),
    overhead    INTEGER NOT NULL CHECK(overhead >= 0)
);
CREATE INDEX upload_attempts_node ON upload_attempts(node, version, idx);
