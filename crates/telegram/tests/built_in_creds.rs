//! Credentials built into release binaries by CI (TELEFS_API_ID / TELEFS_API_HASH).

use telefs_telegram::secrets::ApiCreds;

const HASH: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn valid_build_values_become_credentials() {
    let creds = ApiCreds::from_build_values(Some(" 12345 "), Some(HASH)).unwrap();
    assert_eq!(creds.api_id, 12345);
    assert_eq!(creds.api_hash, HASH);
}

#[test]
fn missing_or_malformed_build_values_are_ignored() {
    for (id, hash) in [
        (None, Some(HASH)),
        (Some("12345"), None),
        (Some(""), Some("")),
        (Some("0"), Some(HASH)),
        (Some("-5"), Some(HASH)),
        (Some("abc"), Some(HASH)),
        (Some("12345"), Some("short")),
        (Some("12345"), Some("0123456789abcdef0123456789abcdeg")),
    ] {
        assert!(
            ApiCreds::from_build_values(id, hash).is_none(),
            "{id:?} {hash:?}"
        );
    }
}

#[test]
fn stored_credentials_win_over_built_in_ones() {
    let store = telefs_telegram::secrets::MemorySecretStore::default();
    let stored = ApiCreds {
        api_id: 777,
        api_hash: HASH.to_owned(),
    };
    stored.save(&store).unwrap();
    let resolved = ApiCreds::resolve(&store).unwrap().unwrap();
    assert_eq!(resolved.api_id, 777);
}
