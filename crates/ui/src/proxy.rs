//! The proxy card (settings, and the screens before sign-in) and the banner that recommends it.

use crate::i18n::tr;
use crate::model::{Action, Model};
use crate::theme::{self, Palette};
use crate::widgets;
use telefs_ipc::protocol::Secret;
use telefs_ipc::proxy::{ProxyCheck, ProxyForm, ProxyInfo};

/// What is being typed; started over when what is saved changes.
#[derive(Clone, Default)]
struct Draft {
    base: Option<ProxyInfo>,
    host: String,
    port: String,
    user: String,
    password: String,
    why: Option<&'static str>,
}

impl Draft {
    fn of(saved: &ProxyInfo) -> Self {
        Self {
            base: Some(saved.clone()),
            host: saved.host.clone(),
            port: if saved.port == 0 {
                String::new()
            } else {
                saved.port.to_string()
            },
            user: saved.user.expose().to_owned(),
            password: String::new(),
            why: None,
        }
    }

    fn form(&self, enabled: bool) -> ProxyForm {
        ProxyForm {
            enabled,
            host: self.host.clone(),
            // what is not a port is refused by the check, as 0
            port: self.port.trim().parse().unwrap_or(0),
            user: Secret::new(self.user.clone()),
            // left blank: the saved password stays
            password: (!self.password.is_empty()).then(|| Secret::new(self.password.clone())),
        }
    }
}

/// Telegram is silent although there is internet: the way to set a proxy is one click away.
pub(crate) fn recommend(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    if !model.telegram_unreachable {
        return;
    }
    widgets::banner(
        ui,
        widgets::Tone::Warning,
        widgets::icon::WARNING,
        "Telegram does not answer",
        "There is an internet connection, so this network may be blocking Telegram. A proxy may help.",
        |ui| {
            if widgets::button(ui, widgets::Kind::Secondary, None, "Set up a proxy", true).clicked()
            {
                actions.push(Action::OpenProxy);
            }
        },
    );
    ui.add_space(theme::space::M);
}

/// Switch, server, port, login, Save and Test; nothing while the agent has not said what is saved.
pub(crate) fn card(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    let Some(saved) = &model.proxy else {
        return;
    };
    let id = egui::Id::unique("proxy-card");
    let mut draft = ui
        .data(|data| data.get_temp::<Draft>(id))
        .filter(|draft| draft.base.as_ref() == Some(saved))
        .unwrap_or_else(|| Draft::of(saved));
    widgets::card(ui, |ui| {
        widgets::title(ui, "Proxy", 18.0);
        ui.add_space(theme::space::M);
        let mut on = saved.enabled;
        widgets::toggle(ui, &mut on, "Use a SOCKS5 proxy", None);
        ui.add_space(theme::space::S);
        widgets::field(ui, "Server", &mut draft.host, "", false, 255);
        widgets::field(ui, "Port", &mut draft.port, "", false, 5);
        widgets::field(ui, "User name (optional)", &mut draft.user, "", false, 255);
        let hint = if saved.has_password { "Saved" } else { "" };
        widgets::field(
            ui,
            "Password (optional)",
            &mut draft.password,
            hint,
            true,
            255,
        );
        if let Some(why) = draft.why {
            let danger = Palette::current(ui.ctx()).danger;
            ui.label(egui::RichText::new(tr(why).into_owned()).color(danger));
        }
        ui.add_space(theme::space::S);
        let testing = model.testing_proxy();
        ui.horizontal_wrapped(|ui| {
            let save = widgets::button(ui, widgets::Kind::Primary, None, "Save", true).clicked();
            let test = widgets::button(
                ui,
                widgets::Kind::Secondary,
                None,
                if testing { "Testing…" } else { "Test" },
                !testing,
            )
            .clicked();
            if on != saved.enabled {
                let form = draft.form(on);
                match form.validate(on) {
                    Ok(()) => {
                        draft.why = None;
                        actions.push(Action::SetProxy(form));
                    }
                    // switching off never waits for what is typed to be right
                    Err(_) if !on => {
                        let form = Draft::of(saved).form(false);
                        actions.push(Action::SetProxy(form));
                    }
                    Err(why) => draft.why = Some(why),
                }
            } else if save || test {
                let form = draft.form(saved.enabled);
                match form.validate(test || saved.enabled) {
                    Ok(()) => {
                        draft.why = None;
                        actions.push(if test {
                            Action::TestProxy(form)
                        } else {
                            Action::SetProxy(form)
                        });
                    }
                    Err(why) => draft.why = Some(why),
                }
            }
        });
        if let Some(found) = model.proxy_test {
            ui.add_space(theme::space::S);
            let (tone, glyph, text) = match found {
                ProxyCheck::Works => (
                    widgets::Tone::Success,
                    widgets::icon::DONE,
                    "The proxy works: Telegram answered.",
                ),
                ProxyCheck::Unreachable => (
                    widgets::Tone::Danger,
                    widgets::icon::ERROR,
                    "The proxy cannot be reached. Check the server and the port.",
                ),
                ProxyCheck::Login => (
                    widgets::Tone::Danger,
                    widgets::icon::ERROR,
                    "The proxy refused the user name or password.",
                ),
                ProxyCheck::NoAnswer => (
                    widgets::Tone::Warning,
                    widgets::icon::WARNING,
                    "The proxy answers, but Telegram does not answer through it.",
                ),
            };
            widgets::banner(ui, tone, glyph, text, "", |_| {});
        }
    });
    ui.data_mut(|data| data.insert_temp(id, draft));
    ui.add_space(theme::space::M);
}

/// The way to the proxy before sign-in. `true` while its card is shown in place of the screen.
pub(crate) fn panel(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) -> bool {
    recommend(ui, model, actions);
    if !model.proxy_panel || model.proxy.is_none() {
        return false;
    }
    card(ui, model, actions);
    if widgets::button(ui, widgets::Kind::Secondary, None, "Back", true).clicked() {
        actions.push(Action::CloseProxy);
    }
    true
}

/// The quiet way in, for turning a proxy on or off when nothing was recommended.
pub(crate) fn link(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    if model.proxy.is_some() && widgets::link(ui, "Proxy settings").clicked() {
        actions.push(Action::OpenProxy);
    }
}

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
            self.count(&RequestBody::CheckTelegram)
        }

        fn count(&self, asked: &RequestBody) -> usize {
            self.c
                .backend
                .bodies()
                .iter()
                .filter(|body| *body == asked)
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
        let codes = rig.count(&RequestBody::AuthStartQr);
        rig.reply(&RequestBody::SetProxy { proxy: form }, ResponseBody::Ack);
        assert_eq!(
            rig.count(&RequestBody::AuthStartQr),
            codes + 1,
            "a fresh sign-in code over the new connection"
        );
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
