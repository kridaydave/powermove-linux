use super::*;
use crate::seams::settings::SettingsHost;

/// Settings › Shortcuts in a window: its keys follow the profile's keymap,
/// and the page's actions land here.
impl crate::session::Controller {
    /// Keys, menus and the palette follow the stored keymap (the Settings
    /// page, an import, an extension or the agent may have changed it).
    /// Cheap when nothing changed: one revision compare.
    pub(crate) fn sync_keymap(&mut self) {
        let state = self.kernel.state();
        if self.keymap_revision == Some(state.revision) && !self.shortcuts_page.is_null() {
            return;
        }
        self.keymap_revision = Some(state.revision);
        let value = state.settings.get(SETTING).cloned();
        if value == self.keymap_seen && !self.shortcuts_page.is_null() {
            return;
        }
        let map = stored(&state);
        if value != self.keymap_seen {
            keymap::set_user(&map.bindings);
            SettingsHost::set_keymap(&mut *self.host.borrow_mut(), keymap::effective(&map));
        }
        self.keymap_seen = value;
        self.rebuild_shortcuts_page(&map);
    }
    fn rebuild_shortcuts_page(&mut self, map: &Keymap) {
        let stamp = self.shortcuts_page["stamp"].as_u64().unwrap_or(0) + 1;
        let mut page = fact(
            map,
            self.shortcut_recording.as_deref(),
            self.shortcut_asked.as_deref(),
        );
        page["stamp"] = json!(stamp);
        self.shortcuts_page = page;
    }
    fn store_keymap(&mut self, map: Keymap, cx: &mut gpui::Context<Self>) {
        let Ok(value) = pm_model::json::parse(&keymap::to_value(&map).to_string()) else {
            return;
        };
        let pending = self
            .kernel
            .state_transaction(pm_kernel::state::StateTransaction {
                ops: vec![pm_kernel::state::StateOp::Setting {
                    key: SETTING.into(),
                    value: Some(value),
                }],
                ..Default::default()
            });
        cx.spawn(async move |this, cx| {
            let landed = pending.await;
            let _ = this.update(cx, |c, cx| {
                match landed {
                    Some(Ok(_)) => {}
                    Some(Err(error)) => c.message = format!("Shortcuts were not saved: {error:?}"),
                    None => c.message = "Shortcuts were not saved: the profile closed".into(),
                }
                c.sync_keymap();
                c.update_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }
    pub(crate) fn shortcuts_action(
        &mut self,
        action: &Value,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let map = stored(&self.kernel.state());
        let recording = self.shortcut_recording.take();
        self.shortcut_asked = None;
        SettingsHost::record_next_key(&mut *self.host.borrow_mut(), false);
        match act(map.clone(), action) {
            Ok(Act::Store(next)) => self.store_keymap(next, cx),
            Ok(Act::Record(id)) => {
                // A second press (a double-click, a click on the listening
                // capsule) keeps listening: Escape is what stops it.
                let _ = recording;
                self.shortcut_recording = Some(id);
                SettingsHost::record_next_key(&mut *self.host.borrow_mut(), true);
            }
            Ok(Act::StopRecording) => {}
            Ok(Act::Import) => {
                let rx = crate::platform::paths(&self.host.borrow().window, false);
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Some(path)) = rx.recv().await else {
                        return;
                    };
                    let read = std::fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|text| import(&text));
                    let _ = this.update(cx, |c, cx| match read {
                        Ok(map) => c.store_keymap(map, cx),
                        Err(error) => {
                            c.message = error;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Ok(Act::Export) => {
                let rx = crate::platform::paths_named(
                    &self.host.borrow().window,
                    true,
                    "Powermove Shortcuts.json",
                );
                let text = export(&map);
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Some(path)) = rx.recv().await else {
                        return;
                    };
                    if let Err(error) = std::fs::write(&path, text) {
                        let _ = this.update(cx, |c, cx| {
                            c.message = format!("The shortcuts file was not written: {error}");
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Err(error) => self.message = error,
        }
        self.rebuild_shortcuts_page(&map);
        self.update_builtins(cx);
        cx.notify();
    }
    /// The key Settings › Shortcuts was waiting for.
    pub(crate) fn shortcut_recorded(&mut self, chord: &str, cx: &mut gpui::Context<Self>) {
        let map = stored(&self.kernel.state());
        let Some(id) = self.shortcut_recording.take() else {
            return;
        };
        let asked = self.shortcut_asked.take();
        match recorded(map.clone(), &id, chord, asked.as_deref()) {
            Recorded::Store(next) => self.store_keymap(next, cx),
            Recorded::Cancel => {}
            // Still recording: the row says who has the key; pressed again
            // it moves, Escape keeps the old one.
            Recorded::Ask { chord } => {
                self.shortcut_recording = Some(id);
                self.shortcut_asked = Some(chord);
                SettingsHost::record_next_key(&mut *self.host.borrow_mut(), true);
            }
            Recorded::Error(error) => {
                self.message = error;
                self.shortcut_recording = Some(id);
                SettingsHost::record_next_key(&mut *self.host.borrow_mut(), true);
            }
        }
        self.rebuild_shortcuts_page(&map);
        self.update_builtins(cx);
        cx.notify();
    }
}
