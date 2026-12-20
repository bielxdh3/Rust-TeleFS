use super::*;

#[test]
fn a_saved_login_still_being_checked_shows_the_loading_screen_not_the_login() {
    let env = Environment {
        winfsp: WinFsp::Missing,
        free_letters: vec![],
        autostart: false,
        system_lang: crate::i18n::Lang::EnUs,
        can_start_agent: true,
        pc_memory_bytes: Some(32 << 30),
    };
    let prefs = UiPrefs {
        setup_done: true,
        ..UiPrefs::default()
    };
    let mut m = Model::new(prefs, env, std::time::Instant::now(), 1_800_000_000);
    m.handle(Incoming::Connected);
    m.auth = Some(AuthInfo::Checking);
    assert_eq!(m.screen(), Screen::Loading);
}
