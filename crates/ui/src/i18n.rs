//! Interface language: pt-BR and en-US.
//!
//! The English text written in the code is the key; English shows it unchanged and Portuguese
//! looks it up in the tables below. Widgets translate whatever text they are given, so a plain
//! literal in the view needs no extra call. Strings with values use [`tf!`], with `{}` for each
//! value in order; the template is the key.
//!
//! The current language is per thread: the window sets it at the start of every frame from the
//! saved preference, and tests (which run on their own threads) default to English.

mod pt_a;
mod pt_b;

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Lang {
    #[serde(rename = "pt-BR")]
    PtBr,
    #[default]
    #[serde(rename = "en-US")]
    EnUs,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::PtBr, Lang::EnUs];

    /// Stable code stored in the settings file and the installer's registry value.
    pub fn code(self) -> &'static str {
        match self {
            Lang::PtBr => "pt-BR",
            Lang::EnUs => "en-US",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        Lang::ALL
            .into_iter()
            .find(|l| l.code().eq_ignore_ascii_case(code.trim()))
    }

    /// Each language is named in itself, so it can be recognised whatever is selected now.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::PtBr => "Português (Brasil)",
            Lang::EnUs => "English (US)",
        }
    }

    /// Portuguese when the Windows display language is Portuguese (any region), else English.
    pub fn for_windows_langid(langid: u16) -> Lang {
        const LANG_PORTUGUESE: u16 = 0x16;
        if langid & 0x3ff == LANG_PORTUGUESE {
            Lang::PtBr
        } else {
            Lang::EnUs
        }
    }
}

thread_local! {
    static CURRENT: Cell<Lang> = const { Cell::new(Lang::EnUs) };
}

pub fn set_lang(lang: Lang) {
    CURRENT.with(|c| c.set(lang));
}

pub fn lang() -> Lang {
    CURRENT.with(Cell::get)
}

fn pt_table() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| {
        pt_a::PT_A
            .iter()
            .chain(pt_b::PT_B.iter())
            .copied()
            .collect()
    })
}

fn en_table() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| pt_entries().map(|(en, _)| (en, en)).collect())
}

/// English uses each source string as its own translation.
pub fn en_entries() -> impl Iterator<Item = (&'static str, &'static str)> {
    pt_entries().map(|(en, _)| (en, en))
}

/// Every (English, Portuguese) pair, for the completeness tests.
pub fn pt_entries() -> impl Iterator<Item = (&'static str, &'static str)> {
    pt_a::PT_A.iter().chain(pt_b::PT_B.iter()).copied()
}

/// The text in the current language. Text that is not a known key (a value from the agent, a
/// path) is returned unchanged.
pub fn tr(key: &str) -> Cow<'_, str> {
    tr_in(lang(), key)
}

pub fn tr_in(lang: Lang, key: &str) -> Cow<'_, str> {
    match lang {
        Lang::EnUs => en_table()
            .get(key)
            .map_or(Cow::Borrowed(key), |en| Cow::Borrowed(*en)),
        Lang::PtBr => pt_table()
            .get(key)
            .map_or(Cow::Borrowed(key), |pt| Cow::Borrowed(*pt)),
    }
}

/// Translate `template` and fill its `{}` slots with `args` in order.
pub fn trf(template: &str, args: &[String]) -> String {
    trf_in(lang(), template, args)
}

pub fn trf_in(lang: Lang, template: &str, args: &[String]) -> String {
    let text = tr_in(lang, template);
    let mut out = String::with_capacity(text.len() + 16);
    let mut args = args.iter();
    let mut rest: &str = &text;
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        if let Some(arg) = args.next() {
            out.push_str(arg);
        }
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// Like [`trf`] for values that only need `Display`.
pub fn trf_display(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    trf(template, &args)
}

/// `tf!("Mount {}", name)`: translated template with each value shown through `Display`.
#[macro_export]
macro_rules! tf {
    ($template:literal $(, $arg:expr)* $(,)?) => {
        $crate::i18n::trf_display($template, &[$(&$arg as &dyn ::std::fmt::Display),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn placeholders(s: &str) -> usize {
        s.matches("{}").count()
    }

    /// Source text of a string literal as the compiler reads it.
    fn unescape(raw: &str) -> String {
        let mut out = String::new();
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('u') => {
                    let hex: String = chars
                        .by_ref()
                        .skip_while(|c| *c == '{')
                        .take_while(|c| *c != '}')
                        .collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                Some('\n') => {
                    while chars.peek().is_some_and(|c| c.is_whitespace()) {
                        chars.next();
                    }
                }
                Some(other) => out.push(other),
                None => {}
            }
        }
        out
    }

    /// The code before the unit-test module. A `#[cfg(test)]` on a single item earlier in the
    /// file does not end it.
    fn production(source: &str) -> &str {
        let end = source.match_indices("#[cfg(test)]").find(|(at, found)| {
            let next = source[at + found.len()..].trim_start();
            next.starts_with("mod ") && next.lines().next().is_some_and(|l| l.ends_with('{'))
        });
        end.map_or(source, |(at, _)| &source[..at])
    }

    /// Every fixed sentence in the code, leaving out comments, logs and `expect` texts.
    fn sentences(source: &str) -> Vec<String> {
        let source = production(source).replace("'\"'", "' '");
        let bytes = source.as_bytes();
        let (mut at, mut statement, mut found) = (0, 0, Vec::new());
        while at < bytes.len() {
            match bytes[at] {
                b'/' if bytes.get(at + 1) == Some(&b'/') => {
                    while at < bytes.len() && bytes[at] != b'\n' {
                        at += 1;
                    }
                }
                b';' | b'{' | b'}' => statement = at + 1,
                b'"' => {
                    let start = at + 1;
                    let mut end = start;
                    while end < bytes.len() && bytes[end] != b'"' {
                        end += if bytes[end] == b'\\' { 2 } else { 1 };
                    }
                    let before = source[statement.min(at)..at].trim_end();
                    let text = unescape(&source[start..end.min(source.len())]);
                    if text.trim().contains(' ')
                        && !text.contains(['{', '}'])
                        && !before.contains("tracing::")
                        && !before.ends_with("expect(")
                    {
                        found.push(text);
                    }
                    at = end;
                }
                _ => {}
            }
            at += 1;
        }
        found
    }

    /// The agent's words reach the window as they are (replies, drive cards, notices), so every
    /// fixed sentence in these files needs a Portuguese entry. Add one, or list the text below
    /// with the reason a person never reads it.
    #[test]
    fn every_fixed_agent_sentence_is_translated() {
        const NEVER_SHOWN: &[&str] = &[
            // Damaged internal bookkeeping, only logged or retried.
            "no parent directory",
            "snapshot cursor has no parent",
            "pending publish has no parent",
            // Result of a channel rename, only logged.
            "no answer in time",
            // Thread name.
            "upload diagnostics",
            // Import jobs, which this window does not offer.
            "cancelled; the files that finished before the cancel stay published",
            "cancelled; nothing of it was published",
        ];
        let known: HashSet<&str> = pt_entries().map(|(en, _)| en).collect();
        let missing: Vec<String> = [
            include_str!("../../agent/src/agent.rs"),
            include_str!("../../agent/src/agent/recovery.rs"),
            include_str!("../../agent/src/drive.rs"),
            include_str!("../../agent/src/mounter.rs"),
        ]
        .into_iter()
        .flat_map(sentences)
        .filter(|s| !known.contains(s.as_str()) && !NEVER_SHOWN.contains(&s.as_str()))
        .collect();
        assert!(missing.is_empty(), "untranslated:\n{}", missing.join("\n"));
    }

    /// Static messages passed directly to the app's error protocol are visible in the UI too.
    fn error_literals(source: &str, call: &str, error_code_first: bool) -> Vec<String> {
        let source = production(source);
        let mut found = Vec::new();
        let mut cursor = 0;
        while let Some(at) = source[cursor..].find(call) {
            let args_at = cursor + at + call.len();
            let args = &source[args_at..];
            let value_at = if error_code_first {
                if !args.trim_start().starts_with("ErrorCode::") {
                    cursor = args_at;
                    continue;
                }
                let Some(comma) = args.find(',') else {
                    break;
                };
                comma + 1
            } else {
                0
            };
            let value = args[value_at..].trim_start();
            let value = value
                .strip_prefix("format!(")
                .map_or(value, |format| format.trim_start());
            if let Some(raw) = value.strip_prefix('"') {
                let mut end = 0;
                let bytes = raw.as_bytes();
                while end < bytes.len() && bytes[end] != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                if end < raw.len() {
                    let key = unescape(&raw[..end]);
                    if !key.contains(['{', '}']) {
                        found.push(key);
                    }
                }
            }
            cursor = args_at;
        }
        found
    }

    #[test]
    fn a_drive_saved_by_a_newer_version_is_said_in_portuguese() {
        assert_eq!(
            tr_in(
                Lang::PtBr,
                "This drive was saved by a newer version of TeleFS. Update TeleFS on this device"
            ),
            "Este drive foi salvo por uma versão mais nova do TeleFS. Atualize o TeleFS neste aparelho"
        );
    }

    #[test]
    fn settings_are_called_configuracoes_in_portuguese() {
        assert_eq!(
            tr_in(Lang::PtBr, "Drive settings"),
            "Configurações do drive"
        );
    }

    #[test]
    fn english_is_the_key_and_portuguese_looks_it_up() {
        assert_eq!(tr_in(Lang::EnUs, "Settings"), "Settings");
        assert_eq!(tr_in(Lang::PtBr, "Settings"), "Configurações");
        assert_eq!(tr_in(Lang::PtBr, "not a known key"), "not a known key");
        assert_eq!(
            trf_in(Lang::PtBr, "Mount {}", &["Fotos".into()]),
            "Montar Fotos"
        );
        assert_eq!(
            trf_in(
                Lang::EnUs,
                "Unmount {} before {}.",
                &["A".into(), "x".into()]
            ),
            "Unmount A before x."
        );
    }

    #[test]
    fn every_entry_is_filled_and_keeps_its_placeholders() {
        let mut seen = HashSet::new();
        for (en, pt) in pt_entries() {
            assert!(seen.insert(en), "duplicate key {en:?}");
            assert!(!pt.trim().is_empty(), "empty translation for {en:?}");
            assert_eq!(tr_in(Lang::EnUs, en), en, "missing en-US entry for {en:?}");
            assert_eq!(
                placeholders(en),
                placeholders(pt),
                "placeholders differ in {en:?} / {pt:?}"
            );
        }
    }

    /// UTF-8 read as Latin-1 turns every accented letter into "Ã" plus a C1/symbol byte.
    #[test]
    fn no_portuguese_text_is_double_encoded() {
        for (en, pt) in pt_entries() {
            let broken = pt
                .chars()
                .zip(pt.chars().skip(1))
                .any(|(a, b)| a == 'Ã' && ('\u{80}'..='\u{bf}').contains(&b));
            assert!(!broken, "double-encoded translation for {en:?}: {pt}");
        }
    }

    #[test]
    fn windows_portuguese_variants_select_pt_br() {
        assert_eq!(Lang::for_windows_langid(0x0416), Lang::PtBr); // Brazil
        assert_eq!(Lang::for_windows_langid(0x0816), Lang::PtBr); // Portugal
        assert_eq!(Lang::for_windows_langid(0x0409), Lang::EnUs);
        assert_eq!(Lang::for_windows_langid(0x040c), Lang::EnUs);
    }

    #[test]
    fn codes_round_trip() {
        for lang in Lang::ALL {
            assert_eq!(Lang::from_code(lang.code()), Some(lang));
        }
        assert_eq!(Lang::from_code(" PT-br "), Some(Lang::PtBr));
        assert_eq!(Lang::from_code("de-DE"), None);
    }

    /// Every static user-visible string and fixed backend error must have a Portuguese entry.
    #[test]
    fn no_visible_string_is_missing_from_either_locale() {
        const NOT_TEXT: &[&str] = &[
            "TeleFS",
            "WinFsp",
            "AutostartOptOut",
            "test dll marker",
            "the switch is always drawn",
            "snapshot failed: ",
            "QR login: ",
            "remote snapshot head ",
        ];
        let known_en: HashSet<&str> = en_entries().map(|(en, _)| en).collect();
        let known_pt: HashSet<&str> = pt_entries().map(|(en, _)| en).collect();
        let sources = [
            ("view.rs", include_str!("view.rs")),
            ("model.rs", include_str!("model.rs")),
            ("forms.rs", include_str!("forms.rs")),
            ("i18n.rs", include_str!("i18n.rs")),
            ("platform.rs", include_str!("platform.rs")),
            ("widgets.rs", include_str!("widgets.rs")),
            ("phone.rs", include_str!("phone.rs")),
            ("startup.rs", include_str!("startup.rs")),
            ("worker.rs", include_str!("worker.rs")),
            ("uploads.rs", include_str!("uploads.rs")),
            ("view/versions.rs", include_str!("view/versions.rs")),
            ("model/versions.rs", include_str!("model/versions.rs")),
            ("proxy.rs", include_str!("proxy.rs")),
        ];
        let mut missing = Vec::new();
        let mut visible = Vec::new();
        for (file, source) in sources {
            let source = source.split("#[cfg(test)]").next().unwrap_or(source);
            let mut rest = source;
            while let Some(start) = rest.find('"') {
                rest = &rest[start + 1..];
                let mut end = 0;
                let bytes = rest.as_bytes();
                while end < bytes.len() && bytes[end] != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                let raw = &rest[..end.min(rest.len())];
                rest = &rest[(end + 1).min(rest.len())..];
                let unescaped = unescape(raw);
                let literal = unescaped.as_str();
                let mut chars = literal.chars();
                let first = chars.next();
                let starts_like_ui_text = first.is_some_and(char::is_uppercase)
                    || (first.is_some_and(char::is_lowercase)
                        && (literal.chars().any(char::is_whitespace)
                            || (file == "model.rs" && matches!(literal, "channel" | "group"))
                            || (file == "view.rs" && literal == "starting")));
                let reads_like_text = starts_like_ui_text
                    && literal.chars().filter(|c| c.is_lowercase()).count() >= 3
                    && !literal.contains("::")
                    && !["Local", "Software", "Microsoft", "D:", "C:"]
                        .iter()
                        .any(|p| literal.starts_with(p));
                if reads_like_text && !NOT_TEXT.contains(&literal) {
                    visible.push((file, literal.to_owned()));
                    if !known_en.contains(literal) {
                        missing.push(format!("{file}: en-US {literal}"));
                    }
                    if !known_pt.contains(literal) {
                        missing.push(format!("{file}: pt-BR {literal}"));
                    }
                }
            }
        }

        for (file, source, call, error_code_first) in [
            (
                "agent.rs",
                include_str!("../../agent/src/agent.rs"),
                "err(",
                true,
            ),
            (
                "recovery.rs",
                include_str!("../../agent/src/agent/recovery.rs"),
                "err(",
                true,
            ),
            (
                "versions.rs",
                include_str!("../../agent/src/agent/versions.rs"),
                "err(",
                true,
            ),
            (
                "protocol.rs",
                include_str!("../../ipc/src/protocol.rs"),
                "Err(",
                false,
            ),
            (
                "conn.rs",
                include_str!("../../ipc/src/conn.rs"),
                "ErrorBody::new(",
                true,
            ),
        ] {
            for literal in error_literals(source, call, error_code_first) {
                visible.push((file, literal.clone()));
                if !known_en.contains(literal.as_str()) {
                    missing.push(format!("{file}: en-US {}", literal));
                }
                if !known_pt.contains(literal.as_str()) {
                    missing.push(format!("{file}: pt-BR {}", literal));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "strings missing from one or more locale tables:\n{}",
            missing.join("\n")
        );
        for (file, english) in visible {
            assert_eq!(
                tr_in(Lang::EnUs, &english),
                english,
                "missing en-US source text in {file}"
            );
        }
    }

    /// pt-BR calls a TeleFS drive "drive", never "disco" or "unidade" (drive letters aside).
    #[test]
    fn portuguese_calls_a_drive_only_drive() {
        let mut wrong = Vec::new();
        for (en, pt) in pt_entries() {
            let en_low = en.to_lowercase();
            if !en_low.contains("drive") || en_low.contains("drive letter") {
                continue;
            }
            let pt_low = pt.to_lowercase();
            // "disco" stays right where the English text also speaks of the hard disk
            let disk = en_low.contains("disk") || en_low.contains("ssd");
            let has = |word| {
                pt_low
                    .split(|c: char| !c.is_alphabetic())
                    .any(|w| w == word)
            };
            if has("unidade") || (!disk && has("disco")) {
                wrong.push(format!("{en} => {pt}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
