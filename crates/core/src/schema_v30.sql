-- "Keep offline" marks. A marked folder covers everything inside it, so the view walks down.
CREATE TABLE offline_pins(node INTEGER PRIMARY KEY REFERENCES nodes(id));
CREATE VIEW pinned_nodes AS
WITH RECURSIVE p(id) AS (
    SELECT n.id FROM offline_pins o JOIN nodes n ON n.id = o.node WHERE n.deleted = 0
    UNION
    SELECT n.id FROM nodes n JOIN p ON n.parent = p.id WHERE n.deleted = 0
)
SELECT id FROM p;
