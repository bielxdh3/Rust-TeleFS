use super::*;
use crate::error::{CoreError, ErrorKind};

fn setup() -> (tempfile::TempDir, Catalog, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("c.db")).unwrap();
    (dir, Catalog::new(db.clone()), db)
}

fn kind<T: std::fmt::Debug>(r: Result<T>) -> ErrorKind {
    r.unwrap_err().kind()
}

/// Regression: every refresh rewrote every entry of an imported chat, holding the catalog's
/// writer for as long as that took.
#[test]
fn applying_an_unchanged_remote_tree_writes_nothing() {
    let (_d, cat, db) = setup();
    let files = [RemoteViewFile {
        path: "Documents/a.pdf".into(),
        size: 3,
        remote: RemoteRef("r1".into()),
    }];
    let apply = || {
        cat.replace_readonly_remote_tree("/Channels/c", &["Documents".into()], &files)
            .unwrap();
    };
    let changes = || {
        db.with(|c| Ok(c.query_row("SELECT total_changes()", [], |r| r.get::<_, i64>(0))?))
            .unwrap()
    };
    apply();
    let before = changes();
    apply();
    assert_eq!(changes(), before);
}

/// Regression: Explorer asks this for every entry it lists, and waited behind a refresh.
#[test]
fn a_remote_view_is_recognised_while_a_write_is_in_progress() {
    let (_d, cat, db) = setup();
    cat.replace_readonly_remote_tree("/Channels/c", &[], &[])
        .unwrap();
    let node = cat
        .lookup(cat.lookup(ROOT_ID, "Channels").unwrap().id, "c")
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    db.tx(|_| {
        let cat = cat.clone();
        std::thread::spawn(move || tx.send(cat.in_remote_view(&node).unwrap()));
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(true)
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn the_used_size_is_answered_while_a_write_is_in_progress() {
    let (_d, cat, db) = setup();
    let (tx, rx) = std::sync::mpsc::channel();
    db.tx(|_| {
        let cat = cat.clone();
        std::thread::spawn(move || tx.send(cat.used_bytes().unwrap()));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(10)), Ok(0));
        Ok(())
    })
    .unwrap();
}

#[test]
fn mkdir_create_lookup_list_stat() {
    let (_d, cat, _) = setup();
    let docs = cat.mkdir(ROOT_ID, "Docs").unwrap();
    let f = cat.create(docs.id, "a.txt").unwrap();
    assert_eq!(
        (docs.kind, f.kind, f.size, f.version),
        (NodeKind::Dir, NodeKind::File, 0, 0)
    );
    assert_eq!(cat.lookup(docs.id, "A.TXT").unwrap().id, f.id);
    assert_eq!(cat.get(f.id).unwrap().name, "a.txt");
    cat.create(docs.id, "b.txt").unwrap();
    let names: Vec<_> = cat
        .list(docs.id)
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert_eq!(names, ["a.txt", "b.txt"]);
    let p = VPath::parse("/docs/a.txt").unwrap();
    assert_eq!(cat.resolve(&p).unwrap().id, f.id);
    let (parent, leaf) = cat.resolve_parent(&p).unwrap();
    assert_eq!((parent.id, leaf.as_str()), (docs.id, "a.txt"));
    assert_eq!(cat.resolve(&VPath::root()).unwrap().id, ROOT_ID);
}

#[test]
fn every_node_gets_its_own_uid_that_survives_a_rename() {
    let (_d, cat, _) = setup();
    let dir = cat.mkdir(ROOT_ID, "d").unwrap();
    let f = cat.create(ROOT_ID, "f").unwrap();
    let uid = cat.uid(f.id).unwrap();
    assert_eq!(uid.len(), 32);
    assert_ne!(uid, cat.uid(dir.id).unwrap());
    // ids and creation times can match across PCs, so a new uid must not depend on them
    let (_d2, other, _) = setup();
    other.mkdir(ROOT_ID, "d").unwrap();
    let twin = other.create(ROOT_ID, "f").unwrap();
    assert_eq!(twin.id, f.id);
    assert_ne!(other.uid(twin.id).unwrap(), uid);

    cat.rename(f.id, dir.id, "g", false).unwrap();

    assert_eq!(cat.uid(f.id).unwrap(), uid);
    assert_eq!(cat.by_uid(&uid).unwrap().id, f.id);
    cat.delete(f.id).unwrap();
    assert_eq!(kind(cat.by_uid(&uid)), ErrorKind::NotFound);
}

#[test]
fn names_collide_by_case_but_display_keeps_case() {
    let (_d, cat, _) = setup();
    cat.create(ROOT_ID, "Report.TXT").unwrap();
    assert_eq!(
        kind(cat.create(ROOT_ID, "report.txt")),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(cat.mkdir(ROOT_ID, "REPORT.txt")),
        ErrorKind::AlreadyExists
    );
    assert_eq!(cat.list(ROOT_ID).unwrap()[0].name, "Report.TXT");
}

#[test]
fn rejects_invalid_names_and_bad_parents() {
    let (_d, cat, _) = setup();
    assert_eq!(kind(cat.create(ROOT_ID, "CON")), ErrorKind::InvalidName);
    assert_eq!(kind(cat.mkdir(ROOT_ID, "a:b")), ErrorKind::InvalidName);
    let f = cat.create(ROOT_ID, "f").unwrap();
    assert_eq!(kind(cat.create(f.id, "x")), ErrorKind::NotADirectory);
    assert_eq!(kind(cat.list(f.id)), ErrorKind::NotADirectory);
    assert_eq!(kind(cat.create(9999, "x")), ErrorKind::NotFound);
    assert_eq!(kind(cat.lookup(ROOT_ID, "missing")), ErrorKind::NotFound);
}

#[test]
fn delete_is_a_tombstone_and_ids_are_never_reused() {
    let (_d, cat, _) = setup();
    let a = cat.create(ROOT_ID, "a").unwrap();
    cat.delete(a.id).unwrap();
    assert_eq!(kind(cat.get(a.id)), ErrorKind::NotFound);
    assert_eq!(kind(cat.lookup(ROOT_ID, "a")), ErrorKind::NotFound);
    let again = cat.create(ROOT_ID, "a").unwrap();
    assert!(again.id > a.id);
    assert_eq!(kind(cat.delete(a.id)), ErrorKind::NotFound);
}

#[test]
fn non_empty_directory_cannot_be_deleted_and_root_is_protected() {
    let (_d, cat, _) = setup();
    let d = cat.mkdir(ROOT_ID, "d").unwrap();
    let f = cat.create(d.id, "f").unwrap();
    assert_eq!(kind(cat.delete(d.id)), ErrorKind::NotEmpty);
    cat.delete(f.id).unwrap();
    cat.delete(d.id).unwrap();
    assert_eq!(kind(cat.delete(ROOT_ID)), ErrorKind::InvalidMove);
}

#[test]
fn rename_moves_and_allows_case_only_change() {
    let (_d, cat, _) = setup();
    let a = cat.mkdir(ROOT_ID, "a").unwrap();
    let f = cat.create(ROOT_ID, "file.txt").unwrap();
    let moved = cat.rename(f.id, a.id, "file.txt", false).unwrap();
    assert_eq!((moved.id, moved.parent), (f.id, Some(a.id)));
    let cased = cat.rename(f.id, a.id, "FILE.txt", false).unwrap();
    assert_eq!(cased.name, "FILE.txt");
    assert_eq!(cat.lookup(a.id, "file.txt").unwrap().name, "FILE.txt");
}

#[test]
fn rename_collisions_and_replace_semantics() {
    let (_d, cat, _) = setup();
    let a = cat.create(ROOT_ID, "a").unwrap();
    let b = cat.create(ROOT_ID, "b").unwrap();
    let dir = cat.mkdir(ROOT_ID, "dir").unwrap();
    assert_eq!(
        kind(cat.rename(a.id, ROOT_ID, "B", false)),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(cat.rename(a.id, ROOT_ID, "dir", true)),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(cat.rename(dir.id, ROOT_ID, "a", true)),
        ErrorKind::AlreadyExists
    );
    let r = cat.rename(a.id, ROOT_ID, "b", true).unwrap();
    assert_eq!(r.id, a.id);
    assert_eq!(
        kind(cat.get(b.id)),
        ErrorKind::NotFound,
        "replaced file is tombstoned"
    );
    assert_eq!(cat.lookup(ROOT_ID, "b").unwrap().id, a.id);
    assert_eq!(kind(cat.lookup(ROOT_ID, "a")), ErrorKind::NotFound);
}

#[test]
fn rename_replace_preserves_a_readonly_destination() {
    let (_d, cat, _) = setup();
    let source = cat.create(ROOT_ID, "source").unwrap();
    let destination = cat.create(ROOT_ID, "destination").unwrap();
    cat.set_readonly(destination.id, true).unwrap();

    assert_eq!(
        kind(cat.rename_replacing(source.id, ROOT_ID, "destination", true)),
        ErrorKind::InvalidMove
    );
    assert_eq!(cat.get(source.id).unwrap().name, "source");
    assert!(cat.get(destination.id).unwrap().readonly);
    assert_eq!(cat.lookup(ROOT_ID, "source").unwrap().id, source.id);
    assert_eq!(
        cat.lookup(ROOT_ID, "destination").unwrap().id,
        destination.id
    );
}

#[test]
fn directory_cannot_move_into_its_own_subtree() {
    let (_d, cat, _) = setup();
    let a = cat.mkdir(ROOT_ID, "a").unwrap();
    let b = cat.mkdir(a.id, "b").unwrap();
    let c = cat.mkdir(b.id, "c").unwrap();
    assert_eq!(
        kind(cat.rename(a.id, c.id, "a", false)),
        ErrorKind::InvalidMove
    );
    assert_eq!(
        kind(cat.rename(a.id, a.id, "a2", false)),
        ErrorKind::InvalidMove
    );
    assert_eq!(
        kind(cat.rename(ROOT_ID, a.id, "r", false)),
        ErrorKind::InvalidMove
    );
    cat.rename(c.id, ROOT_ID, "c", false).unwrap();
    cat.rename(a.id, ROOT_ID, "a", false).unwrap();
}

#[test]
fn rename_into_a_file_or_missing_parent_fails() {
    let (_d, cat, _) = setup();
    let f = cat.create(ROOT_ID, "f").unwrap();
    let g = cat.create(ROOT_ID, "g").unwrap();
    assert_eq!(
        kind(cat.rename(g.id, f.id, "g", false)),
        ErrorKind::NotADirectory
    );
    assert_eq!(
        kind(cat.rename(g.id, 9999, "g", false)),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(cat.rename(9999, ROOT_ID, "x", false)),
        ErrorKind::NotFound
    );
}

#[test]
fn set_size_updates_stat() {
    let (_d, cat, _) = setup();
    let f = cat.create(ROOT_ID, "f").unwrap();
    cat.set_size(f.id, 123).unwrap();
    let n = cat.get(f.id).unwrap();
    assert_eq!(n.size, 123);
    assert!(n.mtime_ms >= f.mtime_ms);
}

#[test]
fn failed_multi_step_mutation_leaves_no_trace() {
    let (_d, cat, db) = setup();
    let r: Result<()> = db.tx(|c| {
        super::mkdir(c, ROOT_ID, "half")?;
        super::create(c, ROOT_ID, "done")?;
        Err(CoreError::Cancelled)
    });
    assert!(r.is_err());
    assert!(cat.list(ROOT_ID).unwrap().is_empty());
}

#[test]
fn catalog_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.db");
    let id = {
        let cat = Catalog::new(Db::open(&path).unwrap());
        let d = cat.mkdir(ROOT_ID, "d").unwrap();
        cat.create(d.id, "f").unwrap().id
    };
    let cat = Catalog::new(Db::open(&path).unwrap());
    assert_eq!(cat.resolve(&VPath::parse("/d/f").unwrap()).unwrap().id, id);
}

#[test]
fn rename_reports_the_node_it_actually_replaced() {
    let (_d, cat, _) = setup();
    let a = cat.create(ROOT_ID, "a").unwrap();
    let b = cat.create(ROOT_ID, "b").unwrap();
    let (moved, replaced) = cat.rename_replacing(a.id, ROOT_ID, "B", true).unwrap();
    assert_eq!((moved.id, replaced), (a.id, Some(b.id)));
    let (_, replaced) = cat.rename_replacing(a.id, ROOT_ID, "b", true).unwrap();
    assert_eq!(replaced, None, "case-only rename replaces nothing");
    let c = cat.create(ROOT_ID, "c").unwrap();
    let (_, replaced) = cat.rename_replacing(c.id, ROOT_ID, "d", false).unwrap();
    assert_eq!(replaced, None);
}

#[test]
fn used_bytes_follows_every_change_of_the_stored_files() {
    let (_d, cat, db) = setup();
    assert_eq!(cat.used_bytes().unwrap(), 0);
    let docs = cat.mkdir(ROOT_ID, "Docs").unwrap();
    let a = cat.create(docs.id, "a").unwrap();
    let b = cat.create(docs.id, "b").unwrap();
    cat.set_size(a.id, 700).unwrap();
    cat.set_size(b.id, 5 << 40).unwrap();
    assert_eq!(cat.used_bytes().unwrap(), 700 + (5 << 40));
    cat.set_size(a.id, 100).unwrap();
    assert_eq!(cat.used_bytes().unwrap(), 100 + (5 << 40));
    cat.rename(a.id, docs.id, "b", true).unwrap();
    assert_eq!(cat.used_bytes().unwrap(), 100, "the replaced file is gone");
    cat.delete(a.id).unwrap();
    assert_eq!(cat.used_bytes().unwrap(), 0);
    // The counter is read, not recomputed from the nodes.
    db.with(|c| {
        c.execute("UPDATE usage SET bytes = 42", [])?;
        Ok(())
    })
    .unwrap();
    assert_eq!(cat.used_bytes().unwrap(), 42);
}
