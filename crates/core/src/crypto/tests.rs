use super::*;

const CHEAP: KdfParams = KdfParams {
    memory_kib: 8,
    iterations: 1,
    parallelism: 1,
};

#[test]
fn key_roundtrip_wrong_password_and_password_change() {
    let store = MemoryKeyStore::new();
    let key = create_key(&store, "password", CHEAP).unwrap();
    assert_eq!(unlock_key(&store, "password").unwrap(), key);
    assert!(matches!(
        unlock_key(&store, "nope"),
        Err(CoreError::BadPassword)
    ));
    let before = store.load().unwrap().unwrap();
    change_password(&store, "password", "password2", CHEAP).unwrap();
    assert_ne!(store.load().unwrap().unwrap(), before);
    assert_eq!(
        unlock_key(&store, "password2").unwrap(),
        key,
        "same master key"
    );
    assert!(matches!(
        unlock_key(&store, "password"),
        Err(CoreError::BadPassword)
    ));
    assert!(matches!(
        change_password(&store, "password2", "x", CHEAP),
        Err(CoreError::BadPassword)
    ));
    assert!(matches!(
        create_key(&store, "password", CHEAP),
        Err(CoreError::AlreadyExists)
    ));
}

#[test]
fn empty_passwords_are_refused_when_creating_or_changing() {
    let store = MemoryKeyStore::new();
    assert!(matches!(
        create_key(&store, "", CHEAP),
        Err(CoreError::BadPassword)
    ));
    assert_eq!(store.load().unwrap(), None);
    create_key(&store, "password", CHEAP).unwrap();
    assert!(matches!(
        change_password(&store, "password", "", CHEAP),
        Err(CoreError::BadPassword)
    ));
    unlock_key(&store, "password").unwrap();
}

#[test]
fn passwords_shorter_than_six_are_rejected_without_replacing_the_key() {
    let store = MemoryKeyStore::new();
    assert!(matches!(
        create_key(&store, "abcde", CHEAP),
        Err(CoreError::BadPassword)
    ));
    assert_eq!(store.load().unwrap(), None);

    let key = create_key(&store, "abcdef", CHEAP).unwrap();
    assert!(matches!(
        change_password(&store, "abcdef", "abcde", CHEAP),
        Err(CoreError::BadPassword)
    ));
    assert_eq!(unlock_key(&store, "abcdef").unwrap(), key);
    change_password(&store, "abcdef", "ghijkl", CHEAP).unwrap();
    assert_eq!(unlock_key(&store, "ghijkl").unwrap(), key);
}

#[test]
fn a_key_is_never_saved_with_a_cost_the_reader_refuses() {
    // valid Argon2 parameters, but above the limits unwrap_key enforces
    let too_parallel = KdfParams {
        memory_kib: 8 * 17,
        iterations: 1,
        parallelism: 17,
    };
    let too_slow = KdfParams {
        iterations: 33,
        ..CHEAP
    };
    let store = MemoryKeyStore::new();
    assert!(matches!(
        create_key(&store, "password", too_parallel),
        Err(CoreError::Integrity(_))
    ));
    assert_eq!(store.load().unwrap(), None, "nothing was saved");

    let key = create_key(&store, "password", CHEAP).unwrap();
    let before = store.load().unwrap();
    for bad in [too_parallel, too_slow] {
        assert!(matches!(
            change_password(&store, "password", "newpass", bad),
            Err(CoreError::Integrity(_))
        ));
    }
    assert_eq!(store.load().unwrap(), before, "the working blob was kept");
    assert_eq!(unlock_key(&store, "password").unwrap(), key);
}

#[test]
fn the_default_kdf_cost_works_end_to_end() {
    let store = MemoryKeyStore::new();
    let key = create_key(&store, "correct horse", KdfParams::default()).unwrap();
    assert_eq!(unlock_key(&store, "correct horse").unwrap(), key);
    assert!(matches!(
        unlock_key(&store, "wrong"),
        Err(CoreError::BadPassword)
    ));
}

#[test]
fn new_key_blobs_use_64_mib_while_19_mib_blobs_remain_readable() {
    let store = MemoryKeyStore::new();
    let key = create_key(&store, "correct horse", KdfParams::default()).unwrap();
    let blob = store.load().unwrap().unwrap();
    let saved = KdfParams {
        memory_kib: u32::from_le_bytes(blob[2..6].try_into().unwrap()),
        iterations: u32::from_le_bytes(blob[6..10].try_into().unwrap()),
        parallelism: u32::from_le_bytes(blob[10..14].try_into().unwrap()),
    };
    assert_eq!(saved.memory_kib, 64 * 1024);
    assert_eq!(saved.iterations, 2);
    assert_eq!(saved.parallelism, 1);
    assert_eq!(unlock_key(&store, "correct horse").unwrap(), key);

    let legacy_params = KdfParams {
        memory_kib: 19 * 1024,
        iterations: 2,
        parallelism: 1,
    };
    let legacy_key = MasterKey(Zeroizing::new([13u8; 32]));
    let legacy_blob = wrap(&legacy_key, "correct horse", legacy_params).unwrap();
    assert_eq!(
        unwrap_key(&legacy_blob, "correct horse").unwrap(),
        legacy_key
    );
}

#[test]
fn damaged_or_unknown_blobs_are_refused() {
    let store = MemoryKeyStore::new();
    create_key(&store, "password", CHEAP).unwrap();
    let blob = store.load().unwrap().unwrap();
    for i in [0usize, 1, 5, 20, 50, blob.len() - 1] {
        let mut bad = blob.clone();
        bad[i] ^= 1;
        assert!(unwrap_key(&bad, "password").is_err(), "byte {i}");
    }
    assert!(unwrap_key(&blob[..blob.len() - 1], "password").is_err());
    let mut huge = blob.clone();
    huge[2..6].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        unwrap_key(&huge, "password"),
        Err(CoreError::Integrity(_))
    ));
    assert!(matches!(
        unlock_key(&MemoryKeyStore::new(), "password"),
        Err(CoreError::NotFound)
    ));
}

fn cipher() -> BlockCipher {
    BlockCipher::new(&MasterKey(Zeroizing::new([7u8; 32])))
}

const META: BlockMeta = BlockMeta {
    node: 5,
    version: 2,
    part: 1,
    block: 9,
};

#[test]
fn random_block_seals_use_unique_nonces_and_fixed_overhead() {
    let c = cipher();
    let a = c.seal(META, b"hello").unwrap();
    let b = c.seal(META, b"hello").unwrap();
    assert_eq!(a.len() as u64, 5 + BLOCK_OVERHEAD);
    assert_ne!(a, b, "random nonce per block");
    assert_eq!(c.open(META, &a).unwrap(), b"hello");
    assert_eq!(c.open(META, &c.seal(META, b"").unwrap()).unwrap(), b"");
}

#[test]
fn encrypted_upload_retries_reproduce_bytes_only_for_the_same_publication() {
    let c = cipher();
    let first = UploadId::new_random().unwrap();
    let next = UploadId::new_random().unwrap();
    let a = c.seal_for_upload(META, first, b"hello").unwrap();
    let retry = c.seal_for_upload(META, first, b"hello").unwrap();
    let changed = c.seal_for_upload(META, next, b"hello").unwrap();
    assert_eq!(a, retry);
    assert_ne!(a, changed);
    assert_eq!(c.open(META, &a).unwrap(), b"hello");
}

#[test]
fn standalone_blobs_are_bound_to_their_aad_and_key() {
    let key = MasterKey(Zeroizing::new([7u8; 32]));
    let sealed = seal_blob(&key, b"header", b"snapshot bytes").unwrap();
    assert_eq!(
        open_blob(&key, b"header", &sealed).unwrap(),
        b"snapshot bytes"
    );
    assert!(open_blob(&key, b"other", &sealed).is_err());
    assert!(open_blob(&MasterKey(Zeroizing::new([8u8; 32])), b"header", &sealed).is_err());
    let mut bad = sealed.clone();
    bad[30] ^= 1;
    assert!(open_blob(&key, b"header", &bad).is_err());
}

#[test]
fn blocks_are_bound_to_their_position_and_integrity_protected() {
    let c = cipher();
    let sealed = c.seal(META, b"payload").unwrap();
    for other in [
        BlockMeta { node: 6, ..META },
        BlockMeta { version: 3, ..META },
        BlockMeta { part: 2, ..META },
        BlockMeta { block: 10, ..META },
    ] {
        assert!(c.open(other, &sealed).is_err());
    }
    for i in [0, 30, sealed.len() - 1] {
        let mut bad = sealed.clone();
        bad[i] ^= 1;
        assert!(c.open(META, &bad).is_err());
    }
    assert!(c.open(META, &sealed[..10]).is_err());
}

#[test]
fn a_hint_never_holds_or_gives_away_the_password() {
    let password = "Hunter2!";
    for bad in [
        "Hunter2!",
        "it is hunter2, ok?",
        "H U N T E R 2",
        "2retnuh backwards",
        "hunter",
    ] {
        assert!(!hint_is_safe(password, bad), "{bad}");
    }
    assert!(!hint_is_safe("!!??!!", "type !!??!! twice"));
    assert!(!hint_is_safe(password, &"x".repeat(MAX_HINT_CHARS + 1)));
    for good in ["", "the dog's name", "usual one, plus the year", "hu"] {
        assert!(hint_is_safe(password, good), "{good}");
    }
}
