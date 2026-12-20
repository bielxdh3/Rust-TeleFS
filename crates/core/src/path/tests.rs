use super::*;
use proptest::prelude::*;

fn invalid(name: &str) {
    assert!(
        matches!(validate_component(name), Err(CoreError::InvalidName(_))),
        "{name:?} should be invalid"
    );
}

#[test]
fn accepts_ordinary_names() {
    for n in [
        "a",
        "report.pdf",
        "Ünïcode ñame",
        "dots.in.name",
        "a b",
        "日本語",
        "CONSOLE",
        "com10",
        "LPT0",
        ".hidden",
    ] {
        validate_component(n).unwrap_or_else(|e| panic!("{n:?}: {e}"));
    }
}

#[test]
fn rejects_reserved_device_names() {
    for n in [
        "CON",
        "con",
        "Prn",
        "AUX",
        "NUL",
        "COM1",
        "com9",
        "LPT1",
        "lpt9",
        "CON.txt",
        "nul.tar.gz",
        "COM1.",
        "COM\u{b9}",
        "LPT\u{b2}.log",
        "COM\u{b3}",
        "CONIN$",
        "conout$",
    ] {
        invalid(n);
    }
}

#[test]
fn rejects_invalid_characters_and_controls() {
    for n in [
        "a<b", "a>b", "a:b", "a\"b", "a/b", "a\\b", "a|b", "a?b", "a*b", "a\u{0}b", "a\tb",
        "a\u{1f}b",
    ] {
        invalid(n);
    }
}

#[test]
fn rejects_trailing_dot_space_empty_and_traversal() {
    for n in ["", "name.", "name ", ".", "..", "x. ", " ."] {
        invalid(n);
    }
}

#[test]
fn enforces_255_utf16_units() {
    validate_component(&"a".repeat(255)).unwrap();
    invalid(&"a".repeat(256));
    // U+1F600 is two UTF-16 units: 127 of them = 254, 128 = 256.
    validate_component(&"\u{1F600}".repeat(127)).unwrap();
    invalid(&"\u{1F600}".repeat(128));
}

#[test]
fn key_is_case_insensitive_and_unicode_aware() {
    assert_eq!(name_key("Readme.TXT"), name_key("readme.txt"));
    assert_eq!(name_key("straße"), name_key("STRAßE")); // simple mapping keeps ß
    assert_eq!(name_key("ñ"), name_key("Ñ"));
    assert_eq!(name_key("é"), name_key("É"));
    assert_ne!(name_key("a"), name_key("b"));
}

#[test]
fn parse_normalizes_separators_and_empty_components() {
    assert_eq!(VPath::parse("/").unwrap(), VPath::root());
    assert_eq!(VPath::parse("").unwrap(), VPath::root());
    let p = VPath::parse("\\a//b\\c/").unwrap();
    assert_eq!(p.components(), ["a", "b", "c"]);
    assert_eq!(p.to_string(), "/a/b/c");
    assert_eq!(p.name(), Some("c"));
    assert_eq!(p.parent().unwrap().to_string(), "/a/b");
    assert_eq!(VPath::root().parent(), None);
}

#[test]
fn parse_rejects_traversal_and_bad_components() {
    for s in ["/a/../b", "..", "/./a", "a/CON", "a/b:c"] {
        assert!(VPath::parse(s).is_err(), "{s}");
    }
}

#[test]
fn display_preserves_case_while_key_ignores_it() {
    let a = VPath::parse("/Docs/Plan.md").unwrap();
    let b = VPath::parse("/docs/PLAN.MD").unwrap();
    assert_eq!(a.to_string(), "/Docs/Plan.md");
    assert_ne!(a, b);
    assert_eq!(a.key(), b.key());
}

#[test]
fn join_validates() {
    let p = VPath::root().join("a").unwrap().join("b.txt").unwrap();
    assert_eq!(p.to_string(), "/a/b.txt");
    assert!(p.join("..").is_err());
    assert!(p.join("x/y").is_err());
}

proptest! {
    #[test]
    fn names_without_forbidden_chars_validate(name in "[A-Za-z0-9_\\-][A-Za-z0-9_ \\-]{0,40}[A-Za-z0-9_\\-]") {
        prop_assume!(!matches!(name.to_ascii_uppercase().as_str(), "CON"|"PRN"|"AUX"|"NUL"));
        prop_assume!(!(name.len() == 4 && (name.to_ascii_uppercase().starts_with("COM") || name.to_ascii_uppercase().starts_with("LPT"))));
        prop_assert!(validate_component(&name).is_ok());
    }

    #[test]
    fn any_forbidden_char_rejects(prefix in "[a-z]{0,5}", c in prop::sample::select(vec!['<','>',':','"','/','\\','|','?','*','\u{0}','\u{1f}']), suffix in "[a-z]{0,5}") {
        let name = format!("{prefix}{c}{suffix}");
        prop_assert!(validate_component(&name).is_err());
    }

    #[test]
    fn key_is_idempotent(s in "\\PC{1,30}") {
        let k = name_key(&s);
        prop_assert_eq!(name_key(&k), k);
    }

    #[test]
    fn parse_never_panics_and_never_yields_dots(s in "\\PC{0,60}") {
        if let Ok(p) = VPath::parse(&s) {
            for c in p.components() {
                prop_assert!(c != "." && c != "..");
                prop_assert!(validate_component(c).is_ok());
            }
            prop_assert_eq!(VPath::parse(&p.to_string()).unwrap(), p);
        }
    }

    #[test]
    fn key_ignores_ascii_case(s in "[A-Za-z0-9 ._-]{1,30}") {
        prop_assert_eq!(name_key(&s.to_ascii_lowercase()), name_key(&s.to_ascii_uppercase()));
    }
}
