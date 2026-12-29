//! Copying selected text.
//!
//! The window is built without egui's own clipboard, which keeps copied text to itself: this
//! plugin hands it to Windows, and adds "Copy" on a right click.

use crate::i18n::tr;
use egui::text_selection::LabelSelectionState;
use egui::{Context, FullOutput, Id, Key, Order, OutputCommand, Pos2, Ui};

type Write = Box<dyn FnMut(&str) + Send + Sync>;

pub struct CopySelected {
    write: Write,
    /// The text of the last selection made.
    selected: String,
    /// Where the right-click menu is open, and what it copies.
    menu: Option<(Pos2, String)>,
}

impl CopySelected {
    pub fn new(write: impl FnMut(&str) + Send + Sync + 'static) -> Self {
        Self {
            write: Box::new(write),
            selected: String::new(),
            menu: None,
        }
    }
}

impl egui::Plugin for CopySelected {
    fn debug_name(&self) -> &'static str {
        "copy selected text"
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        // a new press starts a new selection
        if ui.input(|input| input.pointer.primary_pressed()) {
            self.selected.clear();
        }
    }

    fn output_hook(&mut self, _ctx: &Context, output: &mut FullOutput) {
        for command in &output.platform_output.commands {
            match command {
                OutputCommand::CopyText(text) => (self.write)(text),
                OutputCommand::TextSelectionSettled(text) => self.selected.clone_from(text),
                _ => {}
            }
        }
    }
}

/// The right-click menu, drawn by the window each frame. It cannot be drawn by the plugin:
/// egui reaches every plugin while it creates the widget under the pointer.
pub fn menu(ctx: &Context) {
    let Some(plugin) = ctx.plugin_opt::<CopySelected>() else {
        return;
    };
    let (primary, secondary, escape, pointer) = ctx.input(|input| {
        (
            input.pointer.primary_pressed(),
            input.pointer.secondary_clicked(),
            input.key_pressed(Key::Escape),
            input.pointer.interact_pos(),
        )
    });
    let selection = ctx.plugin::<LabelSelectionState>().lock().has_selection();
    let open = {
        let mut plugin = plugin.lock();
        if secondary
            && selection
            && !plugin.selected.is_empty()
            && let Some(at) = pointer
        {
            plugin.menu = Some((at, plugin.selected.clone()));
        }
        plugin.menu.clone()
    };
    let Some((at, text)) = open else {
        return;
    };
    let shown = egui::Area::new(Id::unique("copy-menu"))
        .order(Order::Tooltip)
        .fixed_pos(at)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .show(ui, |ui| ui.button(tr("Copy")).clicked())
                .inner
        });
    let outside = primary && pointer.is_none_or(|p| !shown.response.rect.contains(p));
    if shown.inner {
        ctx.copy_text(text);
    }
    if shown.inner || outside || escape {
        plugin.lock().menu = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, vec2};
    use egui_kittest::{Harness, kittest::Queryable as _};
    use std::sync::{Arc, Mutex};

    const TEXT: &str = "Selectable words";

    fn selected_harness() -> (Harness<'static>, Arc<Mutex<Vec<String>>>) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let sink = written.clone();
        let mut harness = Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .with_context_setup(move |ctx| {
                let sink = sink.clone();
                ctx.add_plugin(CopySelected::new(move |text| {
                    sink.lock().unwrap().push(text.to_owned());
                }));
            })
            .build_ui(|ui| {
                ui.label(TEXT);
                menu(ui.ctx());
            });
        harness.run();
        let rect = harness.get_by_label(TEXT).rect();
        let from = rect.left_center() + vec2(0.5, 0.0);
        let to = rect.right_center() + vec2(4.0, 0.0);
        harness.event(Event::PointerMoved(from));
        harness.event(button(from, PointerButton::Primary, true));
        harness.run();
        harness.event(Event::PointerMoved(to));
        harness.run();
        harness.event(button(to, PointerButton::Primary, false));
        harness.run();
        (harness, written)
    }

    fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn ctrl_c_on_selected_text_reaches_the_clipboard() {
        let (mut harness, written) = selected_harness();
        harness.event(Event::Copy);
        harness.run();
        assert_eq!(*written.lock().unwrap(), [TEXT]);
    }

    #[test]
    fn a_right_click_on_selected_text_offers_copy() {
        let (mut harness, written) = selected_harness();
        let at = harness.get_by_label(TEXT).rect().center();
        harness.event(Event::PointerMoved(at));
        harness.event(button(at, PointerButton::Secondary, true));
        harness.run();
        harness.event(button(at, PointerButton::Secondary, false));
        harness.run();
        harness.get_by_label("Copy").click();
        harness.run();
        assert_eq!(*written.lock().unwrap(), [TEXT]);
    }
}
