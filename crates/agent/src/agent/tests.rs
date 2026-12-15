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
