use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

static ALL: Mutex<BTreeMap<&str, (u64, Duration)>> = Mutex::new(BTreeMap::new());

pub struct T(&'static str, Instant);

impl T {
    pub fn new(name: &'static str) -> Self {
        T(name, Instant::now())
    }
}

impl Drop for T {
    fn drop(&mut self) {
        let mut all = ALL.lock().unwrap();
        let e = all.entry(self.0).or_default();
        e.0 += 1;
        e.1 += self.1.elapsed();
    }
}

pub fn dump() {
    for (k, (n, d)) in std::mem::take(&mut *ALL.lock().unwrap()) {
        eprintln!("PROBE cb {k}: n={n} total_ms={}", d.as_millis());
    }
}
