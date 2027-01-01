//! The comparison of 8, 16, 32 and 64 MiB parts over a baseline and its variations.

use crate::net::{Bucket, Link, MIB, Net};
use crate::run::{Mode, Report, Work, run};
use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const SIZES: [u64; 4] = [8, 16, 32, 64];
/// Index of the size in use, which the others are compared with.
const NOW: usize = 2;
const SEEDS: [u64; 3] = [1, 2, 3];
const MODES: [Mode; 2] = [Mode::Today, Mode::FourParts];
const WORKS: [Work; 4] = [
    Work {
        name: "1 x 1024 MiB",
        files: 1,
        file_mib: 1024,
    },
    Work {
        name: "8 x 128 MiB",
        files: 8,
        file_mib: 128,
    },
    Work {
        name: "16 x 33 MiB",
        files: 16,
        file_mib: 33,
    },
    Work {
        name: "8 x 65 MiB",
        files: 8,
        file_mib: 65,
    },
];

fn bytes(per_sec: f64, burst_mib: u64, wait_secs: u32) -> Option<Bucket> {
    Some(Bucket {
        per_sec,
        burst: (burst_mib * MIB) as f64,
        wait_secs,
    })
}

fn messages(per_sec: f64, burst: f64, wait_secs: u32) -> Option<Bucket> {
    Some(Bucket {
        per_sec,
        burst,
        wait_secs,
    })
}

/// The values the sources give, or the middle guess where nothing was measured.
fn base() -> Net {
    Net {
        // measured: the 188 Mbit/s uplink
        link: Link::Shared(23_500_000),
        // guess
        rtt: Duration::from_millis(200),
        // guess
        publish_extra: Duration::from_millis(300),
        // tolerated rate and burst guessed; the 7 s wait is measured
        bytes_limit: bytes(4e6, 32, 7),
        // guess: about 1000 files in 300 s went through on the real service
        message_limit: messages(3.0, 1000.0, 600),
        // guess
        drop_every: Some(256 * MIB),
        // guess
        lose_part_every: Some(512 * MIB),
    }
}

/// Each guess at the ends of its range, one at a time, then the combinations that favor a size.
fn profiles() -> Vec<(&'static str, Net)> {
    let b = base();
    let ms = Duration::from_millis;
    vec![
        ("baseline", b),
        ("rtt 30 ms", Net { rtt: ms(30), ..b }),
        ("rtt 1 s", Net { rtt: ms(1000), ..b }),
        ("rtt 2.5 s", Net { rtt: ms(2500), ..b }),
        (
            "publish +0 s",
            Net {
                publish_extra: ms(0),
                ..b
            },
        ),
        (
            "publish +5 s",
            Net {
                publish_extra: ms(5000),
                ..b
            },
        ),
        (
            "uplink 2.5 MB/s",
            Net {
                link: Link::Shared(2_500_000),
                ..b
            },
        ),
        (
            "uplink 110 MB/s",
            Net {
                link: Link::Shared(110_000_000),
                ..b
            },
        ),
        (
            "1 MB/s per connection",
            Net {
                link: Link::PerConnection(1_000_000),
                ..b
            },
        ),
        (
            "6 MB/s per connection",
            Net {
                link: Link::PerConnection(6_000_000),
                ..b
            },
        ),
        (
            "no byte limit",
            Net {
                bytes_limit: None,
                ..b
            },
        ),
        (
            "byte limit 2 MB/s",
            Net {
                bytes_limit: bytes(2e6, 32, 7),
                ..b
            },
        ),
        (
            "byte limit 12 MB/s",
            Net {
                bytes_limit: bytes(12e6, 32, 7),
                ..b
            },
        ),
        (
            "burst 8 MiB",
            Net {
                bytes_limit: bytes(4e6, 8, 7),
                ..b
            },
        ),
        (
            "burst 256 MiB",
            Net {
                bytes_limit: bytes(4e6, 256, 7),
                ..b
            },
        ),
        (
            "byte wait 1 s",
            Net {
                bytes_limit: bytes(4e6, 32, 1),
                ..b
            },
        ),
        (
            "byte wait 30 s",
            Net {
                bytes_limit: bytes(4e6, 32, 30),
                ..b
            },
        ),
        (
            "messages: 20 then 20/min, 30 s",
            Net {
                message_limit: messages(1.0 / 3.0, 20.0, 30),
                ..b
            },
        ),
        (
            "messages: 20 then 1/10 s, 10 min",
            Net {
                message_limit: messages(0.1, 20.0, 600),
                ..b
            },
        ),
        (
            "messages: 60 then 1/s, 30 min",
            Net {
                message_limit: messages(1.0, 60.0, 1800),
                ..b
            },
        ),
        (
            "no drops",
            Net {
                drop_every: None,
                ..b
            },
        ),
        (
            "drop every 32 MiB",
            Net {
                drop_every: Some(32 * MIB),
                ..b
            },
        ),
        (
            "no lost part",
            Net {
                lose_part_every: None,
                ..b
            },
        ),
        (
            "part lost every 128 MiB",
            Net {
                lose_part_every: Some(128 * MIB),
                ..b
            },
        ),
        (
            "quiet fast link",
            Net {
                link: Link::Shared(110_000_000),
                rtt: ms(30),
                ..Net::quiet()
            },
        ),
        (
            "quiet slow answers",
            Net {
                rtt: ms(1000),
                publish_extra: ms(3000),
                ..Net::quiet()
            },
        ),
        (
            "bad mobile link",
            Net {
                link: Link::Shared(1_000_000),
                rtt: ms(600),
                drop_every: Some(64 * MIB),
                lose_part_every: Some(128 * MIB),
                ..b
            },
        ),
    ]
}

/// Middle value of each figure over the seeds.
fn median(reports: &[Report]) -> Report {
    fn mid<T: Copy + PartialOrd>(all: &[Report], f: impl Fn(&Report) -> T) -> T {
        let mut v: Vec<T> = all.iter().map(f).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    }
    Report {
        secs: mid(reports, |r| r.secs),
        waits: mid(reports, |r| r.waits),
        wait_secs: mid(reports, |r| r.wait_secs),
        messages: mid(reports, |r| r.messages),
        requests: mid(reports, |r| r.requests),
        ram_mib: mid(reports, |r| r.ram_mib),
        resent_mib: mid(reports, |r| r.resent_mib),
    }
}

/// `[profile][work][mode][size]`, medians over the seeds, on every core.
fn measure(profiles: &[(&str, Net)]) -> Vec<Vec<Vec<Vec<Report>>>> {
    let mut jobs = Vec::new();
    for p in 0..profiles.len() {
        for w in 0..WORKS.len() {
            for m in 0..MODES.len() {
                for s in 0..SIZES.len() {
                    jobs.push((p, w, m, s));
                }
            }
        }
    }
    let next = AtomicUsize::new(0);
    let done = Mutex::new(vec![None; jobs.len()]);
    // a copy holds its files in RAM twice over: four at once fit a CI runner
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(p, w, m, s)) = jobs.get(i) else {
                        break;
                    };
                    let net = profiles[p].1;
                    let runs = SEEDS.map(|seed| run(net, WORKS[w], SIZES[s], MODES[m], seed));
                    done.lock().unwrap()[i] = Some(median(&runs));
                    eprintln!("{} of {} done", i + 1, jobs.len());
                }
            });
        }
    });
    let mut flat = done.into_inner().unwrap().into_iter().map(Option::unwrap);
    profiles
        .iter()
        .map(|_| {
            WORKS
                .iter()
                .map(|_| {
                    MODES
                        .iter()
                        .map(|_| flat.by_ref().take(SIZES.len()).collect())
                        .collect()
                })
                .collect()
        })
        .collect()
}

/// How much faster than the size in use, in percent.
fn faster(r: &Report, now: &Report) -> f64 {
    (now.secs / r.secs - 1.0) * 100.0
}

/// The rule for changing the size: at least 10% faster with no more waiting.
fn passes(r: &Report, now: &Report) -> bool {
    faster(r, now) >= 10.0 && r.waits <= now.waits && r.wait_secs <= now.wait_secs
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Today => "today",
        Mode::FourParts => "4 parts",
    }
}

pub fn compare() -> String {
    let profiles = profiles();
    let all = measure(&profiles);
    let mut out = String::new();

    for (p, (name, _)) in profiles.iter().enumerate() {
        if !matches!(*name, "baseline" | "quiet fast link" | "bad mobile link") {
            continue;
        }
        writeln!(out, "\n## {name}\n").unwrap();
        writeln!(
            out,
            "| files | mode | part | time s | vs 32 | waits | waited s | messages | requests | RAM MiB | sent again MiB |\n|---|---|---|---|---|---|---|---|---|---|---|"
        )
        .unwrap();
        for (w, work) in WORKS.iter().enumerate() {
            for (m, mode) in MODES.iter().enumerate() {
                let sizes = &all[p][w][m];
                for (s, r) in sizes.iter().enumerate() {
                    writeln!(
                        out,
                        "| {} | {} | {} | {:.1} | {:+.0}% | {} | {:.1} | {} | {} | {} | {} |",
                        work.name,
                        mode_name(*mode),
                        SIZES[s],
                        r.secs,
                        faster(r, &sizes[NOW]),
                        r.waits,
                        r.wait_secs,
                        r.messages,
                        r.requests,
                        r.ram_mib,
                        r.resent_mib
                    )
                    .unwrap();
                }
            }
        }
    }

    for (m, mode) in MODES.iter().enumerate() {
        writeln!(
            out,
            "\n## Every profile, {}: speed vs 32 MiB, lowest..highest over the {} file sets; in brackets, sets that pass the rule\n",
            mode_name(*mode),
            WORKS.len()
        )
        .unwrap();
        writeln!(out, "| profile | 8 | 16 | 64 |\n|---|---|---|---|").unwrap();
        for (p, (name, _)) in profiles.iter().enumerate() {
            write!(out, "| {name} |").unwrap();
            for s in [0, 1, 3] {
                let cells: Vec<_> = (0..WORKS.len())
                    .map(|w| (all[p][w][m][s], all[p][w][m][NOW]))
                    .collect();
                let speed = cells.iter().map(|(r, now)| faster(r, now));
                let low = speed.clone().fold(f64::MAX, f64::min);
                let high = speed.fold(f64::MIN, f64::max);
                let passed = cells.iter().filter(|(r, now)| passes(r, now)).count();
                write!(out, " {low:+.0}..{high:+.0}% [{passed}] |").unwrap();
            }
            writeln!(out).unwrap();
        }
    }

    writeln!(
        out,
        "\n## Rule (at least 10% faster, no more waits, no more time waiting), all profiles\n"
    )
    .unwrap();
    writeln!(
        out,
        "| part | mode | file set | profiles that pass | of |\n|---|---|---|---|---|"
    )
    .unwrap();
    for s in [0, 1, 3] {
        for (m, mode) in MODES.iter().enumerate() {
            for (w, work) in WORKS.iter().enumerate() {
                let passed: Vec<_> = (0..profiles.len())
                    .filter(|&p| passes(&all[p][w][m][s], &all[p][w][m][NOW]))
                    .map(|p| profiles[p].0)
                    .collect();
                writeln!(
                    out,
                    "| {} | {} | {} | {}: {} | {} |",
                    SIZES[s],
                    mode_name(*mode),
                    work.name,
                    passed.len(),
                    passed.join(", "),
                    profiles.len()
                )
                .unwrap();
            }
        }
    }
    out
}
