//! A part is deleted only once every other PC has seen why it became unused
//! (docs/rust/SYNC.md).

mod common;

use common::*;
use telefs_core::volume::{SyncRecord, Volume};

const PART: u64 = 1024;

struct Pcs {
    a: Fx,
    _dir: tempfile::TempDir,
    b: Vol,
    revision: i64,
}

/// Publish everything `from` has (its ack last) and let `to` read it.
async fn send(from: &Vol, to: &Vol, name: &str, revision: &mut i64) {
    from.run_uploads(2).await.unwrap();
    let mut post = |record: SyncRecord| {
        *revision += 1;
        from.sync_sent(&record, *revision).unwrap();
        from.sync_read_own(&record, *revision).unwrap();
        to.sync_merge(&record, *revision, name, "other").unwrap();
    };
    loop {
        let pending = from.sync_pending().unwrap();
        if pending.is_empty() {
            break;
        }
        pending.into_iter().for_each(&mut post);
    }
    from.sync_ack(name).unwrap().into_iter().for_each(post);
}

async fn write(vol: &Vol, path: &str, data: &[u8]) {
    let h = match vol.open_file(path) {
        Ok(h) => h,
        Err(_) => vol.create(path).unwrap(),
    };
    vol.truncate(h, 0).await.unwrap();
    vol.write(h, 0, data).await.unwrap();
    vol.close(h).unwrap();
}

impl Pcs {
    /// Both PCs share `/f`, and each has acked it.
    async fn new() -> Self {
        let a = Fx::new(PART, 1 << 20);
        let dir = tempfile::tempdir().unwrap();
        let b = Volume::open(&dir.path().join("vol"), a.storage.clone(), a.cfg.clone()).unwrap();
        let mut pcs = Self {
            a,
            _dir: dir,
            b,
            revision: 0,
        };
        write(&pcs.a.vol, "/f", &pattern(100)).await;
        pcs.a_sends().await;
        pcs.b_sends().await;
        pcs
    }

    async fn a_sends(&mut self) {
        send(&self.a.vol, &self.b, "A", &mut self.revision).await;
    }

    async fn b_sends(&mut self) {
        send(&self.b, &self.a.vol, "B", &mut self.revision).await;
    }

    /// Rewrite `/f` on A and publish it; returns what the storage then holds.
    async fn rewrite(&mut self) -> usize {
        write(&self.a.vol, "/f", &pattern(200)).await;
        self.a.vol.run_uploads(2).await.unwrap();
        for record in self.a.vol.sync_pending().unwrap() {
            self.revision += 1;
            self.a.vol.sync_sent(&record, self.revision).unwrap();
            self.b.sync_merge(&record, self.revision, "A", "B").unwrap();
        }
        assert!(self.a.vol.sync_pending().unwrap().is_empty());
        self.a.storage.part_count()
    }

    async fn a_deletes_what_it_may(&self) -> usize {
        self.a.vol.process_deletions(100).await.unwrap();
        self.a.storage.part_count()
    }
}

#[tokio::test]
async fn a_replaced_part_waits_for_the_other_pc_to_ack_it() {
    let mut pcs = Pcs::new().await;
    let held = pcs.rewrite().await;
    assert_eq!(pcs.a_deletes_what_it_may().await, held, "B has not acked");

    pcs.b_sends().await;

    assert_eq!(pcs.a_deletes_what_it_may().await, held - 1);
}

#[tokio::test]
async fn a_removed_pc_no_longer_holds_deletions_back() {
    let mut pcs = Pcs::new().await;
    let held = pcs.rewrite().await;
    assert_eq!(pcs.a_deletes_what_it_may().await, held);

    pcs.a.vol.sync_forget_device("B").unwrap();

    assert_eq!(pcs.a_deletes_what_it_may().await, held - 1);
}

#[tokio::test]
async fn acks_do_not_answer_each_other_and_wait_for_idle_uploads() {
    let mut pcs = Pcs::new().await;
    let settled = pcs.revision;
    pcs.a_sends().await;
    pcs.b_sends().await;
    assert_eq!(pcs.revision, settled, "nothing new to say");

    pcs.rewrite().await;
    // B may be about to reference a part; it acks only once its uploads are done
    write(&pcs.b, "/busy", &pattern(10)).await;
    assert!(pcs.b.sync_ack("B").unwrap().is_none());

    pcs.b_sends().await;

    assert!(
        pcs.revision > settled + 1,
        "B published its file and then its ack"
    );
}

#[tokio::test]
async fn ack_stops_at_the_read_cursor_when_another_pc_publishes_mid_pass() {
    let a = Fx::new(PART, 1 << 20);
    let dir = tempfile::tempdir().unwrap();
    let b = Volume::open(&dir.path().join("vol"), a.storage.clone(), a.cfg.clone()).unwrap();

    write(&a.vol, "/f", &pattern(100)).await;
    a.upload_all().await;
    let initial = a.vol.sync_pending().unwrap().pop().unwrap();
    a.vol.sync_sent(&initial, 1).unwrap();
    b.sync_merge(&initial, 1, "A", "B").unwrap();
    a.vol.sync_read_own(&initial, 1).unwrap();
    assert_eq!(a.vol.sync_position().unwrap(), 1);

    // A has finished reading its batch. B publishes before A publishes its local edit.
    write(&b, "/f", &pattern(200)).await;
    b.run_uploads(2).await.unwrap();
    let b_edit = b.sync_pending().unwrap().pop().unwrap();
    b.sync_sent(&b_edit, 2).unwrap();

    write(&a.vol, "/f", &pattern(300)).await;
    a.upload_all().await;
    let a_edit = a.vol.sync_pending().unwrap().pop().unwrap();
    a.vol.sync_sent(&a_edit, 3).unwrap();

    let ack = a.vol.sync_ack("A").unwrap().unwrap();
    assert_eq!(ack.base, 1, "A has not read B's revision 2");
}

#[test]
fn an_older_own_record_cannot_rewind_the_sync_position() {
    let fx = Fx::new(PART, 1 << 20);
    fx.vol.sync_skip(-1).unwrap();
    assert_eq!(fx.vol.sync_position().unwrap(), 0);
    fx.vol.sync_skip(2).unwrap();

    let older = SyncRecord {
        uid: "A".into(),
        base: 0,
        change: telefs_core::volume::SyncChange::Ack,
    };
    fx.vol.sync_read_own(&older, 1).unwrap();
    fx.vol.sync_skip(0).unwrap();

    assert_eq!(fx.vol.sync_position().unwrap(), 2);
}

#[test]
fn an_older_sent_ack_cannot_rewind_the_acknowledged_position() {
    let fx = Fx::new(PART, 1 << 20);
    fx.vol.sync_skip(5).unwrap();
    let seen_record = SyncRecord {
        uid: "A".into(),
        base: 0,
        change: telefs_core::volume::SyncChange::Delete,
    };
    fx.vol.sync_sent(&seen_record, 5).unwrap();

    let latest_ack = SyncRecord {
        uid: "A".into(),
        base: 5,
        change: telefs_core::volume::SyncChange::Ack,
    };
    fx.vol.sync_sent(&latest_ack, 6).unwrap();
    let older_ack = SyncRecord {
        base: 3,
        ..latest_ack
    };
    fx.vol.sync_sent(&older_ack, 7).unwrap();

    assert!(fx.vol.sync_ack("A").unwrap().is_none());
}
