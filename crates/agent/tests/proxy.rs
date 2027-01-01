//! The proxy as the window sees it: saved with the secrets, applied at once, its login never shown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telefs_agent::config::Paths;
use telefs_agent::mounter::{MountHandle, Mounter};
use telefs_agent::proxy::{Answer, ProxyControl};
use telefs_agent::{Agent, AgentDeps, Timings};
use telefs_core::volume::Volume;
use telefs_ipc::conn::Handler;
use telefs_ipc::protocol::{DriveOptions, ErrorCode, RequestBody, ResponseBody, Secret};
use telefs_ipc::proxy::{ProxyCheck, ProxyForm, ProxyInfo};
use telefs_telegram::proxy::{ProxyError, ProxySettings};
use telefs_telegram::secrets::{ApiCreds, MemorySecretStore, SecretStore};
use telefs_telegram::storage::TelegramStorage;
use telefs_telegram::testing::FakeTransport;

struct NoMounter;

impl Mounter<TelegramStorage<FakeTransport>> for NoMounter {
    fn mount(
        &self,
        _: Volume<TelegramStorage<FakeTransport>>,
        _: &DriveOptions,
    ) -> Result<Box<dyn MountHandle>, String> {
        Err("nothing is mounted here".into())
    }
}

#[derive(Default)]
struct FakeControl {
    applied: Mutex<Vec<ProxySettings>>,
    tested: Mutex<Vec<ProxySettings>>,
    test_fails: Mutex<Option<ProxyError>>,
    internet: AtomicBool,
    answers: AtomicBool,
}

impl ProxyControl for FakeControl {
    fn apply(&self, settings: &ProxySettings) -> Result<(), ProxyError> {
        self.applied.lock().unwrap().push(settings.clone());
        Ok(())
    }

    fn test<'a>(&'a self, settings: &'a ProxySettings) -> Answer<'a, Result<(), ProxyError>> {
        self.tested.lock().unwrap().push(settings.clone());
        let result = self.test_fails.lock().unwrap().map_or(Ok(()), Err);
        Box::pin(async move { result })
    }

    fn telegram_answers(&self) -> Answer<'_, bool> {
        let answers = self.answers.load(Ordering::SeqCst);
        Box::pin(async move { answers })
    }

    fn has_internet(&self) -> bool {
        self.internet.load(Ordering::SeqCst)
    }
}

type Ag = Agent<FakeTransport, NoMounter>;

fn agent(dir: &tempfile::TempDir, secrets: &Arc<MemorySecretStore>) -> (Arc<Ag>, Arc<FakeControl>) {
    let agent = Agent::new(AgentDeps {
        transport: Arc::new(FakeTransport::new()),
        creds: ApiCreds {
            api_id: 12345,
            api_hash: "0123456789abcdef0123456789abcdef".into(),
        },
        secrets: secrets.clone(),
        mounter: NoMounter,
        paths: Paths::new(dir.path().join("agent")),
        timings: Timings::default(),
    })
    .unwrap();
    let control = Arc::new(FakeControl::default());
    agent.set_proxy_control(control.clone());
    (agent, control)
}

fn form(enabled: bool, password: Option<&str>) -> ProxyForm {
    ProxyForm {
        enabled,
        host: " proxy.example ".into(),
        port: 1080,
        user: Secret::new("login-name"),
        password: password.map(Secret::new),
    }
}

async fn info(agent: &Ag) -> ProxyInfo {
    match agent.handle(RequestBody::GetProxy).await.unwrap() {
        ResponseBody::Proxy { proxy } => proxy,
        other => panic!("{other:?}"),
    }
}

async fn save(agent: &Ag, proxy: ProxyForm) {
    let answer = agent.handle(RequestBody::SetProxy { proxy }).await;
    assert_eq!(answer.unwrap(), ResponseBody::Ack);
}

async fn unreachable(agent: &Ag) -> bool {
    match agent.handle(RequestBody::CheckTelegram).await.unwrap() {
        ResponseBody::TelegramReach { unreachable } => unreachable,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_proxy_is_off_by_default_then_applied_at_once_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let (first, control) = agent(&dir, &secrets);
    assert_eq!(info(&first).await, ProxyInfo::default());

    save(&first, form(true, Some("login-word"))).await;
    let applied = control.applied.lock().unwrap().clone();
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].host, "proxy.example");
    assert_eq!(applied[0].password, "login-word");

    // what the transport reads when it starts, and what the next agent shows
    let stored = ProxySettings::load(&*secrets).unwrap().unwrap();
    assert!(stored == applied[0]);
    let (second, _) = agent(&dir, &secrets);
    let shown = info(&second).await;
    assert!(shown.enabled && shown.has_password);
    assert_eq!(shown.user.expose(), "login-name");
    assert!(!format!("{shown:?}").contains("login-name"));
    assert!(
        !serde_json::to_string(&shown)
            .unwrap()
            .contains("login-word")
    );
}

#[tokio::test]
async fn a_blank_password_keeps_the_saved_one_and_no_user_means_none() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let (agent, control) = agent(&dir, &secrets);
    save(&agent, form(true, Some("login-word"))).await;
    save(&agent, form(false, None)).await;
    let last = control.applied.lock().unwrap().last().unwrap().clone();
    assert!(!last.enabled);
    assert_eq!(last.password, "login-word");

    let mut no_user = form(true, None);
    no_user.user = Secret::default();
    save(&agent, no_user).await;
    assert!(!info(&agent).await.has_password);
}

#[tokio::test]
async fn an_unsupported_proxy_is_refused_and_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let (agent, control) = agent(&dir, &secrets);
    let mut link = form(true, Some("login-word"));
    link.host = "tg://proxy?server=a&port=1&secret=ff".into();
    let error = agent
        .handle(RequestBody::SetProxy { proxy: link })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);
    assert!(error.message.contains("not supported"), "{}", error.message);
    assert!(!error.message.contains("login-"), "{}", error.message);
    assert!(control.applied.lock().unwrap().is_empty());
    assert!(ProxySettings::load(&*secrets).unwrap().is_none());
}

#[tokio::test]
async fn the_test_tells_the_failures_apart_and_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let (agent, control) = agent(&dir, &secrets);
    for (fails, found) in [
        (None, ProxyCheck::Works),
        (Some(ProxyError::Unreachable), ProxyCheck::Unreachable),
        (Some(ProxyError::Login), ProxyCheck::Login),
        (Some(ProxyError::Refused), ProxyCheck::NoAnswer),
        (Some(ProxyError::NoAnswer), ProxyCheck::NoAnswer),
    ] {
        *control.test_fails.lock().unwrap() = fails;
        let request = RequestBody::TestProxy {
            proxy: form(false, Some("login-word")),
        };
        let answer = agent.handle(request).await.unwrap();
        assert_eq!(answer, ResponseBody::ProxyChecked { result: found });
    }
    assert_eq!(control.tested.lock().unwrap().len(), 5);
    assert!(control.applied.lock().unwrap().is_empty());
    assert!(ProxySettings::load(&*secrets).unwrap().is_none());
}

#[tokio::test]
async fn a_proxy_is_recommended_only_with_internet_silence_and_no_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let (agent, control) = agent(&dir, &secrets);
    assert!(!unreachable(&agent).await, "no internet is not Telegram");
    control.internet.store(true, Ordering::SeqCst);
    assert!(unreachable(&agent).await);
    control.answers.store(true, Ordering::SeqCst);
    assert!(!unreachable(&agent).await);
    control.answers.store(false, Ordering::SeqCst);
    save(&agent, form(true, None)).await;
    assert!(!unreachable(&agent).await, "a proxy is already in use");
}

#[tokio::test]
async fn a_saved_proxy_that_cannot_be_read_shows_on_so_it_can_be_switched_off() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    secrets.put("proxy", b"not json login-word").unwrap();
    let (agent, _) = agent(&dir, &secrets);
    assert!(info(&agent).await.enabled);
    save(
        &agent,
        ProxyForm {
            port: 0,
            ..ProxyForm::default()
        },
    )
    .await;
    assert!(!info(&agent).await.enabled);
}
