//! What a PC has to tell the other PCs sharing its drive (docs/rust/SYNC.md).

mod common;

use common::*;
use telefs_core::volume::{ImportOptions, SyncChange, SyncRecord};

const PART: u64 = 1024;

/// "put /d/f" style summary, with the names behind the uids.
fn names(records: &[SyncRecord]) -> Vec<String> {
    records
        .iter()
        .map(|record| match &record.change {
            SyncChange::Put { name, content, .. } => {
                format!(
                    "put {name}{}",
                    if content.is_some() { " +data" } else { "" }
                )
            }
            SyncChange::Move { name, .. } => format!("move {name}"),
            SyncChange::Delete => "delete".into(),
            SyncChange::Ack => "ack".into(),
        })
        .collect()
}

/// Publish everything pending, numbering the records like the channel would.
fn send_all(fx: &Fx, next: &mut i64) {
    for record in fx.vol.sync_pending().unwrap() {
        *next += 1;
        fx.vol.sync_sent(&record, *next).unwrap();
    }
}

async fn file(fx: &Fx, path: &str, data: &[u8]) {
    let h = fx.put_file(path, data).await;
    fx.vol.close(h).unwrap();
}

#[tokio::test]
async fn a_new_file_is_announced_only_after_its_upload_is_confirmed() {
    let fx = Fx::new(PART, 1 << 20);
    let dir = fx.vol.mkdir("/d").unwrap();
    file(&fx, "/d/f.bin", &pattern(PART as usize + 5)).await;
    assert_eq!(names(&fx.vol.sync_pending().unwrap()), ["put d"]);

    fx.upload_all().await;

    let records = fx.vol.sync_pending().unwrap();
    assert_eq!(names(&records), ["put d", "put f.bin +data"]);
    let SyncChange::Put {
        parent,
        content: Some(content),
        ..
    } = &records[1].change
    else {
        panic!("{records:?}");
    };
    assert_eq!(*parent, records[0].uid);
    assert_eq!(records[0].uid.len(), 32);
    assert_eq!(content.size, PART + 5);
    assert_eq!(content.parts.len(), 2);
    assert!(content.parts.iter().all(|p| !p.remote.is_empty()));
    assert_ne!(dir.id.to_string(), records[0].uid);
}

#[tokio::test]
async fn only_what_changed_since_the_last_record_is_sent() {
    let mut fx = Fx::new(PART, 1 << 20);
    let mut log = 0;
    fx.vol.mkdir("/d").unwrap();
    file(&fx, "/f.bin", b"one").await;
    fx.upload_all().await;
    send_all(&fx, &mut log);
    fx.reopen();
    assert!(fx.vol.sync_pending().unwrap().is_empty(), "nothing changed");

    fx.vol.rename("/f.bin", "/d/g.bin", false).unwrap();
    let moved = fx.vol.sync_pending().unwrap();
    assert_eq!(names(&moved), ["move g.bin"]);
    assert_eq!(moved[0].base, 2, "made on top of the file's put record");
    send_all(&fx, &mut log);

    let h = fx.vol.open_file("/d/g.bin").unwrap();
    fx.vol.write(h, 0, b"two").await.unwrap();
    fx.vol.close(h).unwrap();
    assert!(
        fx.vol.sync_pending().unwrap().is_empty(),
        "not uploaded yet"
    );
    fx.upload_all().await;
    let rewritten = fx.vol.sync_pending().unwrap();
    assert_eq!(names(&rewritten), ["put g.bin +data"]);
    assert_eq!(rewritten[0].base, 3);
    send_all(&fx, &mut log);

    fx.vol.delete("/d/g.bin").unwrap();
    fx.vol.delete("/d").unwrap();
    file(&fx, "/never-sent.bin", b"x").await;
    fx.vol.delete("/never-sent.bin").unwrap();
    let removed = fx.vol.sync_pending().unwrap();
    assert_eq!(names(&removed), ["delete", "delete"]);
    assert_eq!((removed[0].base, removed[1].base), (4, 1), "file first");
    send_all(&fx, &mut log);
    assert!(fx.vol.sync_pending().unwrap().is_empty());
}

/// An imported chat shown as read-only folders belongs to this PC: the others have their own.
#[tokio::test]
async fn read_only_remote_views_are_not_published() {
    use telefs_core::catalog::RemoteViewFile;
    use telefs_core::storage::RemoteRef;

    let fx = Fx::new(PART, 1 << 20);
    let file = |path: &str, size| RemoteViewFile {
        path: path.into(),
        size,
        remote: RemoteRef(format!("chat-{path}")),
    };
    fx.vol
        .replace_readonly_remote_tree(
            "/Channels/news",
            &["photos".to_owned()],
            &[file("photos/a.jpg", 10), file("empty.txt", 0)],
        )
        .unwrap();

    let pending = fx.vol.sync_pending().unwrap();

    assert!(pending.is_empty(), "{:?}", names(&pending));
}

/// A folder another PC made under the view's name goes beside it; the view is not renamed.
#[tokio::test]
async fn a_remote_view_keeps_its_name_when_another_pc_uses_it() {
    let (a, b) = (Fx::new(PART, 1 << 20), Fx::new(PART, 1 << 20));
    b.vol
        .replace_readonly_remote_tree("/Channels", &[], &[])
        .unwrap();
    a.vol.mkdir("/Channels").unwrap();

    for record in a.vol.sync_pending().unwrap() {
        b.vol.sync_merge(&record, 1, "A", "B").unwrap();
    }

    let mut names: Vec<_> = b
        .vol
        .list("/")
        .unwrap()
        .into_iter()
        .map(|n| (n.name, n.readonly))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            ("Channels".to_owned(), true),
            ("Channels (conflict from A)".to_owned(), false)
        ]
    );
}

fn ram() -> Fx {
    let mut cfg = common::config(PART, 1 << 20);
    cfg.memory_staging = true;
    Fx::with_config(cfg)
}

#[tokio::test]
async fn a_new_file_lost_with_ram_is_never_announced_as_empty() {
    let mut fx = ram();
    let open = fx.vol.create("/open.bin").unwrap();
    fx.vol.write(open, 0, b"half").await.unwrap();
    let closed = fx.vol.create("/closed.bin").unwrap();
    fx.vol.write(closed, 0, b"whole").await.unwrap();
    fx.vol.close(closed).unwrap();
    let empty = fx.vol.create("/empty.bin").unwrap();
    fx.vol.close(empty).unwrap();
    fx.reopen();
    assert_eq!(
        names(&fx.vol.sync_pending().unwrap()),
        ["put empty.bin +data"]
    );

    let mut log = 0;
    send_all(&fx, &mut log);

    // saved again over the shell, as an empty file: now it is what the user wants
    let h = fx.vol.open_file("/open.bin").unwrap();
    fx.vol.truncate(h, 0).await.unwrap();
    fx.vol.close(h).unwrap();
    assert_eq!(
        names(&fx.vol.sync_pending().unwrap()),
        ["put open.bin +data"]
    );
}

#[tokio::test]
async fn a_file_being_created_is_not_announced_as_empty() {
    let mut fx = Fx::new(PART, 1 << 20);
    let h = fx.vol.create("/new.bin").unwrap();
    // nothing written yet, and another program looks at it and lets go
    let other = fx.vol.open_file("/new.bin").unwrap();
    fx.vol.close(other).unwrap();
    assert!(fx.vol.sync_pending().unwrap().is_empty());

    fx.vol.write(h, 0, b"data").await.unwrap();
    assert!(fx.vol.sync_pending().unwrap().is_empty());

    // never written, never closed: a crash does not turn it into an empty file either
    fx.vol.create("/dead.bin").unwrap();
    fx.reopen();
    let other = fx.vol.open_file("/dead.bin").unwrap();
    fx.vol.close(other).unwrap();
    assert!(fx.vol.sync_pending().unwrap().is_empty());
}

#[test]
fn an_empty_file_is_announced_once_the_handle_that_made_it_is_done() {
    let fx = Fx::new(PART, 1 << 20);
    let h = fx.vol.create("/empty.bin").unwrap();
    let other = fx.vol.open_file("/empty.bin").unwrap();
    fx.vol.finish_writes(h).unwrap(); // the application closed it
    fx.vol.abandon(other).unwrap(); // another program still had it at a forced unmount
    assert_eq!(
        names(&fx.vol.sync_pending().unwrap()),
        ["put empty.bin +data"]
    );
}

#[tokio::test]
async fn discarding_a_never_published_file_does_not_announce_it_as_empty() {
    let mut fx = Fx::new(PART, 1 << 20);
    let h = fx.vol.create("/f.bin").unwrap();
    fx.vol.write(h, 0, b"half").await.unwrap();
    fx.reopen();
    fx.vol.resolve_unverified("/f.bin", false).unwrap();
    assert!(fx.vol.sync_pending().unwrap().is_empty());
    let h = fx.vol.open_file("/f.bin").unwrap();
    fx.vol.close(h).unwrap();
    assert!(fx.vol.sync_pending().unwrap().is_empty());

    // saved over it as an empty file: that one is wanted
    let h = fx.vol.open_file("/f.bin").unwrap();
    fx.vol.truncate(h, 0).await.unwrap();
    assert!(fx.vol.sync_pending().unwrap().is_empty());
    fx.vol.close(h).unwrap();
    assert_eq!(names(&fx.vol.sync_pending().unwrap()), ["put f.bin +data"]);
}

#[tokio::test]
async fn a_file_being_imported_is_not_announced_as_empty() {
    let fx = Fx::new(PART, 1 << 20);
    let src = fx.dir.path().join("src.bin");
    std::fs::write(&src, pattern(PART as usize * 3)).unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (vol, during) = (fx.vol.clone(), seen.clone());
    let opts = ImportOptions {
        // a sync pass while the parts are on their way
        progress: Some(std::sync::Arc::new(move |_, _| {
            during
                .lock()
                .unwrap()
                .extend(names(&vol.sync_pending().unwrap()));
        })),
        ..ImportOptions::default()
    };
    fx.vol.import_file(&src, "/f.bin", &opts).await.unwrap();
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new());
    assert_eq!(names(&fx.vol.sync_pending().unwrap()), ["put f.bin +data"]);

    // an empty source is a wanted empty file once the import is done
    std::fs::write(&src, b"").unwrap();
    fx.vol.import_file(&src, "/empty.bin", &opts).await.unwrap();
    assert_eq!(
        names(&fx.vol.sync_pending().unwrap()),
        ["put f.bin +data", "put empty.bin +data"]
    );
}
