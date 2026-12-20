//! Per-user packaging helpers.

use std::path::{Path, PathBuf};

pub const PRODUCT_NAME: &str = "TeleFS";
pub const INSTALL_DIR_COMPONENTS: [&str; 2] = ["Programs", PRODUCT_NAME];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInstallPaths {
    pub install_dir: PathBuf,
    pub data_dir: PathBuf,
}

pub fn user_install_dir(local_app_data: &Path) -> PathBuf {
    INSTALL_DIR_COMPONENTS
        .iter()
        .fold(local_app_data.to_path_buf(), |path, part| path.join(part))
}

pub fn user_data_dir(roaming_app_data: &Path) -> PathBuf {
    roaming_app_data.join(PRODUCT_NAME)
}

pub fn user_install_paths(local_app_data: &Path, roaming_app_data: &Path) -> UserInstallPaths {
    UserInstallPaths {
        install_dir: user_install_dir(local_app_data),
        data_dir: user_data_dir(roaming_app_data),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    NotConfigured { current_version: &'static str },
}

pub fn check_for_updates() -> UpdateCheck {
    UpdateCheck::NotConfigured {
        current_version: env!("CARGO_PKG_VERSION"),
    }
}
