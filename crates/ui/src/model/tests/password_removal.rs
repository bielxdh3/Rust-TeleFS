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
