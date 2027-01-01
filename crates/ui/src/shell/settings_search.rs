use super::*;
use crate::settings::search::{Hit, Target};

pub(super) struct SettingsSearch {
    input: Entity<ComposerInput>,
    hits: Vec<Hit>,

    active: usize,
    results: gpui::ScrollHandle,
    _edits: Subscription,
}

impl Shell {
    fn settings_search(&mut self, cx: &mut Context<Self>) -> &mut SettingsSearch {
        self.settings_search.get_or_insert_with(|| {
            let input = cx.new(|cx| {
                ComposerInput::with_context("Search settings", "PaletteSearch", cx)
                    .with_text_metrics(13.0, 17.0)
                    .with_accessibility_role(gpui::Role::SearchInput)
                    .with_single_line()
                    .with_tab_stop()
            });
            let edits = cx.subscribe(&input, |shell: &mut Self, _, event, cx| {
                if matches!(event, ComposerInputEvent::Edited) {
                    shell.on_settings_search_edited(cx);
                }
            });
            SettingsSearch {
                input,
                hits: Vec::new(),
                active: 0,
                results: gpui::ScrollHandle::new(),
                _edits: edits,
            }
        })
    }

    pub(super) fn settings_searching(&self, cx: &App) -> bool {
        self.settings_search
            .as_ref()
            .is_some_and(|search| !search.input.read(cx).text().trim().is_empty())
    }

    pub(super) fn settings_search_focused(&self, window: &Window, cx: &App) -> bool {
        self.settings_search
            .as_ref()
            .is_some_and(|search| search.input.focus_handle(cx).is_focused(window))
    }

    fn on_settings_search_edited(&mut self, cx: &mut Context<Self>) {
        let Some(search) = self.settings_search.as_mut() else {
            return;
        };
        search.hits = settings::search::search(search.input.read(cx).text(), |section| {
            section.shown_in_nav()
        });
        search.active = 0;
        search.results.set_offset(Point::default());
        cx.notify();
    }

    fn open_settings_hit(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = self.settings_search.as_mut() else {
            return;
        };
        let Some(entry) = search.hits.get(ix).map(|hit| hit.entry) else {
            return;
        };
        search.active = ix;
        self.open_settings(entry.section, cx);
        settings::search::reveal(entry.target, window);
    }

    pub(super) fn focus_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.settings_search(cx).input.clone();
        window.focus(&input.focus_handle(cx), cx);
        input.update(cx, |input, cx| input.select_all_text(cx));
    }

    pub(super) fn reset_settings_search(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = &self.settings_search
            && !search.input.read(cx).text().is_empty()
        {
            search.input.update(cx, |input, cx| input.set_text("", cx));
        }
    }

    fn on_settings_search_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let Some(search) = self.settings_search.as_mut() else {
            return;
        };
        let typing = search.input.focus_handle(cx).is_focused(window);
        let last = search.hits.len().checked_sub(1).filter(|_| typing);
        match (event.keystroke.key.as_str(), last) {
            ("up", Some(_)) => search.active = search.active.saturating_sub(1),
            ("down", Some(last)) => search.active = (search.active + 1).min(last),
            ("enter", Some(_)) => {
                cx.stop_propagation();
                if !event.is_held {
                    let active = search.active;
                    self.open_settings_hit(active, window, cx);
                }
                return;
            }
            ("escape", _) if !search.input.read(cx).text().is_empty() => {
                cx.stop_propagation();
                let input = search.input.clone();
                input.update(cx, |input, cx| input.set_text("", cx));

                window.focus(&input.focus_handle(cx), cx);
                return;
            }
            _ => return,
        }
        search.results.scroll_to_item(search.active);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn render_settings_search_field(
        &mut self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let input = self.settings_search(cx).input.clone();
        let focus = input.focus_handle(cx);
        let empty = input.read(cx).text().is_empty();

        let mod_f_free = !ShortcutId::ALL
            .into_iter()
            .any(|id| id.available() && self.settings.keymap.get(id) == "mod-f");
        let idle = empty && !focus.is_focused(window) && mod_f_free;
        crate::surface_chrome::input()
            .id("settings-search")
            .debug_selector(|| "settings-search".into())
            .flex_none()
            .w_full()
            .h(px(32.0))
            .rounded(px(8.0))
            .cursor_text()
            .hover(|style| style.bg(crate::theme::ink(0.055)))
            .on_mouse_down(MouseButton::Left, {
                let focus = focus.clone();
                move |_, window, cx| {
                    window.focus(&focus, cx);
                    cx.stop_propagation();
                }
            })
            .on_key_down(cx.listener(Self::on_settings_search_key))
            .gap(px(8.0))
            .child(
                div().w(px(16.0)).flex_none().flex().justify_center().child(
                    icon(icons::MAGNIFER)
                        .size(px(14.0))
                        .text_color(theme.text_muted),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(17.0))
                    .overflow_hidden()
                    .child(input.clone()),
            )
            .when(idle, |field| {
                field.child(popover::kbd_hint(theme, &badge_combo("mod-f")))
            })
            .when(!empty, |field| {
                field.child(
                    div()
                        .id("settings-search-clear")
                        .role(gpui::Role::Button)
                        .aria_label("Clear search")
                        .tooltip(settings::widgets::text_tooltip("Clear search"))
                        .tab_index(0)
                        .focus_visible(|s| s.border_2().border_color(theme.accent))
                        .size(px(20.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(crate::theme::wash(0.08)))
                        .on_click(move |_, window, cx| {
                            input.update(cx, |input, cx| input.set_text("", cx));

                            window.focus(&focus, cx);
                        })
                        .child(
                            icon(icons::CLOSE)
                                .size(px(12.0))
                                .text_color(theme.text_muted),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_settings_search_results(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(search) = self.settings_search.as_ref() else {
            return Empty.into_any_element();
        };
        if search.hits.is_empty() {
            return command_palette::palette_empty(
                theme,
                "No matching settings",
                "Try a setting, page, or shortcut.",
            )
            .into_any_element();
        }
        let field = search.input.focus_handle(cx);
        let rows = search.hits.iter().enumerate().map(|(ix, hit)| {
            let entry = hit.entry;
            let active = ix == search.active;
            let key = format!("settings-search-{:?}", entry.target);
            let hover_key = format!("{key}-hover");
            let glyph = motion::hover_blend(
                &hover_key,
                if active { theme.text } else { theme.text_muted },
                theme.text,
            );
            let trail = match (entry.target, entry.group) {
                (Target::Page(_), _) => None,
                (_, Some(group)) => Some(format!("{} · {group}", entry.section.label())),
                (_, None) => Some(entry.section.label().to_string()),
            };
            let binding = match entry.target {
                Target::Shortcut(id) => Some(self.settings.keymap.get(id))
                    .filter(|combo| !combo.is_empty())
                    .map(badge_combo),
                Target::Setting(_) | Target::Page(_) => None,
            };
            let title = sidebar_faded_label(
                format!("{key}-title").into(),
                false,
                div()
                    .text_size(crate::typography::ui_rems(13.0))
                    .line_height(px(17.0))
                    .child(popover::search_highlight_ranges(
                        entry.title.into(),
                        hit.ranges.clone(),
                        theme,
                    )),
            );
            settings::widgets::section_tab(
                theme,
                active,
                if active { 1.0 } else { 0.0 },
                key.clone(),
                hover_key,
            )
            .debug_selector(move || format!("settings-search-hit-{ix}"))
            .role(gpui::Role::ListBoxOption)
            .aria_label(entry.title)
            .aria_selected(active)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, {
                let field = field.clone();
                move |_, window, cx| {
                    window.prevent_default();
                    window.focus(&field, cx);
                }
            })
            .on_mouse_move(cx.listener(move |this, _: &gpui::MouseMoveEvent, _, cx| {
                if let Some(search) = this.settings_search.as_mut()
                    && search.active != ix
                {
                    search.active = ix;
                    cx.notify();
                }
            }))
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_settings_hit(ix, window, cx)),
            )
            .child(icon(entry.section.icon()).size(px(16.0)).text_color(glyph))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(title)
                    .children(trail.map(|trail| {
                        sidebar_faded_label(
                            format!("{key}-trail").into(),
                            false,
                            div()
                                .text_size(crate::typography::ui_rems(11.0))
                                .line_height(px(14.0))
                                .font_weight(gpui::FontWeight::NORMAL)
                                .text_color(theme.text_muted)
                                .child(trail),
                        )
                    })),
            )
            .children(binding.map(|binding| popover::kbd_hint(theme, &binding)))
        });

        crate::edge_fade::edge_faded(
            16.0,
            true,
            true,
            div()
                .id("settings-search-results")
                .role(gpui::Role::ListBox)
                .aria_label("Settings search results")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&search.results)
                .px(px(Theme::SPACE_SM))
                .pt(px(Theme::SPACE_SM))
                .pb(px(Theme::SPACE_SM))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(rows),
        )
        .fade_overflow_y(&search.results)
        .into_any_element()
    }
}

#[cfg(feature = "appshots-fixture")]
impl Shell {
    pub fn fixture_settings_search(&mut self, query: &str, cx: &mut Context<Self>) {
        let input = self.settings_search(cx).input.clone();
        input.update(cx, |input, cx| input.set_text(query, cx));
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use space_theme::{AccentSelection, SurfacePreference, ThemeSelection};

    use super::*;
    use crate::settings::search::{
        SettingId, lit, per_provider_rows, take_anchored, unanchored, unindexed,
    };
    use crate::settings::widgets::take_row_titles;

    fn open_settings(
        cx: &mut TestAppContext,
    ) -> (Entity<Shell>, &mut VisualTestContext, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings::init(UiSettings::default(), dir.path(), cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::appearance::init(
                crate::appearance::AppearanceMode::Dark,
                ThemeSelection::default(),
                AccentSelection::default(),
                SurfacePreference::Opaque,
                cx,
            );
        });
        let data_dir = dir.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(move |_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir,
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        cx.update(|_, cx| motion::set_reduced_motion(cx, true));
        cx.simulate_resize(gpui::size(px(1200.0), px(800.0)));
        shell.update(cx, |shell, cx| {
            shell.debug_gate = Some(GatePhase::Ready);
            shell.splash = SplashPhase::Gone;
            shell.open_settings(SettingsSection::General, cx);
        });
        draw(cx);
        (shell, cx, dir)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
    }

    fn active_hit(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<Target> {
        shell.read_with(cx, |shell, _| {
            let search = shell.settings_search.as_ref()?;
            search.hits.get(search.active).map(|hit| hit.entry.target)
        })
    }

    fn field_focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| shell.read(cx).settings_search_focused(window, cx))
    }

    fn search_for(query: &str, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes(&platform_combo("mod-f"));

        draw(cx);
        cx.simulate_input(query);
        draw(cx);
    }

    #[gpui::test]
    fn the_keyboard_finds_a_setting_and_lands_on_it(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = open_settings(cx);

        cx.simulate_keystrokes(&platform_combo("mod-f"));
        assert!(field_focused(&shell, cx));

        search_for("wrap", cx);
        assert!(shell.read_with(cx, |shell, cx| shell.settings_searching(cx)));
        assert_eq!(
            active_hit(&shell, cx),
            Some(Target::Setting(SettingId::WordWrap))
        );

        take_anchored();
        cx.simulate_keystrokes("enter");
        draw(cx);
        draw(cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.route, Route::Settings(SettingsSection::Files));
        });
        assert!(take_anchored().contains(&Target::Setting(SettingId::WordWrap)));
        assert_eq!(lit(), Some(Target::Setting(SettingId::WordWrap)));

        cx.simulate_keystrokes("down");
        assert_ne!(
            active_hit(&shell, cx),
            Some(Target::Setting(SettingId::WordWrap))
        );

        cx.simulate_keystrokes("escape");
        draw(cx);
        shell.read_with(cx, |shell, cx| {
            assert!(!shell.settings_searching(cx));
            assert_eq!(shell.route, Route::Settings(SettingsSection::Files));
        });

        cx.simulate_keystrokes("escape");
        shell.read_with(cx, |shell, _| assert_eq!(shell.route, Route::Chat));
        assert_eq!(lit(), None, "leaving Settings drops the landing");
    }

    #[gpui::test]
    fn a_shortcut_hit_opens_the_page_that_records_it(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = open_settings(cx);
        search_for("left", cx);
        assert_eq!(
            active_hit(&shell, cx),
            Some(Target::Shortcut(ShortcutId::ToggleSidebar))
        );
        cx.simulate_keystrokes("enter");
        draw(cx);
        draw(cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.route, Route::Settings(SettingsSection::Shortcuts));
        });
        assert_eq!(lit(), Some(Target::Shortcut(ShortcutId::ToggleSidebar)));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui::test]
    fn a_pick_keeps_the_keyboard_in_the_field(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = open_settings(cx);
        search_for("destination", cx);
        assert_eq!(
            active_hit(&shell, cx),
            Some(Target::Setting(SettingId::AppshotDestination))
        );
        cx.simulate_keystrokes("enter");
        draw(cx);
        draw(cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.route, Route::Settings(SettingsSection::Appshots));
        });
        assert!(field_focused(&shell, cx));

        shell.update(cx, |shell, cx| {
            shell.open_settings(SettingsSection::General, cx)
        });
        cx.update(|window, cx| {
            let settings = shell.read(cx).settings_focus.clone();
            window.focus(&settings, cx);
        });
        draw(cx);
        assert!(!field_focused(&shell, cx));
        let hit = cx.debug_bounds("settings-search-hit-0").expect("a hit");
        cx.simulate_click(hit.center(), gpui::Modifiers::none());
        draw(cx);
        draw(cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.route, Route::Settings(SettingsSection::Appshots));
        });
        assert!(field_focused(&shell, cx));
    }

    #[gpui::test]
    fn mod_f_leaves_an_open_dialog_the_keyboard(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = open_settings(cx);
        shell.update(cx, |shell, cx| {
            shell.open_settings(SettingsSection::Archived, cx)
        });
        draw(cx);
        shell.update(cx, |shell, cx| {
            let page = shell.archived_page.clone().expect("the Archived page");
            page.update(cx, |page, cx| page.open_delete_all_confirm(cx));
        });
        draw(cx);
        cx.simulate_keystrokes(&platform_combo("mod-f"));
        assert!(!field_focused(&shell, cx));

        cx.simulate_keystrokes("escape");
        draw(cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.route, Route::Settings(SettingsSection::Archived));
        });
        cx.simulate_keystrokes(&platform_combo("mod-f"));
        assert!(field_focused(&shell, cx));
    }

    #[gpui::test]
    fn enter_on_the_clear_button_only_clears(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = open_settings(cx);
        search_for("wrap", cx);
        cx.simulate_keystrokes("tab");
        draw(cx);
        assert!(
            !field_focused(&shell, cx),
            "Tab moves on to the clear button"
        );

        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        draw(cx);
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.route, Route::Settings(SettingsSection::General));
            assert!(!shell.settings_searching(cx));
        });

        assert!(field_focused(&shell, cx));
    }

    #[gpui::test]
    fn leaving_settings_starts_the_next_visit_from_the_sections(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = open_settings(cx);
        search_for("theme", cx);
        shell.update(cx, |shell, cx| {
            assert!(shell.settings_searching(cx));
            shell.close_settings(cx);
            shell.open_settings(SettingsSection::General, cx);
            assert!(!shell.settings_searching(cx));
        });
        draw(cx);
        search_for("theme", cx);
        shell.update(cx, |shell, cx| {
            assert!(shell.settings_searching(cx));
            shell.set_route(Route::Chat, cx);
            shell.open_settings(SettingsSection::General, cx);
            assert!(!shell.settings_searching(cx));
        });
    }

    #[gpui::test]
    fn the_index_and_the_pages_agree(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = open_settings(cx);
        let sections = SettingsSection::ALL
            .into_iter()
            .filter(|section| section.visible_in_nav());
        for section in sections {
            take_anchored();
            take_row_titles();
            shell.update(cx, |shell, cx| shell.open_settings(section, cx));
            draw(cx);
            assert_eq!(
                unindexed(section, &take_row_titles()),
                Vec::<String>::new(),
                "{section:?} draws settings the search cannot find"
            );
            assert_eq!(
                unanchored(section, &take_anchored()),
                [],
                "{section:?} has hits that land nowhere"
            );
        }

        let harness = space_proto::HarnessId::ClaudeCode;
        shell.update(cx, |shell, cx| {
            shell.open_settings(SettingsSection::Harnesses, cx)
        });
        draw(cx);
        take_anchored();
        take_row_titles();
        shell.update(cx, |shell, cx| {
            let page = shell.harnesses_page.clone().expect("the Providers page");
            page.update(cx, |page, cx| page.show_provider_details(harness, cx));
        });
        draw(cx);
        let drawn: Vec<_> = take_row_titles()
            .into_iter()
            .filter(|title| *title != format!("{harness:?}"))
            .collect();
        assert_eq!(
            unindexed(SettingsSection::Harnesses, &drawn),
            Vec::<String>::new(),
            "an expanded provider draws settings the search cannot find"
        );
        let anchored = take_anchored();
        let missing: Vec<_> = per_provider_rows()
            .into_iter()
            .filter(|row| !anchored.contains(row))
            .collect();
        assert_eq!(
            missing,
            [],
            "an expanded provider's hits land on the list, not their row"
        );
    }
}
