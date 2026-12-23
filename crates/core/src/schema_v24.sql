-- Running total of the live files' sizes: Windows asks for it on every free-space query.
CREATE TABLE usage(id INTEGER PRIMARY KEY CHECK (id = 1), bytes INTEGER NOT NULL);
INSERT INTO usage(id, bytes)
    SELECT 1, COALESCE(SUM(size), 0) FROM nodes WHERE kind = 1 AND deleted = 0;
CREATE TRIGGER nodes_used_insert AFTER INSERT ON nodes WHEN NEW.kind = 1 AND NEW.deleted = 0
BEGIN
    UPDATE usage SET bytes = bytes + NEW.size WHERE id = 1;
END;
CREATE TRIGGER nodes_used_update AFTER UPDATE OF size, deleted ON nodes WHEN NEW.kind = 1
BEGIN
    UPDATE usage SET bytes = bytes + NEW.size * (NEW.deleted = 0) - OLD.size * (OLD.deleted = 0)
    WHERE id = 1;
END;
CREATE TRIGGER nodes_used_delete AFTER DELETE ON nodes WHEN OLD.kind = 1 AND OLD.deleted = 0
BEGIN
    UPDATE usage SET bytes = bytes - OLD.size WHERE id = 1;
END;
