use super::*;
use telefs_telegram::auth::AuthError;

#[test]
fn a_qr_sign_in_stopped_on_purpose_shows_no_failure() {
    // Switching to the phone tab cancels the QR run; that is not a failure.
    assert_eq!(qr_failure_notice(&AuthError::Cancelled), None);
}

#[test]
fn a_real_qr_failure_is_still_reported() {
    assert_eq!(
        qr_failure_notice(&AuthError::QrTimeout).as_deref(),
        Some("QR login: the QR code was not scanned in time")
    );
}

#[test]
fn write_mode_requests_that_race_leave_the_saved_preference_and_the_budget_agreeing() {
    let settings = Mutex::new(WriteSettings {
        mode: WriteMode::SaveSsd,
        buffer_limit_mb: 1024,
    });
    let budget = RamBudget::new(1024 << 20);
    let (paused_tx, paused_rx) = std::sync::mpsc::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            // the first request stops after it saves its preference, before it sizes the budget
            WRITE_MODE_GAP.with(|gap| {
                *gap.borrow_mut() = Some(Box::new(move || {
                    paused_tx.send(()).unwrap();
                    resume_rx.recv().unwrap();
                }));
            });
            store_write_mode(&settings, &budget, WriteMode::SaveSsd, 512);
        });
        paused_rx.recv().unwrap();
        // a second request runs meanwhile: it finishes now, or waits until the first is done
        let second = scope.spawn(|| store_write_mode(&settings, &budget, WriteMode::SaveSsd, 2048));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !second.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        resume_tx.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
    });
    let saved = lock(&settings).buffer_limit_mb;
    assert_eq!(
        budget.limit(),
        u64::from(saved) << 20,
        "the budget follows the preference that was saved last"
    );
}
