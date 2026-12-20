//! Normalized virtual paths and Windows name validation.

use crate::error::{CoreError, Result};

pub const MAX_COMPONENT_UTF16: usize = 255;

pub fn validate_component(name: &str) -> Result<()> {
    let bad = |why: &str| Err(CoreError::InvalidName(format!("{name:?}: {why}")));
    if name.is_empty() {
        return bad("empty");
    }
    if name.encode_utf16().count() > MAX_COMPONENT_UTF16 {
        return bad("longer than 255 UTF-16 units");
    }
    if name.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c)) {
        return bad("contains a forbidden character");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return bad("ends with a dot or space");
    }
    if is_reserved(name) {
        return bad("reserved device name");
    }
    Ok(())
}

fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let up = stem.to_uppercase();
    if matches!(
        up.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let mut chars = up.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    matches!(prefix.as_str(), "COM" | "LPT")
        && matches!(
            chars.next(),
            Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
        )
        && chars.next().is_none()
}

/// Case-insensitive comparison key (simple Unicode uppercase, like the NTFS upcase table).
pub fn name_key(name: &str) -> String {
    name.chars()
        .map(|c| {
            let mut up = c.to_uppercase();
            match (up.next(), up.next()) {
                (Some(u), None) => u,
                _ => c, // multi-char mappings (e.g. sharp s) are not part of simple case folding
            }
        })
        .collect()
}

/// Normalized absolute virtual path; the root has no components.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct VPath {
    components: Vec<String>,
}

impl VPath {
    pub fn root() -> Self {
        Self::default()
    }

    pub fn parse(s: &str) -> Result<Self> {
        let components = s
            .split(['/', '\\'])
            .filter(|c| !c.is_empty())
            .map(|c| validate_component(c).map(|()| c.to_owned()))
            .collect::<Result<_>>()?;
        Ok(Self { components })
    }

    pub fn components(&self) -> &[String] {
        &self.components
    }

    pub fn is_root(&self) -> bool {
        self.components.is_empty()
    }

    pub fn name(&self) -> Option<&str> {
        self.components.last().map(String::as_str)
    }

    pub fn parent(&self) -> Option<VPath> {
        let (_, rest) = self.components.split_last()?;
        Some(VPath {
            components: rest.to_vec(),
        })
    }

    pub fn join(&self, name: &str) -> Result<VPath> {
        validate_component(name)?;
        let mut components = self.components.clone();
        components.push(name.to_owned());
        Ok(VPath { components })
    }

    /// Case-insensitive key of the whole path.
    pub fn key(&self) -> String {
        self.components
            .iter()
            .map(|c| name_key(c))
            .collect::<Vec<_>>()
            .join("/")
    }
}

impl std::fmt::Display for VPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.components.is_empty() {
            return f.write_str("/");
        }
        for c in &self.components {
            write!(f, "/{c}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
