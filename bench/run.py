"""Run bench/upload_bench.rs on this tree with one suspect switched at a time, then on v1.0.1.

Usage: python bench/run.py <scratch dir>. It edits the checkout and restores it: CI only.
"""
import os
import pathlib
import shutil
import subprocess
import sys

LANES = 'crates/telegram/src/lanes.rs'
FAKE = 'crates/telegram/src/testing.rs'
VOLUME = 'crates/core/src/volume.rs'
TEST = 'crates/telegram/tests/upload_bench.rs'


def sub(root, path, old, new):
    p = pathlib.Path(root, path)
    text = p.read_bytes().decode().replace('\r\n', '\n')
    assert text.count(old) == 1, (path, old, text.count(old))
    p.write_bytes(text.replace(old, new).encode())


def hedging(root):
    """The hedge of the real transport, which the fake does not have."""
    sub(root, FAKE, '    flood_waits: AtomicU64,\n',
        '    flood_waits: AtomicU64,\n    hedging: std::sync::atomic::AtomicBool,\n')
    sub(root, FAKE, '            flood_waits: AtomicU64::new(0),\n',
        '            flood_waits: AtomicU64::new(0),\n            hedging: Default::default(),\n')
    sub(root, FAKE, '    pub fn set_shared_upload_cap(', '''    pub fn set_upload_hedging(&self, on: bool) {
        self.hedging.store(on, Ordering::Relaxed);
    }

    pub fn set_shared_upload_cap(''')
    sub(root, FAKE, '''            let upload = async move {
                let _probe = probe;
                upload.await
            };
''', '''            let upload = async move {
                let _probe = probe;
                upload.await
            };
            static HEDGE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
            let bytes_again = bytes.clone();
            let upload = async {
                let delay = crate::lanes::slow_lane_hedge_delay(&self.lane_progress, lane)
                    .filter(|_| self.hedging.load(Ordering::Relaxed));
                let Some(delay) = delay else {
                    return upload.await;
                };
                crate::lanes::first_success_with_optional_hedge(
                    upload,
                    delay,
                    |e| crate::lanes::flood_wait(e).is_some(),
                    || {
                        let other = self.lane_board.pick_other(
                            part,
                            crate::lanes::now(),
                            &self.lane_progress,
                            byte_count,
                            lane,
                        )?;
                        if other == lane {
                            return None;
                        }
                        let slot = HEDGE.try_acquire().ok()?;
                        Some(async move {
                            let _slot = slot;
                            self.save_file_part_on_lane(FakeUploadChunk {
                                lane: other,
                                file_id,
                                part,
                                total_parts,
                                bytes: bytes_again,
                                started: crate::lanes::now(),
                                stall: None,
                                pause: None,
                            })
                            .await
                        })
                    },
                )
                .await
                .map(|(v, _)| v)
                .map_err(|mut e| e.swap_remove(0))
            };
''')


def sampling(root):
    sub(root, LANES, ' || batch.active < SAMPLE_INTERVAL', '')
    sub(root, LANES, 'let elapsed = state.batch.active;', '''let elapsed = window_end
            .saturating_duration_since(state.batch.busy.first().map_or(window_end, |s| s.0))
            .max(Duration::from_millis(1));''')


def hedge_rule(root):
    sub(root, LANES, '    progress.get(lane)?;\n', '    let lane_rtt = progress.get(lane)?.round_trip_time()?;\n')
    sub(root, LANES, '    Some(far_above_median.max(CHUNK_STALL_FLOOR))\n',
        '    (lane_rtt > far_above_median).then_some(far_above_median.max(CHUNK_STALL_FLOOR))\n')


def no_byte_budget(root):
    sub(root, VOLUME, 'bytes.permits.acquire_many(bytes.weight(remote_len))', 'bytes.permits.acquire_many(0)')


def no_pacing(root):
    sub(root, LANES, '        let Some(pace) = state.pace.as_mut() else {\n',
        '        let Some(pace) = state.pace.as_mut().filter(|_| false) else {\n')
    sub(root, LANES, 'self.cut_at(now, INITIAL_UPLOAD_CONNECTIONS)', 'self.cut_at(now, FAILURE_FLOOR)')


def v101(root):
    sub(root, FAKE, '    flood_waits: AtomicU64,\n',
        '    flood_waits: AtomicU64,\n    rate_limit: Mutex<Option<RateLimit>>,\n')
    sub(root, FAKE, '            flood_waits: AtomicU64::new(0),\n',
        '            flood_waits: AtomicU64::new(0),\n            rate_limit: Mutex::default(),\n')
    now = pathlib.Path(FAKE).read_bytes().decode().replace('\r\n', '\n')
    methods = now[now.index('    /// Answer FLOOD_PREMIUM_WAIT'):now.index('    pub fn set_shared_upload_cap(')]
    sub(root, FAKE, '    pub fn set_shared_upload_cap(', methods + '    pub fn set_shared_upload_cap(')
    struct = now[now.index('struct RateLimit {'):now.index('struct FakeUploadChunk {')]
    sub(root, FAKE, 'struct FakeUploadChunk {', struct + 'struct FakeUploadChunk {')
    sub(root, FAKE, '''        let mut g = self.g();
        let already_saved = g
''', '''        self.check_rate(bytes.len())?;

        let mut g = self.g();
        let already_saved = g
''')
    hedging(root)
    # v1.0.1 sends no part before the buffer is full
    sub(root, TEST, '''            if buffered {
                volume.start_ready_parts(h, i * MIB, MIB).await.unwrap();
            }
''', '')


def constants(probe, cut, first):
    def switch(root):
        sub(root, LANES, 'const PACE_PROBE: f64 = 1.03;', f'const PACE_PROBE: f64 = {probe};')
        sub(root, LANES, 'const PACE_CUT: f64 = 0.8;', f'const PACE_CUT: f64 = {cut};')
        sub(root, LANES, 'const FIRST_PACE: f64 = 0.7;', f'const FIRST_PACE: f64 = {first};')
    return switch


def one_cut(root):
    """The held rate gets its own burst guard: at the floor the pool cut sets none."""
    sub(root, LANES, '    last_decrease: Option<Instant>,\n',
        '    last_decrease: Option<Instant>,\n    last_pace_cut: Option<Instant>,\n')
    sub(root, LANES, 'last_decrease: None,\n', 'last_decrease: None,\n                last_pace_cut: None,\n')
    sub(root, LANES, '''            let repeated = state
                .last_decrease
''', '''            let repeated = state
                .last_pace_cut
''')
    sub(root, LANES, '''            if let Some(rate) = measured.filter(|_| !repeated) {
''', '''            if let Some(rate) = measured.filter(|_| !repeated) {
                state.last_pace_cut = Some(now);
''')


def test(root, label, jobs):
    shutil.copy('bench/upload_bench.rs', pathlib.Path(root, TEST)) if label != 'v1.0.1' else None
    env = dict(os.environ, TELEFS_BENCH='1', TELEFS_BENCH_LABEL=label, TELEFS_BENCH_JOBS=str(jobs))
    r = subprocess.run(['cargo', 'test', '--release', '-p', 'telefs-telegram', '--test', 'upload_bench',
                        '--', '--nocapture'], cwd=root, env=env)
    if r.returncode:
        failed.append(label)


scratch = sys.argv[1]
failed = []
for label, switch, jobs in [
    ('head', None, 8),
    ('cut90', constants(1.03, 0.9, 0.9), 8),
    ('onecut', one_cut, 8),
]:
    subprocess.run(['git', 'checkout', '-q', '--', 'crates'], check=True)
    hedging('.')
    if switch:
        switch('.')
    test('.', label, jobs)

old = os.path.join(scratch, 'v101')
subprocess.run(['git', 'worktree', 'add', '-q', old, 'v1.0.1'], check=True)
subprocess.run(['git', 'checkout', '-q', '--', 'crates'], check=True)
shutil.copy('bench/upload_bench.rs', pathlib.Path(old, TEST))
v101(old)
test(old, 'v1.0.1', 2)
sys.exit(f'failed: {failed}' if failed else 0)
