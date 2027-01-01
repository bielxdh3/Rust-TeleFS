#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{FakeBackend, Incoming};
    use crate::i18n::Lang;
    use crate::model::{Connection, Controller, Page, Screen, TELEGRAM_CHECK_EVERY};
    use crate::view::{ViewCache, render};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use std::time::Instant;
    use telefs_ipc::protocol::{AuthInfo, RequestBody, ResponseBody, StatusInfo};

    struct TestUi {
        model: Model,
        cache: ViewCache,
        actions: Vec<Action>,
    }

    fn model(auth: AuthInfo, proxy: Option<ProxyInfo>) -> Model {
        let mut model = Model::new(
            crate::settings::UiPrefs::default(),
            Default::default(),
            Instant::now(),
            1_800_000_000,
        );
        model.connection = Connection::Online;
        model.auth = Some(auth);
        model.page = Page::Settings;
        model.proxy = proxy;
        model
    }

    fn harness(model: Model) -> Harness<'static, TestUi> {
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1_080.0, 2_400.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    for action in render(ui, &mut state.model, &mut state.cache) {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                TestUi {
                    model,
                    cache: ViewCache::default(),
                    actions: Vec::new(),
                },
            );
        harness.run_steps(10);
        harness
    }

    fn saved(enabled: bool) -> ProxyInfo {
        ProxyInfo {
            enabled,
            host: "proxy.example".into(),
            port: 1080,
            user: Secret::new("person"),
            has_password: true,
        }
    }

    fn click(harness: &mut Harness<'static, TestUi>, role: egui::accesskit::Role, label: &str) {
        harness.get_by_role_and_label(role, label).click();
        harness.run_steps(4);
    }

    /// A text may be both a label and the name of the widget or banner it belongs to.
    fn shown(harness: &Harness<'static, TestUi>, text: &str) -> bool {
        harness.query_all_by_label(text).count() > 0
    }

    const BUTTON: egui::accesskit::Role = egui::accesskit::Role::Button;
    const SWITCH: egui::accesskit::Role = egui::accesskit::Role::Switch;

    #[test]
    fn the_card_has_a_switch_the_fields_and_both_buttons_in_both_languages() {
        for (lang, switch, fields, buttons) in [
            (
                Lang::EnUs,
                "Use a SOCKS5 proxy",
                [
                    "Server",
                    "Port",
                    "User name (optional)",
                    "Password (optional)",
                ],
                ["Save", "Test"],
            ),
            (
                Lang::PtBr,
                "Usar um proxy SOCKS5",
                [
                    "Servidor",
                    "Porta",
                    "Usuário (opcional)",
                    "Senha (opcional)",
                ],
                ["Salvar", "Testar"],
            ),
        ] {
            let mut model = model(AuthInfo::LoggedIn, Some(saved(false)));
            model.prefs.lang = Some(lang);
            let harness = harness(model);
            harness.get_by_role_and_label(SWITCH, switch);
            for field in fields {
                assert!(shown(&harness, field), "{field}");
            }
            for button in buttons {
                harness.get_by_role_and_label(BUTTON, button);
            }
        }
    }

    #[test]
    fn the_switch_sends_what_is_saved_and_keeps_the_saved_password() {
        let mut harness = harness(model(AuthInfo::LoggedIn, Some(saved(false))));
        click(&mut harness, SWITCH, "Use a SOCKS5 proxy");
        assert_eq!(
            harness.state().actions,
            vec![Action::SetProxy(ProxyForm {
                enabled: true,
                host: "proxy.example".into(),
                port: 1080,
                user: Secret::new("person"),
                password: None,
            })]
        );
    }

    #[test]
    fn an_unusable_server_says_why_and_sends_nothing() {
        for (host, why) in [
            ("", "Type the proxy server."),
            (
                "tg://proxy?server=a",
                "Only a SOCKS5 proxy works. MTProto (tg://proxy) and HTTP proxies are not supported.",
            ),
        ] {
            let mut info = saved(false);
            info.host = host.into();
            let mut harness = harness(model(AuthInfo::LoggedIn, Some(info)));
            click(&mut harness, BUTTON, "Test");
            assert!(shown(&harness, why), "{why}");
            click(&mut harness, SWITCH, "Use a SOCKS5 proxy");
            assert_eq!(harness.state().actions, vec![], "{host}");
        }
    }

    #[test]
    fn each_test_result_says_which_part_failed() {
        for (found, text) in [
            (ProxyCheck::Works, "The proxy works: Telegram answered."),
            (
                ProxyCheck::Unreachable,
                "The proxy cannot be reached. Check the server and the port.",
            ),
            (
                ProxyCheck::Login,
                "The proxy refused the user name or password.",
            ),
            (
                ProxyCheck::NoAnswer,
                "The proxy answers, but Telegram does not answer through it.",
            ),
        ] {
            let mut model = model(AuthInfo::LoggedIn, Some(saved(false)));
            model.proxy_test = Some(found);
            assert!(shown(&harness(model), text), "{text}");
        }
    }

    #[test]
    fn the_proxy_is_recommended_and_reachable_before_sign_in() {
        for auth in [AuthInfo::LoggedOut, AuthInfo::Checking] {
            let mut model = model(auth.clone(), Some(saved(false)));
            model.telegram_unreachable = true;
            let mut harness = harness(model);
            assert!(shown(&harness, "Telegram does not answer"));
            click(&mut harness, BUTTON, "Set up a proxy");
            harness.get_by_role_and_label(SWITCH, "Use a SOCKS5 proxy");
            click(&mut harness, BUTTON, "Back");
            assert!(!shown(&harness, "Use a SOCKS5 proxy"), "{auth:?}");
        }
    }

    #[test]
    fn a_broken_proxy_can_be_reached_before_sign_in_without_a_recommendation() {
        let mut harness = harness(model(AuthInfo::LoggedOut, Some(saved(true))));
        assert!(!shown(&harness, "Telegram does not answer"));
        click(&mut harness, egui::accesskit::Role::Link, "Proxy settings");
        harness.get_by_role_and_label(SWITCH, "Use a SOCKS5 proxy");
    }

    struct Rig {
        c: Controller<FakeBackend>,
        t0: Instant,
    }

    impl Rig {
        fn connected() -> Self {
            let mut c = Controller::new(model(AuthInfo::Checking, None), FakeBackend::default());
            c.backend.inbox.push(Incoming::Connected);
            c.pump();
            let mut rig = Self {
                c,
                t0: Instant::now(),
            };
            rig.reply(
                &RequestBody::Status,
                ResponseBody::Status(StatusInfo {
                    protocol: 1,
                    agent_version: "0.1.0".into(),
                    uptime_secs: 1,
                    auth: AuthInfo::LoggedOut,
                    drives: 0,
                    mounted: 0,
                }),
            );
            rig
        }

        fn reply(&mut self, asked: &RequestBody, answer: ResponseBody) {
            let tag = self.c.backend.tag_of(|body| body == asked).unwrap();
            self.c.backend.inbox.push(Incoming::Reply {
                tag,
                result: Ok(answer),
            });
            self.c.pump();
        }

        fn checks(&self) -> usize {
            self.c
                .backend
                .bodies()
                .iter()
                .filter(|body| **body == RequestBody::CheckTelegram)
                .count()
        }

        fn after(&mut self, wait: std::time::Duration) {
            self.t0 += wait;
            self.c.model.tick(self.t0, 1_800_000_000);
            self.c.pump();
        }
    }

    #[test]
    fn telegram_is_checked_only_without_a_proxy_and_not_too_often() {
        let mut rig = Rig::connected();
        assert_eq!(
            rig.c.model.screen(),
            Screen::Login(crate::model::LoginStep::Qr)
        );
        rig.reply(
            &RequestBody::GetProxy,
            ResponseBody::Proxy {
                proxy: saved(false),
            },
        );
        assert_eq!(rig.checks(), 1);
        rig.after(TELEGRAM_CHECK_EVERY * 2);
        assert_eq!(rig.checks(), 1, "the first one has not come back");
        rig.reply(
            &RequestBody::CheckTelegram,
            ResponseBody::TelegramReach { unreachable: true },
        );
        assert!(rig.c.model.telegram_unreachable);
        rig.after(TELEGRAM_CHECK_EVERY);
        assert_eq!(rig.checks(), 2);

        let form = Draft::of(&saved(false)).form(true);
        rig.c.act(Action::SetProxy(form.clone()));
        rig.reply(&RequestBody::SetProxy { proxy: form }, ResponseBody::Ack);
        rig.reply(
            &RequestBody::GetProxy,
            ResponseBody::Proxy { proxy: saved(true) },
        );
        // the answer to a check asked before the proxy was on does not count
        rig.reply(
            &RequestBody::CheckTelegram,
            ResponseBody::TelegramReach { unreachable: true },
        );
        assert!(!rig.c.model.telegram_unreachable);
        rig.after(TELEGRAM_CHECK_EVERY * 3);
        assert_eq!(rig.checks(), 2);
    }
}
