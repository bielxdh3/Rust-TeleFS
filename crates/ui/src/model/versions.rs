//! Earlier versions of the files of a mounted drive: its settings and the list.

use super::*;
use telefs_ipc::protocol::UNREADABLE_REQUEST;

/// The open versions window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VersionsView {
    pub drive: DriveId,
    pub name: String,
    /// The settings as the agent holds them; `None` until it says.
    pub saved: Option<VersionSettings>,
    /// The settings as the person is changing them.
    pub draft: VersionSettings,
    /// One page of the versions; `None` until it arrives.
    pub list: Option<VersionList>,
    /// The version waiting for a yes, and whether to restore it (else delete it).
    pub ask: Option<(u64, bool)>,
    /// The running agent is older than this window and knows nothing of versions.
    pub unsupported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VersionList {
    pub offset: u64,
    /// Versions on the drive, all pages.
    pub total: u64,
    pub entries: Vec<VersionItem>,
}

/// An agent that predates a request cannot read it, and says so this way.
fn unknown_to_the_agent(e: &ReplyError) -> bool {
    matches!(e, ReplyError::Server(b)
        if b.code == ErrorCode::BadRequest && b.message.starts_with(UNREADABLE_REQUEST))
}

impl Model {
    pub(super) fn open_versions(&mut self, id: DriveId) {
        let Some(name) = self.drive(&id).map(|d| d.name.clone()) else {
            return;
        };
        self.dialog = Some(Dialog::Versions(VersionsView {
            drive: id.clone(),
            name,
            ..Default::default()
        }));
        self.busy.insert(Busy::VersionSettings(id.clone()));
        self.request(
            RequestBody::GetVersionSettings { drive: id.clone() },
            Pending::VersionSettings(id.clone()),
        );
        self.list_versions(id, 0);
    }

    fn versions_view(&mut self, drive: &str) -> Option<&mut VersionsView> {
        match &mut self.dialog {
            Some(Dialog::Versions(view)) if view.drive == drive => Some(view),
            _ => None,
        }
    }

    pub(super) fn list_versions(&mut self, drive: DriveId, offset: u64) {
        self.busy.insert(Busy::Versions(drive.clone()));
        self.request(
            RequestBody::ListVersions {
                drive: drive.clone(),
                offset,
            },
            Pending::ListVersions(drive, offset),
        );
    }

    /// Another page of the list.
    pub(super) fn turn_versions_page(&mut self, offset: u64) {
        let Some(Dialog::Versions(view)) = &mut self.dialog else {
            return;
        };
        let drive = view.drive.clone();
        if !self.busy.contains(&Busy::Versions(drive.clone())) {
            view.ask = None;
            self.list_versions(drive, offset);
        }
    }

    pub(super) fn ask_version(&mut self, ask: Option<(u64, bool)>) {
        if let Some(Dialog::Versions(view)) = &mut self.dialog {
            view.ask = ask;
        }
    }

    /// The yes: restore or delete what was asked about.
    pub(super) fn confirm_version(&mut self) {
        let Some(Dialog::Versions(view)) = &mut self.dialog else {
            return;
        };
        let Some((id, restore)) = view.ask.take() else {
            return;
        };
        let drive = view.drive.clone();
        if !self.busy.insert(Busy::Versions(drive.clone())) {
            return;
        }
        if restore {
            self.request(
                RequestBody::RestoreVersion {
                    drive: drive.clone(),
                    id,
                },
                Pending::ChangeVersion(drive, true),
            );
        } else {
            self.request(
                RequestBody::DeleteVersion {
                    drive: drive.clone(),
                    id,
                },
                Pending::ChangeVersion(drive, false),
            );
        }
    }

    pub(super) fn save_version_settings(&mut self) {
        let Some(Dialog::Versions(view)) = &self.dialog else {
            return;
        };
        if view.saved.is_none() || view.saved == Some(view.draft) {
            return;
        }
        let (drive, settings) = (view.drive.clone(), view.draft);
        if self.busy.insert(Busy::VersionSettings(drive.clone())) {
            self.request(
                RequestBody::SetVersionSettings {
                    drive: drive.clone(),
                    settings,
                },
                Pending::SaveVersionSettings(drive, settings),
            );
        }
    }

    pub(super) fn set_show_version_change(&mut self, on: bool) {
        let Some(Dialog::Versions(view)) = &self.dialog else {
            return;
        };
        if on {
            self.prefs.versions_show_change.insert(view.drive.clone());
        } else {
            self.prefs.versions_show_change.remove(&view.drive);
        }
        self.save_prefs();
    }

    pub(super) fn on_version_settings(
        &mut self,
        drive: DriveId,
        result: Result<ResponseBody, ReplyError>,
    ) {
        self.busy.remove(&Busy::VersionSettings(drive.clone()));
        match result {
            Ok(ResponseBody::VersionSettings(settings)) => {
                if let Some(view) = self.versions_view(&drive) {
                    view.saved = Some(settings);
                    view.draft = settings;
                }
            }
            Ok(_) => {}
            Err(e) => self.versions_unread(&drive, &e),
        }
    }

    pub(super) fn on_version_list(
        &mut self,
        drive: DriveId,
        offset: u64,
        result: Result<ResponseBody, ReplyError>,
    ) {
        self.busy.remove(&Busy::Versions(drive.clone()));
        match result {
            Ok(ResponseBody::Versions { entries, total }) => {
                // what was on this page may be gone by now: go to the last one there is
                if entries.is_empty() && offset > 0 {
                    let page = VERSIONS_PAGE as u64;
                    let last = total.saturating_sub(1) / page * page;
                    self.list_versions(drive, last.min(offset.saturating_sub(page)));
                } else if let Some(view) = self.versions_view(&drive) {
                    view.list = Some(VersionList {
                        offset,
                        total,
                        entries,
                    });
                }
            }
            Ok(_) => {}
            Err(e) => self.versions_unread(&drive, &e),
        }
    }

    /// Nothing to show: say why, and do not stay on "Loading…".
    fn versions_unread(&mut self, drive: &str, e: &ReplyError) {
        if unknown_to_the_agent(e) {
            if let Some(view) = self.versions_view(drive) {
                view.unsupported = true;
            }
        } else if self.versions_view(drive).is_some() {
            self.dialog = None;
            self.fail(drive, e);
        }
    }

    pub(super) fn on_version_settings_saved(
        &mut self,
        drive: DriveId,
        settings: VersionSettings,
        result: Result<ResponseBody, ReplyError>,
    ) {
        self.busy.remove(&Busy::VersionSettings(drive.clone()));
        match result {
            Ok(_) => {
                if let Some(view) = self.versions_view(&drive) {
                    view.saved = Some(settings);
                }
                self.toast(ToastKind::Success, tr("Saved.").into_owned());
            }
            Err(e) => self.fail(&drive, &e),
        }
    }

    /// After a restore or a delete, done or refused, the drive's list may not be the one shown.
    pub(super) fn on_version_changed(
        &mut self,
        drive: DriveId,
        restored: bool,
        result: Result<ResponseBody, ReplyError>,
    ) {
        self.busy.remove(&Busy::Versions(drive.clone()));
        match result {
            Ok(_) => {
                let said = if restored {
                    tr("The version was restored.")
                } else {
                    tr("The version was deleted.")
                };
                self.toast(ToastKind::Success, said.into_owned());
            }
            Err(e) => self.fail(&drive, &e),
        }
        if let Some(view) = self.versions_view(&drive) {
            let offset = view.list.as_ref().map_or(0, |list| list.offset);
            self.list_versions(drive, offset);
        }
    }
}
