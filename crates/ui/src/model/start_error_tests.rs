use super::*;
use telefs_ipc::start_error::StartError;

fn model() -> Model {
    let env = Environment {
        winfsp: WinFsp::Missing,
        free_letters: vec![],
        autostart: false,
        system_lang: crate::i18n::Lang::EnUs,
        can_start_agent: true,
        pc_memory_bytes: Some(32 << 30),
    };
    Model::new(
        UiPrefs::default(),
        env,
        std::time::Instant::now(),
        1_800_000_000,
    )
}

#[test]
fn the_start_error_is_kept_until_the_agent_connects() {
    let mut m = model();
    m.handle(Incoming::AgentStartError(Some(StartError::new("c", "d"))));
    assert_eq!(m.start_error().unwrap().code, "c");
    m.handle(Incoming::Connected);
    assert_eq!(m.start_error(), None);
}
