//! Transport errors and what to do about them (names from core.telegram.org/api/errors).

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TgError {
    /// An RPC error; `name` has its numeric suffix removed and put in `value`
    /// (`FLOOD_WAIT_31` -> name `FLOOD_WAIT`, value 31).
    #[error("rpc error {code} {name}{}", value.map(|v| format!(" ({v})")).unwrap_or_default())]
    Rpc {
        code: i32,
        name: String,
        value: Option<u32>,
    },
    /// Connection problem (reset, timeout): retrying is valid, the pool reconnects.
    #[error("connection error: {0}")]
    Io(String),
    #[error("{0}")]
    Other(String),
}

impl TgError {
    /// Build an RPC error. A trailing numeric suffix is split off into `value`
    /// (`FLOOD_WAIT_31` becomes name `FLOOD_WAIT`, value 31), as grammers does.
    pub fn rpc(code: i32, name: &str, value: Option<u32>) -> Self {
        if value.is_none()
            && let Some((base, digits)) = name.rsplit_once('_')
            && let Ok(n) = digits.parse::<u32>()
        {
            return Self::Rpc {
                code,
                name: base.to_owned(),
                value: Some(n),
            };
        }
        Self::Rpc {
            code,
            name: name.to_owned(),
            value,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Rpc { name, .. } => Some(name),
            _ => None,
        }
    }

    /// The server lost a part of an upload. grammers reports `FILE_PART_17_MISSING` as
    /// `FILE_PART_MISSING` with value 17, so both spellings count.
    pub fn is_missing_part(&self) -> bool {
        matches!(
            self.name(),
            Some("FILE_PART_X_MISSING" | "FILE_PART_MISSING")
        )
    }
}

/// `saveFilePart` answered `false`: the server did not keep the part, which is sent again.
pub const REFUSED_PART: &str = "the server refused a file part";

/// What the transfer layer must do about an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Wait this many seconds, then retry.
    Flood(u32),
    /// Repeat the request on this data center.
    FileMigrate(i32),
    /// Re-fetch the message to get a fresh file reference, then retry once.
    RefreshFileReference,
    /// The data center does not know our authorization (needs export/import).
    ReauthDc,
    /// Transient connection failure: retry with backoff.
    RetryNow,
    Fatal,
}

pub fn classify(e: &TgError) -> Action {
    match e {
        TgError::Rpc {
            code: 420,
            name,
            value: Some(s),
        } if name == "FLOOD_WAIT" || name == "FLOOD_PREMIUM_WAIT" || name == "SLOWMODE_WAIT" => {
            Action::Flood(*s)
        }
        TgError::Rpc {
            name,
            value: Some(dc),
            ..
        } if matches!(
            name.as_str(),
            "FILE_MIGRATE" | "PHONE_MIGRATE" | "NETWORK_MIGRATE" | "USER_MIGRATE" | "STATS_MIGRATE"
        ) =>
        {
            Action::FileMigrate(*dc as i32)
        }
        TgError::Rpc { name, .. }
            if name == "FILE_REFERENCE_EXPIRED" || name == "FILE_REFERENCE_INVALID" =>
        {
            Action::RefreshFileReference
        }
        TgError::Rpc { name, .. } if name == "AUTH_KEY_UNREGISTERED" => Action::ReauthDc,
        // INTERNAL (500), -503 Timeout and the other server-side answers: the request may succeed later
        TgError::Rpc { code, .. } if *code >= 500 || *code == -503 => Action::RetryNow,
        TgError::Io(_) => Action::RetryNow,
        TgError::Other(m) if m == REFUSED_PART => Action::RetryNow,
        _ => Action::Fatal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_documented_errors() {
        let c = |code, name, v| classify(&TgError::rpc(code, name, v));
        assert_eq!(c(420, "FLOOD_WAIT", Some(31)), Action::Flood(31));
        assert_eq!(c(420, "FLOOD_PREMIUM_WAIT", Some(7)), Action::Flood(7));
        assert_eq!(c(303, "FILE_MIGRATE", Some(4)), Action::FileMigrate(4));
        assert_eq!(
            c(400, "FILE_REFERENCE_EXPIRED", None),
            Action::RefreshFileReference
        );
        assert_eq!(
            c(400, "FILE_REFERENCE_INVALID", None),
            Action::RefreshFileReference
        );
        assert_eq!(c(401, "AUTH_KEY_UNREGISTERED", None), Action::ReauthDc);
        assert_eq!(c(500, "INTERNAL", None), Action::RetryNow);
        assert_eq!(c(400, "FILE_PART_X_MISSING", None), Action::Fatal);
        assert_eq!(classify(&TgError::Io("reset".into())), Action::RetryNow);
        assert_eq!(classify(&TgError::Other("x".into())), Action::Fatal);
    }

    #[test]
    fn numeric_suffixes_are_split_off_the_name() {
        assert_eq!(
            TgError::rpc(420, "FLOOD_WAIT_31", None),
            TgError::rpc(420, "FLOOD_WAIT", Some(31))
        );
        assert_eq!(
            classify(&TgError::rpc(420, "FLOOD_WAIT_31", None)),
            Action::Flood(31)
        );
        assert_eq!(
            classify(&TgError::rpc(303, "FILE_MIGRATE_4", None)),
            Action::FileMigrate(4)
        );
        assert_eq!(
            TgError::rpc(400, "PHONE_CODE_INVALID", None).name(),
            Some("PHONE_CODE_INVALID")
        );
    }

    #[test]
    fn server_timeouts_are_transient_like_an_internal_error() {
        // -503 Timeout and the other 5xx answers say the server did not finish, not that the request is wrong
        let c = |code, name, v| classify(&TgError::rpc(code, name, v));
        assert_eq!(c(-503, "Timeout", None), Action::RetryNow);
        assert_eq!(c(503, "SERVER_UNAVAILABLE", None), Action::RetryNow);
        assert_eq!(c(400, "PHONE_CODE_INVALID", None), Action::Fatal);
    }

    #[test]
    fn display_is_readable() {
        assert_eq!(
            TgError::rpc(420, "FLOOD_WAIT", Some(5)).to_string(),
            "rpc error 420 FLOOD_WAIT (5)"
        );
    }
}
