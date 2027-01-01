//! Upload part size, simulated: see docs/rust/SIMULACAO-TAMANHO-DE-PARTE.md.
//!
//! The tests run with every `cargo test`. The comparison itself takes minutes, so it runs only
//! with TELEFS_SIM set (the `partsize-sim` workflow).

mod net;
mod report;
mod run;

use net::{Bucket, MIB, Net};
use run::{Mode, Work, run};

const SMALL: Work = Work {
    name: "test",
    files: 2,
    file_mib: 24,
};

#[test]
fn the_same_seed_gives_the_same_report() {
    let net = Net {
        bytes_limit: Some(Bucket {
            per_sec: 4e6,
            burst: 8.0 * MIB as f64,
            wait_secs: 7,
        }),
        drop_every: Some(12 * MIB),
        lose_part_every: Some(40 * MIB),
        ..Net::quiet()
    };
    assert_eq!(
        run(net, SMALL, 8, Mode::Today, 7),
        run(net, SMALL, 8, Mode::Today, 7)
    );
}

#[test]
fn publishing_faster_than_the_message_limit_waits() {
    let net = Net {
        message_limit: Some(Bucket {
            per_sec: 0.01,
            burst: 2.0,
            wait_secs: 60,
        }),
        ..Net::quiet()
    };
    let quiet = run(Net::quiet(), SMALL, 8, Mode::Today, 1);
    let limited = run(net, SMALL, 8, Mode::Today, 1);
    assert_eq!((quiet.messages, quiet.waits), (6, 0));
    assert_eq!(limited.messages, 6);
    assert!(
        limited.waits >= 1 && limited.wait_secs >= 60.0,
        "{limited:?}"
    );
    assert!(limited.secs > quiet.secs + 60.0, "{limited:?} {quiet:?}");
}

#[test]
fn sending_faster_than_the_byte_limit_waits() {
    let net = Net {
        bytes_limit: Some(Bucket {
            per_sec: 2e6,
            burst: 4.0 * MIB as f64,
            wait_secs: 5,
        }),
        ..Net::quiet()
    };
    let limited = run(net, SMALL, 8, Mode::FourParts, 1);
    assert!(limited.waits >= 1 && limited.resent_mib > 0, "{limited:?}");
    // 48 MiB cannot pass a 2 MB/s limit in less
    assert!(limited.secs >= 20.0, "{limited:?}");
}

#[test]
fn a_lost_part_and_a_dropped_connection_send_bytes_again() {
    let quiet = run(Net::quiet(), SMALL, 8, Mode::Today, 1);
    assert_eq!(quiet.resent_mib, 0, "{quiet:?}");
    for net in [
        Net {
            lose_part_every: Some(20 * MIB),
            ..Net::quiet()
        },
        Net {
            drop_every: Some(4 * MIB),
            ..Net::quiet()
        },
    ] {
        let failing = run(net, SMALL, 8, Mode::Today, 1);
        assert!(failing.resent_mib > 0, "{failing:?}");
        assert!(failing.requests > quiet.requests, "{failing:?} {quiet:?}");
        assert_eq!(failing.messages, 6);
    }
}

/// The comparison. `TELEFS_SIM_OUT` names the file the report is written to.
#[test]
fn part_size_report() {
    if std::env::var_os("TELEFS_SIM").is_none() {
        return;
    }
    let text = report::compare();
    println!("{text}");
    if let Some(path) = std::env::var_os("TELEFS_SIM_OUT") {
        std::fs::write(path, text).unwrap();
    }
}
