use super::*;
use crate::crypto::{MemoryKeyStore, create_key, unlock_key};

const CHEAP: KdfParams = KdfParams {
    memory_kib: 8,
    iterations: 1,
    parallelism: 1,
};
const DRIVE: i64 = 42;
const ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn master() -> MasterKey {
    MasterKey(Zeroizing::new([3; 32]))
}

/// Fixed bytes, so that what the typo test tries is the same on every run.
fn fixed_key() -> RecoveryKey {
    RecoveryKey(Zeroizing::new(std::array::from_fn(|i| {
        (i as u8).wrapping_mul(37).wrapping_add(11)
    })))
}

#[test]
fn a_recovery_key_is_written_in_groups_and_read_back_as_people_copy_it() {
    let key = RecoveryKey::new().unwrap();
    let text = key.text();
    let groups: Vec<&str> = text.split('-').collect();
    assert_eq!(groups.len(), 14);
    for group in &groups {
        assert_eq!(group.len(), 4);
        assert!(group.chars().all(|c| ALPHABET.contains(c)), "{group}");
    }
    assert_ne!(*text, *RecoveryKey::new().unwrap().text());

    // Lower case, other separators and the letters that look like digits.
    let copied = text
        .to_lowercase()
        .replace('-', " \n")
        .replace('0', "o")
        .replace('1', "l");
    for typed in [text.to_string(), copied, text.replace('-', "")] {
        assert_eq!(*RecoveryKey::parse(&typed).unwrap().text(), *text);
    }
}

#[test]
fn a_mistyped_recovery_key_is_refused() {
    let text = fixed_key().text().replace('-', "");
    let refused = |typed: &str| matches!(RecoveryKey::parse(typed), Err(CoreError::InvalidName(_)));
    for (at, was) in text.char_indices() {
        let other = if was == 'X' { "Y" } else { "X" };
        let mut typed = text.clone();
        typed.replace_range(at..=at, other);
        assert!(refused(&typed), "character {at}");
    }
    assert!(refused(&text[1..]));
    assert!(refused(&format!("{text}7")));
    assert!(refused(&text.replacen(|_: char| true, "U", 1)));
    assert!(refused(""));
}

/// The check is 20 bits: about one mistake in a million gets through, and then fails to open.
#[test]
fn the_check_catches_a_single_typo_and_a_swap_of_neighbours() {
    let mut missed = 0;
    for seed in 0..200u8 {
        let key = RecoveryKey(Zeroizing::new(std::array::from_fn(|i| {
            (i as u8).wrapping_mul(31).wrapping_add(seed)
        })));
        let text = key.text().replace('-', "").into_bytes();
        let typos = (0..text.len()).flat_map(|at| ALPHABET.bytes().map(move |c| (at, c)));
        let typos = typos.map(|(at, c)| {
            let mut typed = text.clone();
            typed[at] = c;
            typed
        });
        let swaps = (1..text.len()).map(|at| {
            let mut typed = text.clone();
            typed.swap(at - 1, at);
            typed
        });
        for typed in typos.chain(swaps).filter(|typed| *typed != text) {
            let typed = String::from_utf8(typed).unwrap();
            missed += u32::from(RecoveryKey::parse(&typed).is_ok());
        }
    }
    // About 360 000 mistakes, on fixed keys.
    assert!(missed <= 3, "{missed} mistakes were read as keys");
}

#[test]
fn the_recovery_key_alone_opens_its_envelope_and_no_other_key_does() {
    let (master, key) = (master(), fixed_key());
    let envelope = seal(&master, &key, None, DRIVE).unwrap();
    assert!(!needs_phone(&envelope).unwrap());
    assert_eq!(open(&envelope, &key, None, DRIVE).unwrap(), master);
    // A phone that has a half does not spoil a key that needs none.
    let half = PhoneHalf::new().unwrap();
    assert_eq!(open(&envelope, &key, Some(&half), DRIVE).unwrap(), master);

    let other = RecoveryKey::new().unwrap();
    for refused in [
        open(&envelope, &other, None, DRIVE),
        open(&envelope, &key, None, DRIVE + 1),
    ] {
        assert!(matches!(refused, Err(CoreError::BadPassword)));
    }
}

#[test]
fn with_both_required_neither_the_key_nor_the_phone_opens_the_envelope() {
    let (master, key) = (master(), fixed_key());
    let half = PhoneHalf::new().unwrap();
    let envelope = seal(&master, &key, Some(&half), DRIVE).unwrap();
    assert!(needs_phone(&envelope).unwrap());
    assert_eq!(open(&envelope, &key, Some(&half), DRIVE).unwrap(), master);

    assert!(matches!(
        open(&envelope, &key, None, DRIVE),
        Err(CoreError::KeyUnavailable)
    ));
    let another_phone = PhoneHalf::new().unwrap();
    let another_key = RecoveryKey::new().unwrap();
    assert!(matches!(
        open(&envelope, &key, Some(&another_phone), DRIVE),
        Err(CoreError::BadPassword)
    ));
    assert!(matches!(
        open(&envelope, &another_key, Some(&half), DRIVE),
        Err(CoreError::BadPassword)
    ));
    // Not a check in code: saying the key is enough does not make it so.
    let mut forged = envelope.clone();
    forged[1] = seal(&master, &key, None, DRIVE).unwrap()[1];
    assert!(matches!(
        open(&forged, &key, None, DRIVE),
        Err(CoreError::BadPassword)
    ));
}

#[test]
fn a_damaged_recovery_envelope_is_refused() {
    let (master, key) = (master(), fixed_key());
    let envelope = seal(&master, &key, None, DRIVE).unwrap();
    for at in 0..envelope.len() {
        let mut damaged = envelope.clone();
        damaged[at] ^= 0x40;
        assert!(open(&damaged, &key, None, DRIVE).is_err(), "byte {at}");
    }
    let mut longer = envelope.clone();
    longer.push(0);
    for damaged in [&envelope[..envelope.len() - 1], &longer[..], &[][..]] {
        assert!(matches!(
            open(damaged, &key, None, DRIVE),
            Err(CoreError::Integrity(_))
        ));
        assert!(matches!(needs_phone(damaged), Err(CoreError::Integrity(_))));
    }
}

#[test]
fn what_the_phone_keeps_is_read_back_and_a_half_is_not_the_master_key() {
    let PhoneSecret::Master(kept) =
        PhoneSecret::from_bytes(&PhoneSecret::Master(master()).to_bytes()).unwrap()
    else {
        panic!("the master key was expected");
    };
    assert_eq!(kept, master());

    let (half, key) = (PhoneHalf::new().unwrap(), fixed_key());
    let envelope = seal(&master(), &key, Some(&half), DRIVE).unwrap();
    let bytes = PhoneSecret::Half(half).to_bytes();
    let PhoneSecret::Half(half) = PhoneSecret::from_bytes(&bytes).unwrap() else {
        panic!("a half was expected");
    };
    assert_eq!(open(&envelope, &key, Some(&half), DRIVE).unwrap(), master());

    for damaged in [&bytes[1..], &[9; 33][..], &[][..]] {
        assert!(matches!(
            PhoneSecret::from_bytes(damaged),
            Err(CoreError::Integrity(_))
        ));
    }
}

#[test]
fn a_new_password_is_set_over_the_same_master_key_without_the_old_one() {
    let store = MemoryKeyStore::new();
    let master = create_key(&store, "forgotten", CHEAP).unwrap();
    let before = store.load().unwrap();

    assert!(matches!(
        set_password(&store, &master, "short", CHEAP),
        Err(CoreError::BadPassword)
    ));
    let hostile = KdfParams {
        memory_kib: u32::MAX,
        ..CHEAP
    };
    assert!(matches!(
        set_password(&store, &master, "new-password", hostile),
        Err(CoreError::Integrity(_))
    ));
    assert_eq!(store.load().unwrap(), before);

    set_password(&store, &master, "new-password", CHEAP).unwrap();
    assert_eq!(unlock_key(&store, "new-password").unwrap(), master);
    assert!(matches!(
        unlock_key(&store, "forgotten"),
        Err(CoreError::BadPassword)
    ));
}
