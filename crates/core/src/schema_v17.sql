CREATE TABLE remote_view_directories (
    node INTEGER PRIMARY KEY REFERENCES nodes(id)
);

CREATE TABLE remote_view_files (
    node INTEGER PRIMARY KEY REFERENCES nodes(id),
    remote_ref TEXT NOT NULL
);
