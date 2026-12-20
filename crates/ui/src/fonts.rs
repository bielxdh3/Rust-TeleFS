//! Fonts come from Windows itself: Segoe UI for text, Segoe Fluent Icons (Windows 11) or Segoe
//! MDL2 Assets (Windows 10) for icons, Cascadia Mono or Consolas for logs.
//!
//! Nothing is bundled, so the binary carries no font licences and the text looks like the rest
//! of Windows. A missing file is skipped; egui then draws a box for characters no font covers.

use crate::theme::{ICONS, SEMIBOLD};
use egui::{FontData, FontDefinitions, FontFamily};
use std::path::PathBuf;
use std::sync::Arc;

/// Candidate files per role, best first.
const REGULAR: &[&str] = &["segoeui.ttf"];
const BOLD: &[&str] = &["seguisb.ttf", "segoeuib.ttf"];
const ICON: &[&str] = &["SegoeIcons.ttf", "segmdl2.ttf"];
const MONO: &[&str] = &["CascadiaMono.ttf", "consola.ttf"];
/// Fallbacks for symbols and emoji in names people type.
const SYMBOLS: &[&str] = &["seguisym.ttf", "seguiemj.ttf"];

fn fonts_dir() -> Option<PathBuf> {
    std::env::var_os("WINDIR")
        .or_else(|| std::env::var_os("SystemRoot"))
        .map(|w| PathBuf::from(w).join("Fonts"))
}

/// Definitions built from the fonts found in `dir`.
pub fn definitions_from(dir: &std::path::Path) -> FontDefinitions {
    // Keep egui's bundled fonts at the end of every chain. Windows supplies the preferred
    // families, but a missing system font must still leave a usable UI instead of an empty face.
    let mut defs = FontDefinitions::default();
    let default_proportional = defs.families[&FontFamily::Proportional].clone();
    let default_monospace = defs.families[&FontFamily::Monospace].clone();
    let mut load = |key: &str, files: &[&str], first_only: bool| -> Vec<String> {
        let mut names = Vec::new();
        for f in files {
            if let Ok(bytes) = std::fs::read(dir.join(f)) {
                let name = format!("{key}:{f}");
                defs.font_data
                    .insert(name.clone(), Arc::new(FontData::from_owned(bytes)));
                names.push(name);
                if first_only {
                    break;
                }
            }
        }
        names
    };
    let regular = load("regular", REGULAR, true);
    let bold = load("bold", BOLD, true);
    let icons = load("icons", ICON, true);
    let mono = load("mono", MONO, true);
    let symbols = load("symbols", SYMBOLS, false);

    let family = |main: &[String], fallback: &[String]| -> Vec<String> {
        main.iter()
            .chain(regular.iter())
            .chain(symbols.iter())
            .chain(icons.iter())
            .chain(fallback.iter())
            .cloned()
            .collect()
    };
    defs.families.insert(
        FontFamily::Proportional,
        family(&regular, &default_proportional),
    );
    defs.families
        .insert(FontFamily::Monospace, family(&mono, &default_monospace));
    defs.families.insert(
        FontFamily::Name(SEMIBOLD.into()),
        family(&bold, &default_proportional),
    );
    defs.families.insert(
        FontFamily::Name(ICONS.into()),
        icons
            .iter()
            .chain(regular.iter())
            .chain(default_proportional.iter())
            .cloned()
            .collect(),
    );
    defs
}

/// Install the system fonts into `ctx`. Returns false when no Windows font folder was found.
pub fn install(ctx: &egui::Context) -> bool {
    match fonts_dir() {
        Some(dir) if dir.is_dir() => {
            ctx.set_fonts(definitions_from(&dir));
            true
        }
        _ => {
            // Still register the named families so layouts never refer to a missing family.
            ctx.set_fonts(definitions_from(std::path::Path::new("")));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_family_has_a_fallback_even_without_windows_fonts() {
        let d = definitions_from(std::path::Path::new("Z:/nowhere"));
        for f in [
            FontFamily::Proportional,
            FontFamily::Monospace,
            FontFamily::Name(SEMIBOLD.into()),
            FontFamily::Name(ICONS.into()),
        ] {
            assert!(!d.families[&f].is_empty(), "{f:?}");
        }
        assert!(
            !d.font_data.is_empty(),
            "egui's built-in fallback remains installed"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_provides_text_and_icon_fonts() {
        let dir = fonts_dir().unwrap();
        let d = definitions_from(&dir);
        assert!(!d.families[&FontFamily::Proportional].is_empty());
        assert!(
            !d.families[&FontFamily::Name(ICONS.into())].is_empty(),
            "Segoe Fluent Icons or Segoe MDL2 Assets"
        );
    }
}
