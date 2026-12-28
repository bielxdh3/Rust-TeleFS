//! Direct import: upload a file (or a folder) straight from where it lives.
//!
//! The source is read part by part and streamed to the remote, so nothing is copied to the
//! local disk beyond the catalog journal. Because the source is not ours, every part is
//! checked against the file changing underneath the transfer: the size and modification time
//! are compared before and after each part, and the part is read once more and its hashes are
//! compared with what was sent. A part that does not match is sent again; a source that keeps
//! changing, moves or disappears fails the import with [`CoreError::SourceChanged`]. Nothing
//! is published (the catalog still shows the previous content) unless every part matched.

use super::*;
use crate::queue::JobState;
use std::fs::File;
use std::path::PathBuf;
use std::time::SystemTime;

/// How many times one part is sent again after the source changed or the network failed.
const PART_ATTEMPTS: u32 = 4;
const IMPORT_PART_WINDOW: usize = 2;

/// Holds a file against writes and truncations while an import replaces it (F15). The flag is set
/// and cleared under the file's node lock, so a write that made the file dirty first is seen by
/// the import's busy check.
struct ImportingHold {
    guard: Arc<Mutex<NodeState>>,
}

impl ImportingHold {
    fn new(guard: &Arc<Mutex<NodeState>>) -> Self {
        lock(guard).importing = true;
        Self {
            guard: guard.clone(),
        }
    }
}

impl Drop for ImportingHold {
    fn drop(&mut self) {
        lock(&self.guard).importing = false;
    }
}

#[derive(Clone, Default)]
pub struct ImportOptions {
    /// Stops the import at once: while waiting for an upload slot, during a part's transfer and
    /// during its retry backoff. A part interrupted in flight keeps its journal entry, so the
    /// reconciliation pass settles whatever the remote accepted.
    pub cancel: CancellationToken,
    /// Keep what a failed or killed import sent, and skip it when the same content is imported
    /// again. Cancelling still removes it.
    pub resume: bool,
    /// Cancelled before `cancel` to pause: what was sent is then kept.
    pub pause: CancellationToken,
    /// Replace an existing file of the same name that has no unconfirmed changes.
    pub replace: bool,
    /// Called after every confirmed part with `(bytes of this file sent, size of the file)`.
    pub progress: Option<Arc<dyn Fn(u64, u64) + Send + Sync>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub files: u64,
    pub bytes: u64,
    pub parts: u64,
    /// Parts sent again because the source changed or the network failed.
    pub resent_parts: u64,
}

/// What the source looked like when the import began.
#[derive(Clone)]
struct Stamp {
    /// `None` for a source known only by its open file.
    path: Option<PathBuf>,
    len: u64,
    modified: Option<SystemTime>,
}

struct ImportedPart {
    idx: u32,
    offset: u64,
    len: u64,
    remote: RemoteRef,
    hashes: PartHashes,
    upload_id: UploadId,
    /// Where an encrypted part was sealed, when it was not sent this time.
    place: reuse::Place,
    resent_parts: u64,
    /// Kept until a reused part is recorded.
    _claim: Option<reuse::Claim>,
}

struct ImportPartJob {
    id: NodeId,
    publication_id: UploadId,
    target: u64,
    state: Arc<Mutex<NodeState>>,
    namespace: Option<String>,
    idx: u32,
    offset: u64,
    len: u64,
    block_size: u64,
    overhead: u64,
    resume: bool,
}

impl Stamp {
    fn name(&self) -> String {
        match &self.path {
            Some(path) => path.display().to_string(),
            None => "the source".into(),
        }
    }

    /// The open handle, and the path if there is one, must still describe the file we began with.
    fn check(&self, file: &File) -> Result<()> {
        let changed = |why: &str| Err(CoreError::SourceChanged(format!("{}: {why}", self.name())));
        let open = file.metadata()?;
        if open.len() != self.len || open.modified().ok() != self.modified {
            return changed("the file was modified while it was being copied");
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        match std::fs::metadata(path) {
            Ok(now) if now.len() == self.len && now.modified().ok() == self.modified => Ok(()),
            Ok(_) => changed("the file was replaced while it was being copied"),
            Err(_) => changed("the file was moved or deleted while it was being copied"),
        }
    }
}

impl<S: RemoteStorage> Volume<S> {
    /// Upload the file at `src` as the volume file `dest` without a second local copy.
    pub async fn import_file(
        &self,
        src: &Path,
        dest: &str,
        opts: &ImportOptions,
    ) -> Result<ImportReport> {
        self.require_writable()?;
        let file = File::open(src)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(CoreError::IsADirectory);
        }
        if meta.len() > MAX_FILE_SIZE {
            return Err(CoreError::TooLarge);
        }
        let stamp = Stamp {
            path: Some(src.to_path_buf()),
            len: meta.len(),
            modified: meta.modified().ok(),
        };
        let (parent, name) = self.inner.catalog.resolve_parent(&VPath::parse(dest)?)?;
        let (node, created) = match self.resolve(dest) {
            Ok(n) if n.kind == NodeKind::Dir => return Err(CoreError::IsADirectory),
            Ok(n) if !opts.replace => {
                let _ = n;
                return Err(CoreError::AlreadyExists);
            }
            Ok(n) => (n, false),
            Err(CoreError::NotFound) => (
                self.inner
                    .catalog
                    .create_import_placeholder(parent.id, &name)?,
                true,
            ),
            Err(e) => return Err(e),
        };
        self.import_node(node.id, created, &file, &stamp, opts)
            .await
    }

    /// [`Volume::import_file`] from a file the caller already opened, such as one Android got
    /// from a content URI, as the new file `name` in the folder `parent`. A source that cannot
    /// be read by position, such as a pipe, is [`CoreError::NeedsStaging`].
    pub async fn import_open(
        &self,
        file: File,
        parent: NodeId,
        name: &str,
        opts: &ImportOptions,
    ) -> Result<Node> {
        self.require_writable()?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(CoreError::NeedsStaging);
        }
        if meta.len() > MAX_FILE_SIZE {
            return Err(CoreError::TooLarge);
        }
        let stamp = Stamp {
            path: None,
            len: meta.len(),
            modified: meta.modified().ok(),
        };
        let parent = self.inner.catalog.get(parent)?;
        if self.inner.catalog.in_remote_view(&parent)? {
            return Err(CoreError::InvalidMove(
                "cannot create a child in a read-only directory",
            ));
        }
        let node = self
            .inner
            .catalog
            .create_import_placeholder(parent.id, name)?;
        self.import_node(node.id, true, &file, &stamp, opts).await?;
        self.inner.catalog.get(node.id)
    }

    /// Send the content of `id`; a placeholder `created` for it goes away if that fails.
    async fn import_node(
        &self,
        id: NodeId,
        created: bool,
        file: &File,
        stamp: &Stamp,
        opts: &ImportOptions,
    ) -> Result<ImportReport> {
        let mut result = self.import_into(id, file, stamp, opts).await;
        // an empty file publishes no parts; any other one lost its marker with its publication,
        // so nothing that can fail comes after it
        if created && stamp.len == 0 {
            result = result.and_then(|report| self.content_complete(id).map(|()| report));
        }
        if result.is_err() {
            let cancelled = opts.resume && opts.cancel.is_cancelled() && !opts.pause.is_cancelled();
            let placed = cancelled.then(|| self.inner.catalog.get(id)).transpose();
            self.abandon_import(id);
            if created {
                // the placeholder was ours: do not leave an empty file behind
                let _ = self.inner.catalog.delete(id);
            }
            if let Ok(Some(node)) = placed
                && let Some(parent) = node.parent
                && let Err(error) = self.discard_import(parent, &node.name).await
            {
                tracing::warn!("could not remove what a cancelled import sent: {error}");
            }
        }
        result
    }

    /// Delete from the remote what abandoned imports of `name` in the folder `parent` sent.
    pub async fn discard_import(&self, parent: NodeId, name: &str) -> Result<()> {
        let remotes = self.inner.db.with(|c| {
            // Only what no file, past or present, refers to.
            let mut query = c.prepare(
                "SELECT DISTINCT p.remote_ref FROM parts p JOIN nodes n ON n.id = p.node
                 WHERE n.parent = ?1 AND n.name = ?2 AND n.deleted = 1 AND n.content_lost = 4
                   AND p.state = 'obsolete' AND NOT EXISTS (
                       SELECT 1 FROM parts q JOIN nodes m ON m.id = q.node
                       WHERE q.remote_ref = p.remote_ref
                         AND NOT (m.deleted = 1 AND m.content_lost = 4 AND q.state = 'obsolete'))",
            )?;
            let rows = query.query_map((parent as i64, name), |r| Ok(RemoteRef(r.get(0)?)))?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })?;
        for remote in remotes {
            let Some(_claim) = self.claim_delete(&remote) else {
                continue; // an import is taking it over
            };
            // an import may have taken it since the list was made
            let used = self.inner.db.with(|c| {
                Ok(c.query_row(
                    "SELECT EXISTS (
                         SELECT 1 FROM parts q JOIN nodes m ON m.id = q.node
                         WHERE q.remote_ref = ?1
                           AND NOT (m.deleted = 1 AND m.content_lost = 4 AND q.state = 'obsolete'))",
                    [&remote.0],
                    |r| r.get::<_, bool>(0),
                )?)
            })?;
            if used {
                continue;
            }
            self.inner.storage.delete(&remote).await?;
            self.inner.db.tx(|c| {
                c.execute(
                    "DELETE FROM parts WHERE remote_ref = ?1 AND state = 'obsolete'",
                    [&remote.0],
                )?;
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Upload a folder tree. Symbolic links and other special files are skipped.
    pub async fn import_dir(
        &self,
        src: &Path,
        dest: &str,
        opts: &ImportOptions,
    ) -> Result<ImportReport> {
        self.require_writable()?;
        let mut total = ImportReport::default();
        match self.mkdir(dest) {
            Ok(_) | Err(CoreError::AlreadyExists) => {}
            Err(e) => return Err(e),
        }
        let mut entries: Vec<_> = std::fs::read_dir(src)?.collect::<std::io::Result<_>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if opts.cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| CoreError::InvalidName("non-UTF-8 file name".into()))?;
            let target = format!("{}/{name}", dest.trim_end_matches('/'));
            let kind = entry.file_type()?;
            let part = if kind.is_dir() {
                Box::pin(self.import_dir(&entry.path(), &target, opts)).await?
            } else if kind.is_file() {
                self.import_file(&entry.path(), &target, opts).await?
            } else {
                continue;
            };
            total.files += part.files;
            total.bytes += part.bytes;
            total.parts += part.parts;
            total.resent_parts += part.resent_parts;
        }
        Ok(total)
    }

    /// Remove the placeholders of imports that were killed with their process (their staged
    /// parts were already retired when the volume opened).
    pub(super) fn drop_dead_imports(&self) -> Result<()> {
        for id in self.inner.catalog.import_placeholders()? {
            self.inner.catalog.delete(id)?;
        }
        Ok(())
    }

    /// Whatever an import left staged for `id` is garbage: nothing was published.
    fn abandon_import(&self, id: NodeId) {
        let _ = self.inner.db.tx(|c| {
            let at = next_retention_timestamp_tx(c)?;
            c.execute(
                "UPDATE parts SET state = 'obsolete', obsolete_at = ?2 WHERE node = ?1 AND state = 'staged'
                   AND NOT EXISTS (SELECT 1 FROM cache_entries e WHERE e.node = ?1 AND e.dirty = 1)",
                (id as i64, at),
            )?;
            Ok(())
        });
    }

    async fn import_into(
        &self,
        id: NodeId,
        file: &File,
        stamp: &Stamp,
        opts: &ImportOptions,
    ) -> Result<ImportReport> {
        // cancelled when the file is deleted or replaced; taken first, so neither is missed
        let gone = self.node_cancel(id);
        let upload_lock = self.upload_lock(id);
        let _uploading = upload_lock.lock().await;
        let guard = self.guard(id);
        let _importing = ImportingHold::new(&guard);
        let node = self.file(id)?;
        let busy = self.inner.cache.entry(id)?.is_some_and(|e| e.dirty)
            || self
                .inner
                .queue
                .job(id)?
                .is_some_and(|j| !matches!(j.state, JobState::RemoteConfirmed));
        if busy {
            return Err(CoreError::AlreadyExists); // unconfirmed changes must not be replaced
        }
        let size = stamp.len;
        let mut report = ImportReport {
            files: 1,
            bytes: size,
            ..ImportReport::default()
        };
        if size == 0 {
            if node.size > 0 {
                let h = self.new_handle(id);
                let cut = self
                    .truncate_node(id, 0, true, &self.inner.quiesce, None)
                    .await;
                let _ = self.close(h);
                cut?;
            }
            return Ok(report);
        }
        let (overhead, bs, ps) = self.part_geometry();
        let nparts = size.div_ceil(ps);
        if nparts > u64::from(u32::MAX) {
            return Err(CoreError::TooLarge);
        }
        let target = node.version + 1;
        let publication_id = UploadId::new_random()?;
        // its parts are in flight under this publication until the import ends (F13)
        let _live = LiveHold::new(&self.inner.live, publication_id);
        let namespace = upload_namespace(&self.inner.catalog, &node)?;
        // nothing may write to the file through the volume while it is being replaced
        let epoch = lock(&guard).epoch;
        let state: Arc<Mutex<NodeState>> = Arc::default();
        let mut tasks = tokio::task::JoinSet::new();
        let part_window = self
            .inner
            .cfg
            .max_remote_concurrency
            .clamp(1, IMPORT_PART_WINDOW);
        let mut next_idx = 0;
        while next_idx < nparts && tasks.len() < part_window {
            let (offset, len) = (next_idx * ps, ps.min(size - next_idx * ps));
            self.spawn_import_part(
                &mut tasks,
                file,
                stamp,
                &opts.cancel,
                ImportPartJob {
                    id,
                    publication_id,
                    target,
                    state: state.clone(),
                    namespace: namespace.clone(),
                    idx: next_idx as u32,
                    offset,
                    len,
                    block_size: bs,
                    overhead,
                    resume: opts.resume,
                },
            )?;
            next_idx += 1;
        }
        let mut uploaded_bytes = 0u64;
        while !tasks.is_empty() {
            let done = tokio::select! {
                biased;
                () = opts.cancel.cancelled() => {
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                    return Err(CoreError::Cancelled);
                }
                () = gone.cancelled() => {
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                    return Err(CoreError::NotFound);
                }
                done = tasks.join_next() => done,
            };
            let part = match done {
                Some(Ok(Ok(part))) => part,
                Some(Ok(Err(e))) => {
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                    return Err(e);
                }
                Some(Err(e)) => {
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                    return Err(CoreError::Integrity(format!("import part task: {e}")));
                }
                None => break,
            };
            self.record_part(
                id,
                target,
                part.idx,
                (part.offset, part.len, bs, overhead),
                &part.remote,
                &part.hashes,
                "staged",
                part.upload_id,
                part.place,
            )?;
            report.parts += 1;
            report.resent_parts += part.resent_parts;
            uploaded_bytes = uploaded_bytes.saturating_add(part.len);
            if let Some(progress) = &opts.progress {
                progress(uploaded_bytes, size);
            }
            if next_idx < nparts {
                let (offset, len) = (next_idx * ps, ps.min(size - next_idx * ps));
                self.spawn_import_part(
                    &mut tasks,
                    file,
                    stamp,
                    &opts.cancel,
                    ImportPartJob {
                        id,
                        publication_id,
                        target,
                        state: state.clone(),
                        namespace: namespace.clone(),
                        idx: next_idx as u32,
                        offset,
                        len,
                        block_size: bs,
                        overhead,
                        resume: opts.resume,
                    },
                )?;
                next_idx += 1;
            }
        }
        if opts.cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        stamp.check(file)?;
        // publish: only if the file was not touched through the volume meanwhile
        let st = lock(&guard);
        let now = self.inner.catalog.get(id)?;
        if st.epoch != epoch
            || now.version != node.version
            || self.inner.cache.entry(id)?.is_some_and(|e| e.dirty)
        {
            return Err(CoreError::AlreadyExists);
        }
        self.inner.db.tx(|c| {
            c.execute(
                "UPDATE parts SET state = 'obsolete', obsolete_at = ?4
                 WHERE node = ?1 AND version = ?2 AND state = 'staged' AND idx >= ?3",
                (
                    id as i64,
                    target as i64,
                    nparts as i64,
                    next_retention_timestamp_tx(c)?,
                ),
            )?;
            crate::catalog::set_size_tx(c, id, size)?;
            c.execute(
                "UPDATE nodes SET content_lost = 0 WHERE id = ?1 AND content_lost IN (2, 3, 4)",
                [id as i64],
            )?;
            publish(c, id, node.version, size, nparts as u32)
        })?;
        drop(st);
        let _ = self.inner.cache.flush_counters();
        Ok(report)
    }

    fn spawn_import_part(
        &self,
        tasks: &mut tokio::task::JoinSet<Result<ImportedPart>>,
        source: &File,
        stamp: &Stamp,
        cancel: &CancellationToken,
        job: ImportPartJob,
    ) -> Result<()> {
        let volume = self.clone();
        let file = source.try_clone()?;
        let stamp = stamp.clone();
        let cancel = cancel.clone();
        tasks.spawn(async move { volume.upload_import_part(file, stamp, cancel, job).await });
        Ok(())
    }

    async fn upload_import_part(
        &self,
        file: File,
        stamp: Stamp,
        cancel: CancellationToken,
        job: ImportPartJob,
    ) -> Result<ImportedPart> {
        let ImportPartJob {
            id,
            publication_id,
            target,
            state,
            namespace,
            idx,
            offset,
            len,
            block_size,
            overhead,
            resume,
        } = job;
        if resume && self.has_reuse_candidate(idx, offset, len, block_size, overhead, true)? {
            let (reader, _) = PartReader::new(
                file.try_clone()?,
                offset,
                len,
                block_size,
                state.clone(),
                0,
                None,
            );
            let content = reader.drain()?.content;
            let found =
                self.identical_part(idx, offset, len, block_size, overhead, content, true)?;
            let node = self.inner.catalog.get(id)?;
            let new_id = publication_id.for_part(idx, offset, len, block_size, overhead, target);
            let claim = match &found {
                Some(part) => self.claim_reuse(&part.remote)?,
                None => None,
            };
            let found = found.filter(|_| claim.is_some());
            if let (Some(source), _) = self.placed_part(&node, new_id, found).await? {
                stamp.check(&file)?;
                return Ok(ImportedPart {
                    idx,
                    offset,
                    len,
                    remote: source.remote,
                    hashes: source.hashes,
                    upload_id: new_id,
                    place: source.place,
                    resent_parts: 0,
                    _claim: claim,
                });
            }
        }
        let mut upload_id = publication_id.for_part(idx, offset, len, block_size, overhead, target);
        let remote_len = len + len.div_ceil(block_size) * overhead;
        let crypt = |upload_id: UploadId| {
            self.inner.cipher.as_ref().map(|cipher| CryptCtx {
                cipher: cipher.clone(),
                node: id,
                version: target,
                part: idx,
                upload_id,
            })
        };
        let mut attempt = 0;
        let mut resent_parts = 0;
        loop {
            if cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            attempt += 1;
            stamp.check(&file)?;
            let (reader, sent) = PartReader::new(
                file.try_clone()?,
                offset,
                len,
                block_size,
                state.clone(),
                0,
                crypt(upload_id),
            );
            // Every wait below yields to cancellation: the slot, transfer and backoff.
            let Some(permit) = upload_permits(
                &self.inner.upload_slots,
                &self.inner.upload_bytes,
                remote_len,
                &cancel,
            )
            .await?
            else {
                return Err(CoreError::Cancelled);
            };
            // Journal only once a slot is held: nothing has left the machine before this.
            self.journal_attempt(
                id,
                publication_id,
                upload_id,
                target,
                idx,
                (offset, len, block_size, overhead),
            )?;
            let put = tokio::select! {
                biased;
                // The entry stays: the remote may have taken the part before cancellation.
                () = cancel.cancelled() => return Err(CoreError::Cancelled),
                put = self.inner.storage.put_part_with_id_to(namespace.clone(), upload_id, remote_len, reader) => put,
            };
            drop(permit);
            let remote = match put {
                Ok(remote) => remote,
                Err(error) if error.transient && attempt < PART_ATTEMPTS => {
                    resent_parts += 1;
                    // A changed source is reported as such, not as a network problem.
                    stamp.check(&file)?;
                    let wait = self.inner.cfg.queue.retry_base * (1 << attempt.min(6));
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => return Err(CoreError::Cancelled),
                        () = tokio::time::sleep(wait.min(Duration::from_secs(30))) => {}
                    }
                    continue;
                }
                Err(error) => {
                    stamp.check(&file)?;
                    return Err(error.into());
                }
            };
            let sent = sent.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if sent.read != remote_len {
                return Err(CoreError::Integrity("the part stream ended early".into()));
            }
            // Read the source once more: what was sent must still be there.
            let (again, _) = PartReader::new(
                file.try_clone()?,
                offset,
                len,
                block_size,
                state.clone(),
                0,
                crypt(upload_id),
            );
            let verify = again.drain()?;
            let unchanged = verify.whole == sent.whole
                && verify.blocks == sent.blocks
                && stamp.check(&file).is_ok();
            if unchanged {
                return Ok(ImportedPart {
                    idx,
                    offset,
                    len,
                    remote,
                    hashes: sent,
                    upload_id,
                    place: reuse::OWN_PLACE,
                    resent_parts,
                    _claim: None,
                });
            }
            // Keep the reference only to retire it; a changed source needs a new identity.
            self.record_part(
                id,
                target,
                idx,
                (offset, len, block_size, overhead),
                &remote,
                &sent,
                "obsolete",
                upload_id,
                reuse::OWN_PLACE,
            )?;
            resent_parts += 1;
            upload_id =
                UploadId::new_random()?.for_part(idx, offset, len, block_size, overhead, target);
            if attempt >= PART_ATTEMPTS {
                stamp.check(&file)?;
                return Err(CoreError::SourceChanged(format!(
                    "{}: the file kept changing while it was being copied",
                    stamp.name()
                )));
            }
        }
    }

    fn journal_attempt(
        &self,
        id: NodeId,
        publication_id: UploadId,
        upload_id: UploadId,
        target: u64,
        idx: u32,
        (offset, len, bs, overhead): (u64, u64, u64, u64),
    ) -> Result<()> {
        // durable before the bytes leave: a crash while the remote may have accepted them is
        // reconciled later, so no part is orphaned
        self.inner.db.tx_durable(|c| {
            c.execute(
                "INSERT INTO upload_attempts(upload_id, publication_id, node, version, idx, offset, len, block_size, overhead, dispatched)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1)
                 ON CONFLICT(upload_id) DO UPDATE SET dispatched = 1",
                (
                    upload_id.as_bytes().as_slice(),
                    publication_id.as_bytes().as_slice(),
                    id as i64,
                    target as i64,
                    idx,
                    offset as i64,
                    len as i64,
                    bs as i64,
                    overhead as i64,
                ),
            )?;
            Ok(())
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn record_part(
        &self,
        id: NodeId,
        target: u64,
        idx: u32,
        (offset, len, bs, overhead): (u64, u64, u64, u64),
        remote: &RemoteRef,
        h: &PartHashes,
        state: &str,
        upload_id: UploadId,
        place: reuse::Place,
    ) -> Result<()> {
        self.inner.db.tx_durable(|c| {
            if state == "staged" {
                c.execute(
                    "UPDATE parts SET state = 'obsolete', obsolete_at = ?4
                     WHERE node = ?1 AND version = ?2 AND idx = ?3 AND state = 'staged'",
                    (id as i64, target as i64, idx, next_retention_timestamp_tx(c)?),
                )?;
            }
            let at = if state == "obsolete" {
                next_retention_timestamp_tx(c)?
            } else {
                0
            };
            c.execute(
                "INSERT INTO parts(node, version, idx, offset, len, hash, remote_ref, state, block_size, block_hashes, overhead, obsolete_at, content_hash, seal_node, seal_version, ref_offset)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                (
                    id as i64,
                    target as i64,
                    idx,
                    offset as i64,
                    len as i64,
                    h.whole.as_slice(),
                    &remote.0,
                    state,
                    bs as i64,
                    h.block_bytes(),
                    overhead as i64,
                    at,
                    h.content.as_slice(),
                    place.0,
                    place.1,
                    place.2,
                ),
            )?;
            c.execute(
                "DELETE FROM upload_attempts WHERE upload_id = ?1",
                [upload_id.as_bytes().as_slice()],
            )?;
            Ok(())
        })
    }
}
