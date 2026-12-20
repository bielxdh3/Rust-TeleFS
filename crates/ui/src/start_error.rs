//! Why the agent could not start, as the window shows it. The agent leaves the reason in a file
//! (see `telefs_ipc::start_error`); known reasons get a plain-language text, unknown ones show
//! their detail only.

use telefs_ipc::start_error::{self, StartError};

/// Reasons with a friendly text.
pub const KNOWN_CODES: &[&str] = &[
    "missing_credentials",
    "logging_failed",
    "secret_store_failed",
    "session_failed",
    "pipe_name_failed",
    "pipe_failed",
    "runtime_failed",
    "agent_failed",
];

/// The English source text of a known reason (translated by the caller).
pub fn friendly(code: &str) -> Option<&'static str> {
    Some(match code {
        "missing_credentials" => "TeleFS does not have the Telegram access data it needs to start.",
        "logging_failed" => {
            "TeleFS could not create its log files. Check that its data folder can be written to."
        }
        "secret_store_failed" => {
            "TeleFS could not open the protected storage for your Telegram login."
        }
        "session_failed" => "TeleFS could not read your saved Telegram login.",
        "pipe_name_failed" => {
            "TeleFS could not set up the channel the window uses to talk to the agent."
        }
        "pipe_failed" => {
            "TeleFS could not open the channel the window uses to talk to the agent. Another copy may be using it."
        }
        "runtime_failed" => "TeleFS could not start its background engine.",
        "agent_failed" => "TeleFS could not start its drive service.",
        _ => return None,
    })
}

/// The reason left by the last failed start, from the same data folder the agent uses.
pub fn load() -> Option<StartError> {
    start_error::read(&telefs_ipc::data_dir::resolve()?)
}

#[cfg(test)]
fn load_from(
    data_dir: Option<std::path::PathBuf>,
    appdata: Option<std::path::PathBuf>,
) -> Option<StartError> {
    let root = telefs_ipc::data_dir::resolve_from(data_dir, None, appdata, |_| false)?;
    start_error::read(&root)
}

#[cfg(test)]
mod tests;
