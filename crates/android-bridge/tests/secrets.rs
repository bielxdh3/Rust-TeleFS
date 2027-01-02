//! What the sign-in must not leave behind: the 2FA hint in debug output, and the phone, code and
//! password in freed memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use telefs_android_bridge::ffi;
use telefs_android_bridge::login::Login;
use telefs_telegram::auth::{AuthState, Clock};
use telefs_telegram::secrets::{ApiCreds, MemorySecretStore};
use telefs_telegram::testing::FakeTransport;
use telefs_telegram::transport::SignIn;

const HINT: &str = "made-up-hint";

/// The buffer being watched, and whether it held only zeros when it was freed.
static WATCHED: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
static WIPED: AtomicBool = AtomicBool::new(false);

struct Watching;

// SAFETY: every call is forwarded to the system allocator unchanged.
unsafe impl GlobalAlloc for Watching {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if WATCHED
            .compare_exchange(
                ptr,
                std::ptr::null_mut(),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
        {
            // SAFETY: the watched buffer is a string built by `repeat`, so all of its
            // `layout.size()` bytes are initialized, and it is not freed yet.
            let bytes = unsafe { std::slice::from_raw_parts(ptr, layout.size()) };
            WIPED.store(bytes.iter().all(|&byte| byte == 0), Ordering::SeqCst);
        }
        // SAFETY: the caller upholds the contract of `dealloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Watching = Watching;

fn watched(digit: &str) -> String {
    let secret = digit.repeat(64);
    WIPED.store(false, Ordering::SeqCst);
    WATCHED.store(secret.as_ptr().cast_mut(), Ordering::SeqCst);
    secret
}

fn assert_wiped(what: &str) {
    assert!(
        WATCHED.load(Ordering::SeqCst).is_null(),
        "the {what} is still allocated"
    );
    assert!(
        WIPED.load(Ordering::SeqCst),
        "the {what} was freed without being zeroed"
    );
}

#[test]
fn the_password_hint_stays_out_of_debug_output() {
    let hint = Some(HINT.to_owned());
    let shell = ffi::LoginState::PasswordRequired { hint: hint.clone() };
    let inner = AuthState::PasswordRequired { hint };
    for printed in [format!("{shell:?}"), format!("{inner:?}")] {
        assert!(printed.starts_with("PasswordRequired"), "{printed}");
        assert!(!printed.contains(HINT), "{printed}");
    }
}

#[tokio::test]
async fn the_phone_code_and_password_are_zeroed_before_they_are_freed() {
    let transport = Arc::new(FakeTransport::new());
    transport.push_sign_in(Ok(SignIn::PasswordRequired { hint: None }));
    let creds = ApiCreds {
        api_id: 1,
        api_hash: "0".repeat(32),
    };
    let fake = transport.clone();
    let clock: Clock = Arc::new(move || fake.now());
    let secrets = Arc::new(MemorySecretStore::new());
    let login = ffi::Login::wrap(Login::new(transport, creds, secrets, clock));
    let cancel = ffi::Cancellation::new();

    let phone = watched("1");
    login.request_code(phone, cancel.clone()).await.unwrap();
    assert_wiped("phone number");

    let code = watched("2");
    login.submit_code(code, cancel.clone()).await.unwrap();
    assert_wiped("code");

    let password = watched("3");
    login.submit_password(password, cancel).await.unwrap();
    assert_wiped("password");
}
