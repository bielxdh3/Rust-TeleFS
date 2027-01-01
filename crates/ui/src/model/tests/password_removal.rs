use super::*;

const REMOVED: &str = "The password of Drive d1 was removed.";
const STILL: &str =
    "No answer came back, and Drive d1 still has its password. Wait a moment, then try again.";

fn removed(state: DriveState) -> DriveInfo {
    DriveInfo {
        password_removed: true,
        ..encrypted(state)
    }
}

fn remove_request() -> RequestBody {
    RequestBody::RemovePassword {
        drive: "d1".into(),
        password: Secret::new("the password"),
    }
}

fn is_removal(b: &RequestBody) -> bool {
    matches!(b, RequestBody::RemovePassword { .. })
}

fn lost_answer() -> Result<ResponseBody, ReplyError> {
    Err(ReplyError::Transport("The agent request timed out.".into()))
}

fn list(r: &mut Rig, drives: Vec<DriveInfo>) {
    r.reply(
        |b| *b == RequestBody::ListDrives,
        Ok(ResponseBody::Drives { drives }),
    );
}

fn shown(r: &Rig) -> (String, Option<String>) {
    match &r.m().dialog {
        Some(Dialog::RemovePassword {
            password, error, ..
        }) => (password.0.clone(), error.clone()),
        other => panic!("{other:?}"),
    }
}

fn type_and_submit(r: &mut Rig) {
    let Some(Dialog::RemovePassword { password, .. }) = &mut r.c.model.dialog else {
        panic!("{:?}", r.c.model.dialog)
    };
    *password = SecretText("the password".into());
    r.act(Action::SubmitRemovePassword);
}

fn asked() -> Rig {
    let mut r = Rig::logged_in(vec![encrypted(DriveState::Mounted)]);
    r.act(Action::AskRemovePassword("d1".into()));
    r
}

fn sending() -> Rig {
    let mut r = asked();
    type_and_submit(&mut r);
    assert_eq!(r.take_sent(), vec![remove_request()]);
    r
}

fn said(r: &Rig, text: &str) -> usize {
    r.toast_texts().iter().filter(|(_, t)| t == text).count()
}

#[test]
fn removing_the_password_asks_for_it_and_sends_it_once() {
    let mut r = asked();
    r.act(Action::SubmitRemovePassword);
    assert_eq!(r.take_sent(), vec![]);
    assert_eq!(shown(&r).1.as_deref(), Some("Enter the current password."));

    type_and_submit(&mut r);
    assert_eq!(r.take_sent(), vec![remove_request()]);
    assert_eq!(shown(&r), (String::new(), None), "the typed password stays");

    r.act(Action::SubmitRemovePassword);
    r.act(Action::CloseDialog);
    assert_eq!(r.take_sent(), vec![]);
    assert_eq!(
        shown(&r),
        (String::new(), None),
        "the running request changed"
    );
}

#[test]
fn a_wrong_password_says_to_try_again() {
    let mut r = sending();
    r.reply(is_removal, server(ErrorCode::Locked, "wrong password"));
    assert_eq!(
        shown(&r),
        (String::new(), Some("Wrong password. Try again.".into()))
    );
    type_and_submit(&mut r);
    assert_eq!(r.take_sent(), vec![remove_request()]);
}

#[test]
fn a_drive_with_nothing_to_remove_says_what_to_do() {
    let mut r = sending();
    r.reply(
        is_removal,
        server(ErrorCode::Conflict, telefs_ipc::protocol::NO_PASSWORD),
    );
    assert_eq!(
        shown(&r).1.as_deref(),
        Some(
            "This drive has no password to remove. Close this window to see the drive as it is now."
        )
    );
    // what this window believed was out of date: it reads the drive again
    assert_eq!(r.take_sent(), vec![RequestBody::ListDrives]);
    list(&mut r, vec![removed(DriveState::Mounted)]);
    assert_eq!(r.m().dialog, None);
    assert_eq!(said(&r, REMOVED), 1);
}

#[test]
fn a_removal_is_said_once() {
    let mut r = sending();
    r.reply(is_removal, Ok(ResponseBody::Ack));
    r.event(Event::Drive(removed(DriveState::Mounted)));
    assert_eq!(r.m().dialog, None);
    assert!(r.m().drives[0].password_removed);
    assert_eq!(
        r.toast_texts(),
        vec![(ToastKind::Success, REMOVED.to_owned())]
    );
}

#[test]
fn a_lost_answer_reads_the_drive_and_says_it_was_removed() {
    let mut r = sending();
    r.reply(is_removal, lost_answer());
    assert_eq!(r.take_sent(), vec![RequestBody::ListDrives]);
    assert!(
        r.toast_texts().iter().all(|(k, _)| *k != ToastKind::Error),
        "{:?}",
        r.toast_texts()
    );
    list(&mut r, vec![removed(DriveState::Mounted)]);
    assert_eq!(r.m().dialog, None);
    assert_eq!(said(&r, REMOVED), 1);
}

#[test]
fn a_lost_answer_reads_the_drive_and_says_it_still_has_a_password() {
    let mut r = sending();
    r.reply(is_removal, lost_answer());
    list(&mut r, vec![encrypted(DriveState::Mounted)]);
    assert_eq!(shown(&r).1.as_deref(), Some(STILL));
    // and it may still turn true by itself
    r.event(Event::Drive(removed(DriveState::Mounted)));
    assert_eq!(r.m().dialog, None);
    assert_eq!(said(&r, REMOVED), 1);
}

#[test]
fn a_lost_connection_while_removing_still_says_how_the_drive_is() {
    let mut r = sending();
    r.incoming(Incoming::Disconnected {
        reason: "gone".into(),
    });
    r.reply(is_removal, lost_answer());
    r.incoming(Incoming::Connected);
    list(&mut r, vec![encrypted(DriveState::Mounted)]);
    assert_eq!(said(&r, STILL), 1, "{:?}", r.toast_texts());
}

#[test]
fn a_password_removed_elsewhere_closes_every_password_question() {
    let asks: [fn(DriveId) -> Action; 5] = [
        Action::AskUnlock,
        Action::AskChangePassword,
        Action::AskRecovery,
        Action::AskDisableEncryption,
        Action::AskRemovePassword,
    ];
    for ask in asks {
        let mut r = Rig::logged_in(vec![encrypted(DriveState::Mounted)]);
        r.act(ask("d1".into()));
        let open = r.m().dialog.clone();
        assert!(open.is_some());
        r.event(Event::Drive(removed(DriveState::Mounted)));
        assert_eq!(r.m().dialog, None, "{open:?}");
        assert_eq!(said(&r, REMOVED), 1, "{open:?}");
    }
}

#[test]
fn a_drive_already_without_a_password_is_not_announced() {
    let r = Rig::logged_in(vec![removed(DriveState::Stopped)]);
    assert_eq!(said(&r, REMOVED), 0);
}

#[test]
fn a_removed_password_leaves_nothing_to_ask() {
    let mut r = Rig::logged_in(vec![removed(DriveState::Stopped)]);
    let asks: [fn(DriveId) -> Action; 6] = [
        Action::AskUnlock,
        Action::AskChangePassword,
        Action::AskRecovery,
        Action::AskEnableEncryption,
        Action::AskDisableEncryption,
        Action::AskRemovePassword,
    ];
    for ask in asks {
        r.act(ask("d1".into()));
        assert_eq!(r.m().dialog, None);
        assert_eq!(r.take_sent(), vec![]);
    }
    // a tray menu drawn before the removal still offers to unlock
    r.act(Action::Tray(TrayCommand::Unlock("d1".into())));
    assert_eq!(r.m().dialog, None);
    // nothing of this PC's half is left to warn about
    r.act(Action::AskRemove("d1".into()));
    assert_eq!(r.take_sent(), vec![]);
}

#[test]
fn a_removed_password_takes_the_recovery_offer_with_it() {
    let mut r = Rig::logged_in(vec![encrypted(DriveState::Stopped)]);
    r.act(Action::AskRemove("d1".into()));
    let held = RequestBody::RecoveryHeld { drive: "d1".into() };
    r.reply(
        |b| *b == held,
        recovery_reply(recovery_of(true, true, true), None),
    );
    r.event(Event::Drive(removed(DriveState::Stopped)));
    assert_eq!(r.m().offered_recovery("d1"), None);
}

#[test]
fn the_removal_is_asked_only_of_a_mounted_drive() {
    for state in [DriveState::Stopped, DriveState::Locked, DriveState::Error] {
        let mut r = Rig::logged_in(vec![encrypted(state)]);
        r.act(Action::AskRemovePassword("d1".into()));
        assert_eq!(r.m().dialog, None, "{state:?}");
    }
}

#[test]
fn a_drive_unmounted_meanwhile_says_to_mount_it() {
    use crate::i18n::{Lang, set_lang};
    for (lang, text) in [
        (
            Lang::EnUs,
            "The drive is not mounted. Mount it, then try again.",
        ),
        (
            Lang::PtBr,
            "O drive não está montado. Monte o drive e tente de novo.",
        ),
    ] {
        set_lang(lang);
        let mut r = sending();
        r.reply(
            is_removal,
            server(ErrorCode::Conflict, "the drive is not mounted"),
        );
        assert_eq!(shown(&r).1.as_deref(), Some(text));
    }
    set_lang(Lang::EnUs);
}

#[test]
fn mounting_from_the_removal_dialog_keeps_it_open() {
    let mut r = sending();
    r.reply(
        is_removal,
        server(ErrorCode::Conflict, "the drive is not mounted"),
    );
    list(&mut r, vec![encrypted(DriveState::Stopped)]);
    r.mark();
    r.act(Action::Mount("d1".into()));
    assert_eq!(
        r.take_sent(),
        vec![RequestBody::Mount { drive: "d1".into() }]
    );
    assert_eq!(shown(&r), (String::new(), None));
}

/// A backup that cannot be published answers with the text the backup itself uses.
#[test]
fn a_removal_that_cannot_publish_says_why_in_both_languages() {
    use crate::i18n::{Lang, set_lang};
    use telefs_ipc::protocol::BACKUP_POSTPONED;
    let moved =
        "remote snapshot head 7 changed; the local catalog was kept as a conflict copy at C:/x.db";
    for (lang, raw, text) in [
        (Lang::EnUs, BACKUP_POSTPONED, BACKUP_POSTPONED),
        (
            Lang::PtBr,
            BACKUP_POSTPONED,
            "backup adiado até as alterações deste PC serem enviadas e informadas aos outros PCs; confira em Envios se há arquivos pausados ou com falha",
        ),
        (
            Lang::EnUs,
            moved,
            "Remote snapshot head 7 changed; the local catalog was kept as a conflict copy at C:/x.db",
        ),
        (
            Lang::PtBr,
            moved,
            "O cabeçalho remoto do instantâneo 7 mudou; o catálogo local foi preservado como cópia de conflito em C:/x.db",
        ),
    ] {
        set_lang(lang);
        let mut r = sending();
        r.reply(is_removal, server(ErrorCode::Conflict, raw));
        assert_eq!(shown(&r).1.as_deref(), Some(text));
        assert_eq!(r.take_sent(), vec![RequestBody::ListDrives]);
    }
    set_lang(Lang::EnUs);
}

#[test]
fn an_older_agent_says_to_restart() {
    let mut r = sending();
    r.reply(is_removal, server(ErrorCode::BadRequest, "unknown request"));
    assert_eq!(
        shown(&r).1.as_deref(),
        Some("The running TeleFS is older than this window. Restart TeleFS and try again.")
    );
}

#[test]
fn a_recovery_key_on_screen_goes_with_the_password() {
    let mut r = Rig::logged_in(vec![encrypted(DriveState::Mounted)]);
    r.c.model.dialog = Some(Dialog::RecoveryKey {
        drive: "d1".into(),
        key: Secret::new("AAAA-BBBB"),
        written: false,
    });
    r.event(Event::Drive(removed(DriveState::Mounted)));
    assert_eq!(r.m().dialog, None);
    assert_eq!(said(&r, REMOVED), 1);
}

/// A window that has not heard of the removal yet gets one of these two refusals.
#[test]
fn a_refusal_that_says_the_password_is_gone_reads_the_drive() {
    use telefs_ipc::protocol::{NO_PASSWORD, PASSWORD_REMOVED};
    let change: fn(&mut Rig) = |r| {
        r.act(Action::AskChangePassword("d1".into()));
        let Some(Dialog::ChangePassword {
            old, new, confirm, ..
        }) = &mut r.c.model.dialog
        else {
            panic!()
        };
        *old = SecretText("old password".into());
        *new = SecretText("new password".into());
        *confirm = SecretText("new password".into());
        r.act(Action::SubmitChangePassword);
    };
    let recovery: fn(&mut Rig) = |r| {
        r.act(Action::AskRecovery("d1".into()));
        let held = RequestBody::GetRecovery { drive: "d1".into() };
        r.reply(
            |b| *b == held,
            recovery_reply(recovery_of(false, false, false), None),
        );
        let Some(Dialog::Recovery { password, .. }) = &mut r.c.model.dialog else {
            panic!()
        };
        *password = SecretText("the password".into());
        r.mark();
        r.act(Action::SubmitRecovery(RecoveryChange::NewKey));
    };
    let turn_off: fn(&mut Rig) = |r| {
        r.act(Action::AskDisableEncryption("d1".into()));
        r.act(Action::ConfirmDisableEncryption);
    };
    let delete_files: fn(&mut Rig) = |r| {
        r.act(Action::AskDisableEncryption("d1".into()));
        r.act(Action::ConfirmRemoveEncryptedFiles);
    };
    let recover: fn(&mut Rig) = |r| {
        r.act(Action::AskUnlock("d1".into()));
        let held = RequestBody::GetRecovery { drive: "d1".into() };
        r.reply(
            |b| *b == held,
            recovery_reply(recovery_of(true, false, false), None),
        );
        r.act(Action::AskRecover("d1".into()));
        let Some(Dialog::Recover {
            key, new, confirm, ..
        }) = &mut r.c.model.dialog
        else {
            panic!()
        };
        *key = SecretText("the key".into());
        *new = SecretText("new password".into());
        *confirm = SecretText("new password".into());
        r.mark();
        r.act(Action::SubmitRecover);
    };
    for (send, refusal, state) in [
        (change, NO_PASSWORD, DriveState::Mounted),
        (recovery, NO_PASSWORD, DriveState::Mounted),
        (recover, NO_PASSWORD, DriveState::Locked),
        (turn_off, PASSWORD_REMOVED, DriveState::Mounted),
        (delete_files, PASSWORD_REMOVED, DriveState::Mounted),
    ] {
        let mut r = Rig::logged_in(vec![encrypted(state)]);
        send(&mut r);
        let sent = r.take_sent();
        let request = sent.last().expect("nothing sent").clone();
        r.reply(|b| *b == request, server(ErrorCode::Conflict, refusal));
        assert!(
            r.take_sent().contains(&RequestBody::ListDrives),
            "{request:?}"
        );
        list(&mut r, vec![removed(DriveState::Mounted)]);
        assert_eq!(r.m().dialog, None, "{request:?}");
        assert_eq!(said(&r, REMOVED), 1, "{request:?}");
    }
}

#[test]
fn settings_left_open_across_a_removal_do_not_ask_to_remember_the_password() {
    let mut r = Rig::logged_in(vec![encrypted(DriveState::Mounted)]);
    r.act(Action::OpenDriveSettings("d1".into()));
    let Some(Dialog::DriveSettings {
        remember_password, ..
    }) = &mut r.c.model.dialog
    else {
        panic!()
    };
    *remember_password = true;
    r.event(Event::Drive(removed(DriveState::Mounted)));
    r.mark();
    r.act(Action::SubmitDriveSettings);
    let sent = r.take_sent();
    assert!(!sent.is_empty(), "the rest of the settings is saved");
    assert!(
        !sent
            .iter()
            .any(|b| matches!(b, RequestBody::SetRememberPassword { .. })),
        "{sent:?}"
    );
}
