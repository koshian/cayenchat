// SPDX-License-Identifier: GPL-3.0-only
//! The settings window drawn by the GPUI Kit's `Settings` (#622).
//!
//! The Kit supplies the sidebar with its search field, the pages, the groups
//! under headings and the rows (name, one-line description, control). Its
//! `switch`, `dropdown` and `number_input` fields draw the matching settings.
//! What the Kit has no part for goes into a Kit row through
//! `SettingField::render` or `SettingItem::render`: the color swatches and
//! the light/dark columns, the sliders, the wallpapers, the theme library,
//! the avatar and credential controls and the shortcut recorder. Every tab
//! is a Kit page of groups and rows.
//!
//! The Kit's setters get only `&mut App`, so a setter reaches the window
//! through a weak handle and does what the previous control did: change the
//! form, which the existing autosave then validates and stores.

use crate::localization::{Key, Localizer};
use std::{rc::Rc, sync::OnceLock};

use cayenchat_storage::{Language, MAX_FONT_SIZE, MIN_FONT_SIZE};
use gpui::{prelude::*, *};
use gpui_component::{
    select::{SearchableVec, Select, SelectDelegate, SelectEvent, SelectItem, SelectState},
    setting::{
        NumberFieldOptions, SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage,
        Settings,
    },
};

use crate::{
    SettingsWindow,
    input::TextInput,
    settings_items::{self, Control, Item},
    settings_theme::{self, switch_field},
    settings_window::{FontTarget, SettingsTab},
};

fn search_localizer() -> &'static Localizer {
    static LOCALIZER: OnceLock<Localizer> = OnceLock::new();
    LOCALIZER.get_or_init(|| Localizer::bundled_only(Language::Japanese))
}

/// Makes a row findable by the English wording of its name and description
/// (#623). The Kit searches the shown title and description plus the row's
/// keywords, so in Japanese mode the English texts go into the keywords. The
/// English mode shows English and adds nothing.
pub(crate) trait EnglishSearch {
    /// `texts` are the shown name and description of the row.
    fn english(self, texts: &[&str]) -> Self;
}

impl EnglishSearch for SettingItem {
    fn english(self, texts: &[&str]) -> Self {
        let keep_displayed_text = matches!(&self, SettingItem::Element { .. });
        let keywords: Vec<SharedString> = texts
            .iter()
            .flat_map(|text| {
                keep_displayed_text
                    .then(|| (*text).to_owned())
                    .into_iter()
                    .chain(search_localizer().english_of(text).iter().cloned())
            })
            .map(SharedString::from)
            .collect();
        self.keywords(keywords)
    }
}

/// A row whose control `build` draws, with `description` under the name,
/// findable by its English wording too. `build` runs with the window, so it
/// may use `cx.listener` as the previous controls did.
pub(crate) fn field_item(
    this: &WeakEntity<SettingsWindow>,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    build: impl Fn(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>) -> AnyElement
    + 'static,
) -> SettingItem {
    let (title, description) = (title.into(), description.into());
    cayenchat_translate_ui::kit::field_item(this, title.clone(), description.clone(), build)
        .english(&[&title, &description])
}

/// Like [`field_item`], with the control under the name and description: for
/// a control with a long text or path, which would squeeze them beside it.
pub(crate) fn wide_field_item(
    this: &WeakEntity<SettingsWindow>,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    build: impl Fn(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>) -> AnyElement
    + 'static,
) -> SettingItem {
    let (title, description) = (title.into(), description.into());
    cayenchat_translate_ui::kit::wide_field_item(this, title.clone(), description.clone(), build)
        .english(&[&title, &description])
}

/// An item that is drawn whole by `build` (a Kit row without its own name).
pub(crate) fn element_item(
    this: &WeakEntity<SettingsWindow>,
    build: impl Fn(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>) -> AnyElement
    + 'static,
) -> SettingItem {
    cayenchat_translate_ui::kit::element_item(this, build)
}

/// One entry of a font dropdown: a font name (empty for the default font) and
/// the text shown for it.
#[derive(Clone)]
pub(crate) struct FontChoice {
    pub(crate) name: SharedString,
    label: SharedString,
}

impl SelectItem for FontChoice {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &SharedString {
        &self.name
    }
}

/// The Kit's searchable `Select` of the fonts (#622).
pub(crate) type FontSelect = Entity<SelectState<SearchableVec<FontChoice>>>;

/// The entries of a font dropdown: the default font first, the font held by
/// the form when the system does not list it (so its name is shown and
/// kept), then the system's fonts.
pub(crate) fn font_choices(
    default_label: String,
    held: &str,
    fonts: &[SharedString],
) -> SearchableVec<FontChoice> {
    // The name is kept as it is (it is the value saved); only the shown
    // label is made safe, since a settings file may hold bidirectional
    // controls that would reorder the text.
    let entry = |name: &SharedString| FontChoice {
        name: name.clone(),
        label: cayenchat_model::display::neutralize_bidi(name)
            .into_owned()
            .into(),
    };
    let mut choices = vec![FontChoice {
        name: SharedString::default(),
        label: default_label.into(),
    }];
    if !held.is_empty() && !fonts.iter().any(|font| font == held) {
        choices.push(entry(&SharedString::from(held.to_owned())));
    }
    choices.extend(fonts.iter().map(entry));
    SearchableVec::new(choices)
}

impl SettingsWindow {
    /// The dropdown of the font name of `target`, made when first drawn. The
    /// form's text field keeps the value (saving and Reset read it), so the
    /// dropdown follows the field and a pick is written to it.
    fn font_select(
        &mut self,
        target: FontTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FontSelect {
        let held = self.font_input(target).read(cx).text().trim().to_owned();
        let held_name = SharedString::from(held.clone());
        if self.fonts.is_empty() {
            // Listing the system's fonts takes a while (many seconds in a
            // debug build), so it waits until a list is drawn instead of
            // slowing every opening of the settings window.
            let mut fonts = window.text_system().all_font_names();
            fonts.sort_unstable();
            fonts.dedup();
            self.fonts = fonts.into_iter().map(SharedString::from).collect();
        }
        let default_label = self.i18n.text(if target == FontTarget::Time {
            Key::DefaultMonospace
        } else {
            Key::SystemDefault
        });
        let choices = font_choices(default_label.clone(), &held, &self.fonts);
        if let Some((select, label)) = self.font_selects[target as usize].clone() {
            // The field changed (Reset, the other theme's fonts) or the
            // language did (the default entry's label): show it.
            if label != default_label || select.read(cx).selected_value() != Some(&held_name) {
                select.update(cx, |select, cx| {
                    select.set_items(choices, window, cx);
                    select.set_selected_value(&held_name, window, cx);
                });
                self.font_selects[target as usize] = Some((select.clone(), default_label));
            }
            return select;
        }
        let at = choices.position(&held_name);
        let select = cx.new(|cx| SelectState::new(choices, at, window, cx).searchable(true));
        cx.subscribe_in(
            &select,
            window,
            move |this, _, event: &SelectEvent<SearchableVec<FontChoice>>, _, cx| {
                let SelectEvent::Confirm(name) = event;
                let name = name.clone().unwrap_or_default();
                this.font_input(target)
                    .update(cx, |field, cx| field.set_text(&name, cx));
                cx.notify();
            },
        )
        .detach();
        self.font_selects[target as usize] = Some((select.clone(), default_label));
        select
    }
}

/// The item at the end of a page: the status message and the reset button
/// of `tab`.
pub(crate) fn footer_item(this: &WeakEntity<SettingsWindow>, tab: SettingsTab) -> SettingItem {
    element_item(this, move |this, _, cx| {
        let theme = settings_theme::palette(cx);
        div()
            .flex()
            .flex_col()
            .when_some(this.status_message(), |d, feedback| {
                d.child(div().text_color(theme.warning).child(feedback))
            })
            .child(this.reset_footer(tab, cx))
            .into_any_element()
    })
}

/// A group of rows under a heading.
pub(crate) fn group(title: String, description: Option<String>, items: Vec<SettingItem>) -> Group {
    Group {
        title: Some(title),
        description,
        items,
    }
}

/// A group of rows before [`page`] makes it the Kit's. The Kit searches only
/// rows, so the names of the page and of the group are added to each row
/// while the rows can still be reached (#1513).
pub(crate) struct Group {
    title: Option<String>,
    description: Option<String>,
    items: Vec<SettingItem>,
}

impl Group {
    /// A group without a heading, holding one item (a page's footer).
    pub(crate) fn untitled(item: SettingItem) -> Self {
        Self {
            title: None,
            description: None,
            items: vec![item],
        }
    }

    /// Makes every row of the group findable by `texts` too.
    pub(crate) fn search_also(mut self, texts: &[&str]) -> Self {
        let terms = search_terms(texts);
        for item in &mut self.items {
            add_keywords(item, &terms);
        }
        self
    }
}

/// The keywords for the shown `texts`: each as it is and, in Japanese mode,
/// in English.
pub(crate) fn search_terms(texts: &[&str]) -> Vec<SharedString> {
    texts
        .iter()
        .flat_map(|&text| {
            let english = search_localizer().english_of(text).to_vec();
            std::iter::once(text.to_owned()).chain(english)
        })
        .map(SharedString::from)
        .collect()
}

/// Adds `more` to the row's keywords; `SettingItem::keywords` would replace
/// the ones it has.
pub(crate) fn add_keywords(item: &mut SettingItem, more: &[SharedString]) {
    match item {
        SettingItem::Item { keywords, .. } | SettingItem::Element { keywords, .. } => {
            keywords.extend_from_slice(more);
        }
    }
}

/// A page of groups. Every group after the first gets a line above it, in
/// the Kit theme's border color, so that where one group ends and the next
/// begins shows (the first one sits under the page title's own line).
///
/// A search for the page's name shows the whole page, and one for a group's
/// name the whole group (#1513).
pub(crate) fn page(
    title: String,
    groups: impl IntoIterator<Item = Group>,
    cx: &App,
) -> SettingPage {
    let groups: Vec<SettingGroup> = groups
        .into_iter()
        .map(|group| {
            let mut names = vec![title.as_str()];
            names.extend(group.title.as_deref());
            let terms = search_terms(&names);
            let mut items = group.items;
            for item in &mut items {
                add_keywords(item, &terms);
            }
            let mut kit = SettingGroup::new().items(items);
            if let Some(title) = group.title {
                kit = kit.title(title);
            }
            if let Some(description) = group.description {
                kit = kit.description(description);
            }
            kit
        })
        .collect();
    cayenchat_translate_ui::kit::page(title, groups, cx)
}

impl SettingsWindow {
    /// Takes the choice at `index` of a choice row.
    pub(crate) fn choose(&mut self, item: &'static Item, index: usize, cx: &mut Context<Self>) {
        let (Control::Choice(options) | Control::Select(options)) = &item.control else {
            return;
        };
        let Some(option) = options.get(index) else {
            return;
        };
        let local = |this: &Self| {
            this.settings.values.experimental.translation_backend
                == cayenchat_storage::TranslationBackend::Local
        };
        let was_local = local(self);
        (option.select)(&mut self.settings.values);
        // The rows of the backend chosen now were not read while the other
        // one was.
        match (was_local, local(self)) {
            (false, true) => self.ask_service(Default::default(), cx),
            (true, false) => self.refresh_translation_server(cx),
            _ => {}
        }
        self.feedback = None;
        cx.notify();
    }

    /// The Kit's `Settings`: a page for each tab.
    pub(crate) fn kit_settings(&mut self, cx: &mut Context<Self>) -> Settings {
        let this = cx.entity().downgrade();
        let tabs = Self::settings_tabs();
        let selected = tabs
            .iter()
            .position(|(tab, ..)| *tab == self.tab)
            .unwrap_or(0);
        let pages: Vec<SettingPage> = tabs
            .iter()
            .map(|&(tab, _, label_key)| {
                let title = self.i18n.text(label_key);
                let page = match tab {
                    SettingsTab::Appearance => self.appearance_page(title, &this, cx),
                    SettingsTab::Notifications => self.notifications_page(title, &this, cx),
                    SettingsTab::Application => self.application_page(title, &this, cx),
                    SettingsTab::Experimental => self.experimental_page(title, &this, cx),
                    SettingsTab::Keyboard => self.keyboard_page(title, &this, cx),
                    SettingsTab::Connection => self.connection_page(title, &this, cx),
                    SettingsTab::Credentials => self.credentials_page(title, &this, cx),
                    SettingsTab::ImageUpload => self.image_upload_page(title, &this, cx),
                    SettingsTab::Ircv3 => self.ircv3_page(title, &this, cx),
                };
                // The page being drawn is the tab being shown.
                let follow = this.clone();
                page.title_suffix(move |_, cx| {
                    let _ = follow.update(cx, |this, cx| this.follow_kit_page(tab, cx));
                    div()
                })
            })
            .collect();
        Settings::new(SharedString::from(format!(
            "settings-pages-{}",
            self.kit_generation
        )))
        .sidebar_width(px(190.))
        .sidebar_size_range(px(140.)..crate::settings_window::KIT_SIDEBAR_MAX)
        .default_selected_index(SelectIndex {
            page_ix: selected,
            group_ix: None,
        })
        .pages(pages)
    }

    /// The Notifications tab: when a desktop notification is shown, then the
    /// keywords that make a message count as one.
    fn notifications_page(&self, title: String, this: &WeakEntity<Self>, cx: &App) -> SettingPage {
        let i18n = &self.i18n;
        let platform_hint = if cfg!(target_os = "macos") {
            Key::NotificationsHintMacos
        } else {
            Key::NotificationsHint
        };
        page(
            title,
            [
                group(
                    i18n.text(Key::GroupNotifyDesktop),
                    Some(i18n.text(platform_hint)),
                    self.kit_table(settings_items::NOTIFICATIONS_DESKTOP, this),
                ),
                group(
                    i18n.text(Key::GroupNotifyKeywords),
                    None,
                    self.kit_table(settings_items::NOTIFICATIONS_KEYWORDS, this),
                ),
                Group::untitled(footer_item(this, SettingsTab::Notifications)),
            ],
            cx,
        )
    }

    /// Kit items for a table of declared items: the setters change the form
    /// as the previous controls did.
    pub(crate) fn kit_table(
        &self,
        table: &'static [Item],
        this: &WeakEntity<Self>,
    ) -> Vec<SettingItem> {
        let on_toggle = {
            let this = this.clone();
            Rc::new(move |item: &'static Item, on: bool, cx: &mut App| {
                if let Control::Toggle { set, .. } = &item.control {
                    let _ = this.update(cx, |this, cx| {
                        set(&mut this.settings.values, on);
                        cx.notify();
                    });
                }
            })
        };
        let on_choose = {
            let this = this.clone();
            Rc::new(move |item: &'static Item, index: usize, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.choose(item, index, cx));
            })
        };
        let slider = {
            let this = this.clone();
            Rc::new(move |item: &'static Item, cx: &mut App| {
                this.update(cx, |this, cx| this.slider_control(item, cx))
                    .unwrap_or_else(|_| div().into_any_element())
            })
        };
        settings_items::kit_items(
            table,
            &self.settings.values,
            &self.i18n,
            |id| self.settings.item_field(id).cloned(),
            on_toggle,
            on_choose,
            slider,
        )
    }

    /// One color row: the light and dark values side by side, each a swatch
    /// that opens the picker and a `#RRGGBB` field. The picker for either
    /// opens in an item under the row.
    fn color_items(
        &self,
        this: &WeakEntity<Self>,
        label_key: Key,
        hint_key: Key,
        light: &Entity<TextInput>,
        dark: &Entity<TextInput>,
    ) -> Vec<SettingItem> {
        let (light, dark) = (light.clone(), dark.clone());
        let picker_here = self
            .color_picker
            .as_ref()
            .is_some_and(|open| open.field == light || open.field == dark);
        let mut items = vec![field_item(
            this,
            self.i18n.text(label_key),
            self.i18n.text(hint_key),
            move |this, _, cx| {
                div()
                    .flex()
                    .gap_1()
                    .child(this.color_input(&light, cx))
                    .child(this.color_input(&dark, cx))
                    .into_any_element()
            },
        )];
        if picker_here {
            items.push(element_item(this, |this, _, cx| {
                this.render_color_panel(cx).into_any_element()
            }));
        }
        items
    }

    /// The Light/Dark headings above the color rows of a group, lined up with
    /// the cells of `color_input`.
    fn color_heading_item(&self) -> SettingItem {
        let (light, dark) = (
            self.i18n.text(Key::ColorsLight),
            self.i18n.text(Key::ColorsDark),
        );
        SettingItem::render(move |options, _, _| {
            let cell = |text: &String| {
                div()
                    .w(px(crate::settings_window::COLOR_CELL_WIDTH))
                    .flex_shrink_0()
                    .child(text.clone())
            };
            div()
                .flex()
                .gap_1()
                .when(options.layout() == Axis::Horizontal, |d| d.justify_end())
                .child(cell(&light))
                .child(cell(&dark))
        })
    }

    /// The font of `target`: its name field with the list of the system's
    /// fonts, and its size.
    fn font_items(
        &self,
        this: &WeakEntity<Self>,
        target: FontTarget,
        cx: &App,
    ) -> Vec<SettingItem> {
        let (name_key, hint_key) = match target {
            FontTarget::ChannelLog => (Key::ChannelLog, Key::FontHintChannelLog),
            FontTarget::CombinedLog => (Key::CombinedLog, Key::FontHintCombinedLog),
            FontTarget::MemberList => (Key::MemberList, Key::FontHintMemberList),
            FontTarget::ChannelTree => (Key::ChannelTree, Key::FontHintChannelTree),
            FontTarget::Input => (Key::DraftInput, Key::FontHintInput),
            FontTarget::Time => (Key::TimestampMonospace, Key::FontHintTime),
        };
        let name = self.i18n.text(name_key);
        let size = f64::from(self.settings.font_size(target, cx));
        let setter = this.clone();
        vec![
            field_item(
                this,
                self.i18n.font_family_label(&name),
                self.i18n.text(hint_key),
                move |this, window, cx| {
                    let select = this.font_select(target, window, cx);
                    Select::new(&select)
                        .w(px(crate::settings_window::FONT_FIELD_WIDTH))
                        .menu_width(px(crate::settings_window::FONT_FIELD_WIDTH + 80.))
                        .into_any_element()
                },
            ),
            SettingItem::new(
                self.i18n.font_size_label(&name),
                SettingField::number_input(
                    NumberFieldOptions {
                        min: f64::from(MIN_FONT_SIZE),
                        max: f64::from(MAX_FONT_SIZE),
                        step: 1.,
                    },
                    move |_| size,
                    move |value, cx| {
                        let _ = setter.update(cx, |this, cx| {
                            this.settings.set_font_size(target, value as u16, cx);
                            cx.notify();
                        });
                    },
                ),
            )
            .description(self.i18n.text(Key::FontSizeHint)),
        ]
    }

    /// The Appearance tab: groups of rows, each with a one-line description.
    fn appearance_page(
        &mut self,
        title: String,
        this: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> SettingPage {
        let s = &self.settings;
        let mut pane_colors = vec![self.color_heading_item()];
        // Panes in the order of importance: channel log, combined log,
        // member list, channel tree (same as the fonts and wallpapers).
        for (label, hint, light, dark) in [
            (
                Key::ChannelLog,
                Key::ChannelLogHint,
                &s.channel_log_background,
                &s.dark_channel_log_background,
            ),
            (
                Key::ChannelLogAlternate,
                Key::ChannelLogAlternateHint,
                &s.channel_log_alternate,
                &s.dark_channel_log_alternate,
            ),
            (
                Key::CombinedLog,
                Key::CombinedLogHint,
                &s.combined_log_background,
                &s.dark_combined_log_background,
            ),
            (
                Key::CombinedLogAlternate,
                Key::CombinedLogAlternateHint,
                &s.combined_log_alternate,
                &s.dark_combined_log_alternate,
            ),
            (
                Key::MemberListBackground,
                Key::MemberListBackgroundHint,
                &s.member_list_background,
                &s.dark_member_list_background,
            ),
            (
                Key::ChannelTreeBackground,
                Key::ChannelTreeBackgroundHint,
                &s.channel_tree_background,
                &s.dark_channel_tree_background,
            ),
        ] {
            pane_colors.extend(self.color_items(this, label, hint, light, dark));
        }
        let mut text_colors = vec![self.color_heading_item()];
        for (label, hint, light, dark) in [
            (
                Key::ChannelEventColor,
                Key::ChannelEventColorHint,
                &s.channel_event_color,
                &s.dark_channel_event_color,
            ),
            (
                Key::NoticeColor,
                Key::NoticeColorHint,
                &s.notice_color,
                &s.dark_notice_color,
            ),
            (
                Key::HighlightColor,
                Key::HighlightColorHint,
                &s.highlight_color,
                &s.dark_highlight_color,
            ),
            (
                Key::LinkColor,
                Key::LinkColorHint,
                &s.link_color,
                &s.dark_link_color,
            ),
            (
                Key::LinkBackground,
                Key::LinkBackgroundHint,
                &s.link_background,
                &s.dark_link_background,
            ),
        ] {
            text_colors.extend(self.color_items(this, label, hint, light, dark));
        }
        let mut popup_colors = vec![self.color_heading_item()];
        for (label, hint, light, dark) in [
            (
                Key::UrlTooltipColor,
                Key::UrlTooltipColorHint,
                &s.url_tooltip_color,
                &s.dark_url_tooltip_color,
            ),
            (
                Key::UrlTooltipLinkColor,
                Key::UrlTooltipLinkColorHint,
                &s.url_tooltip_link_color,
                &s.dark_url_tooltip_link_color,
            ),
            (
                Key::UrlTooltipTextColor,
                Key::UrlTooltipTextColorHint,
                &s.url_tooltip_text_color,
                &s.dark_url_tooltip_text_color,
            ),
        ] {
            popup_colors.extend(self.color_items(this, label, hint, light, dark));
        }

        let mut theme_rows = self.kit_table(settings_items::APPEARANCE_THEME, this);
        theme_rows.extend(self.theme_items(this, cx));

        let mut transparency = Vec::new();
        for table in [
            settings_items::OPACITY_CHANNEL_LOG,
            settings_items::OPACITY_COMBINED_LOG,
            settings_items::OPACITY_MEMBER_LIST,
            settings_items::OPACITY_CHANNEL_TREE,
            settings_items::OPACITY_URL_TOOLTIP,
        ] {
            transparency.extend(self.kit_table(table, this));
        }
        transparency.push(self.background_blur_item(this));
        if self.blur_supported && self.blur_radius_supported {
            transparency.extend(self.kit_table(settings_items::BLUR_RADIUS, this));
        }

        let mut fonts = vec![self.split_fonts_item(this)];
        if self.settings.values.appearance.split_fonts {
            fonts.push(self.font_side_item(this));
        }
        for target in [
            FontTarget::ChannelLog,
            FontTarget::CombinedLog,
            FontTarget::MemberList,
            FontTarget::ChannelTree,
            FontTarget::Input,
            FontTarget::Time,
        ] {
            fonts.extend(self.font_items(this, target, cx));
        }
        fonts.extend(self.kit_table(settings_items::LINE_HEIGHT_CHANNEL_LOG, this));
        fonts.extend(self.kit_table(settings_items::LINE_HEIGHT_COMBINED_LOG, this));

        let display = self.kit_table(settings_items::APPEARANCE_ROWS, this);
        let footer = footer_item(this, SettingsTab::Appearance);
        let i18n = &self.i18n;
        page(
            title,
            [
                group(
                    i18n.text(Key::ThemeHeading),
                    Some(i18n.text(Key::ThemeHint)),
                    theme_rows,
                ),
                group(
                    i18n.text(Key::GroupPaneColors),
                    Some(i18n.text(Key::ColorsNote)),
                    pane_colors,
                ),
                group(i18n.text(Key::GroupTextColors), None, text_colors),
                group(i18n.text(Key::GroupPopupColors), None, popup_colors),
                group(i18n.text(Key::GroupTransparency), None, transparency),
                group(
                    i18n.text(Key::GroupFonts),
                    Some(i18n.text(Key::FontsNote)),
                    fonts,
                ),
                group(
                    i18n.text(Key::WallpaperHeading),
                    Some(i18n.text(Key::WallpaperHint)),
                    self.wallpaper_items(this, cx),
                ),
                group(i18n.text(Key::GroupDisplay), None, display),
                Group::untitled(footer),
            ],
            cx,
        )
    }

    /// The window-wide background blur switch (#1018). It only does
    /// something where the platform blurs behind the window, so elsewhere it
    /// is disabled and the description gives the reason; the stored value is
    /// kept.
    fn background_blur_item(&self, this: &WeakEntity<Self>) -> SettingItem {
        let supported = self.blur_supported;
        let hint = if supported && self.blur_radius_supported {
            Key::BackgroundBlurHintAdjustable
        } else if supported {
            Key::BackgroundBlurHint
        } else {
            Key::BackgroundBlurUnsupported
        };
        let on = self.settings.values.appearance.background_blur;
        let this = this.clone();
        SettingItem::new(
            self.i18n.text(Key::BackgroundBlur),
            switch_field(self.i18n.text(Key::BackgroundBlur), on, move |value, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.settings.values.appearance.background_blur = value;
                    cx.notify();
                });
            }),
        )
        .english(&[&self.i18n.text(Key::BackgroundBlur), &self.i18n.text(hint)])
        .description(self.i18n.text(hint))
        .disabled(!supported)
    }

    /// The switch for separate light and dark fonts.
    fn split_fonts_item(&self, this: &WeakEntity<Self>) -> SettingItem {
        let on = self.settings.values.appearance.split_fonts;
        let this = this.clone();
        SettingItem::new(
            self.i18n.text(Key::SplitFonts),
            switch_field(self.i18n.text(Key::SplitFonts), on, move |value, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.settings.set_split_fonts(value, cx);
                    cx.notify();
                });
            }),
        )
        .english(&[
            &self.i18n.text(Key::SplitFonts),
            &self.i18n.text(Key::SplitFontsHint),
        ])
        .description(self.i18n.text(Key::SplitFontsHint))
    }

    /// While the fonts are split: the theme whose fonts the rows below show.
    fn font_side_item(&self, this: &WeakEntity<Self>) -> SettingItem {
        let dark = self.settings.font_side_dark;
        let labels = [false, true]
            .map(|side| {
                (
                    SharedString::from(u8::from(side).to_string()),
                    SharedString::from(self.i18n.text(if side {
                        Key::ThemeKindDark
                    } else {
                        Key::ThemeKindLight
                    })),
                )
            })
            .to_vec();
        let this = this.clone();
        SettingItem::new(
            self.i18n.text(Key::WallpaperEditing),
            SettingField::dropdown(
                labels,
                move |_| u8::from(dark).to_string().into(),
                move |value, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.settings.select_font_side(value == "1", cx);
                        cx.notify();
                    });
                },
            ),
        )
        .english(&[
            &self.i18n.text(Key::WallpaperEditing),
            &self.i18n.text(Key::FontEditingHint),
        ])
        .description(self.i18n.text(Key::FontEditingHint))
    }
}

#[cfg(test)]
mod tests {
    use super::{EnglishSearch as _, Group, add_keywords, group, page, search_terms};
    use crate::localization::{Key, Localizer};
    use cayenchat_storage::Language;
    use gpui::{Context, Modifiers, Render, TestAppContext, VisualTestContext, Window, point};
    use gpui::{div, prelude::*, px, size};
    use gpui_component::setting::{SettingItem, Settings};

    /// A row drawn under the debug selector `name`, found by `keyword` as its
    /// own name is in a real row.
    fn row(name: &'static str, keyword: &str) -> SettingItem {
        let mut item = SettingItem::render(move |_, _, _| {
            div().h(px(20.)).debug_selector(move || name.into())
        });
        add_keywords(&mut item, &search_terms(&[keyword]));
        item
    }

    #[test]
    fn english_search_keeps_shown_text_and_adds_its_english_counterpart() {
        let i18n = Localizer::bundled_only(Language::Japanese);
        let shown = i18n.text(Key::TranslationServerUrlHint);
        let english = i18n.english_of(&shown)[0].clone();
        let item = SettingItem::render(|_, _, _| div()).english(&[&shown]);
        let SettingItem::Element { keywords, .. } = item else {
            panic!("custom settings row expected");
        };
        assert!(keywords.iter().any(|keyword| keyword.as_ref() == shown));
        assert!(keywords.iter().any(|keyword| keyword.as_ref() == english));
    }

    struct Probe;

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let i18n = Localizer::new(Language::Japanese);
            div().size_full().child(
                Settings::new("probe").sidebar_width(px(190.)).pages([
                    page(
                        i18n.text(Key::Keyboard),
                        [
                            group(
                                i18n.text(Key::GroupKeysSend),
                                None,
                                vec![row("send", "りんご")],
                            ),
                            group(
                                i18n.text(Key::GroupKeysShortcuts),
                                None,
                                vec![row("first", "みかん"), row("second", "ぶどう")],
                            )
                            .search_also(&[&i18n.text(Key::ShortcutSearchKeywords)]),
                            Group::untitled(row("footer", "")),
                        ],
                        cx,
                    ),
                    page(
                        i18n.text(Key::NotificationsTab),
                        [group(
                            i18n.text(Key::GroupNotifyKeywords),
                            None,
                            vec![row("other", "すいか")],
                        )],
                        cx,
                    ),
                ]),
            )
        }
    }

    /// Replaces the text of the search field above the sidebar.
    fn search(query: &str, cx: &mut VisualTestContext) {
        cx.simulate_click(point(px(60.), px(24.)), Modifiers::default());
        cx.simulate_keystrokes("secondary-a backspace");
        cx.simulate_input(query);
        cx.run_until_parked();
    }

    fn shown(cx: &mut VisualTestContext) -> Vec<&'static str> {
        ["send", "first", "second", "footer", "other"]
            .into_iter()
            .filter(|name| cx.debug_bounds(name).is_some())
            .collect()
    }

    #[gpui::test]
    fn a_page_or_group_name_shows_all_of_its_rows(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        cx.update(crate::settings_theme::ensure_kit);
        let (_, cx) = cx.add_window_view(|_, _| Probe);
        cx.simulate_resize(size(px(900.), px(2000.)));
        cx.run_until_parked();
        let whole_page = ["send", "first", "second", "footer"];
        assert_eq!(shown(cx), whole_page);
        for (query, rows) in [
            // The page, in either language.
            ("キー操作", &whole_page[..]),
            ("keyboard", &whole_page),
            // A group, in either language.
            ("ショートカット", &["first", "second"]),
            ("Shortcuts", &["first", "second"]),
            // Its synonyms.
            ("キーバインド", &["first", "second"]),
            ("keybinding", &["first", "second"]),
            // One row.
            ("ぶどう", &["second"]),
            // Another page's group.
            ("keywords", &["other"]),
            ("そんな設定はない", &[]),
        ] {
            search(query, cx);
            assert_eq!(shown(cx), rows, "{query}");
        }
        // Cleared, the page last shown is whole again.
        search("ぶどう", cx);
        search("", cx);
        assert_eq!(shown(cx), whole_page);
    }

    #[gpui::test]
    fn the_shortcut_list_is_found_with_and_without_translation(cx: &mut TestAppContext) {
        use crate::SettingsWindow;
        use cayenchat_storage::TranslationBackend;

        crate::support::install_test_globals(cx);
        let mut settings = crate::settings_with_channels("#a");
        for (language, translation) in [
            (Language::Japanese, false),
            (Language::Japanese, true),
            (Language::English, false),
            (Language::English, true),
        ] {
            settings.language = language;
            settings.experimental.translation = translation;
            settings.experimental.translation_backend = if translation {
                TranslationBackend::External
            } else {
                TranslationBackend::default()
            };
            let owner = cx.add_window(|window, cx| {
                crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
            });
            let (_, cx) = cx.add_window_view(|window, cx| {
                SettingsWindow::new(owner, settings.clone(), window, cx)
            });
            cx.simulate_resize(size(px(900.), px(3000.)));
            cx.run_until_parked();
            let listed = |cx: &mut VisualTestContext| {
                let first = cx.debug_bounds("shortcut-change-previous_channel");
                let last = cx.debug_bounds("shortcut-change-previous_selected_channel");
                assert_eq!(first.is_some(), last.is_some());
                first.is_some()
            };
            // The window opens on the Connection page.
            assert!(!listed(cx));
            let queries: &[&str] = if language == Language::Japanese {
                &[
                    "ショートカット",
                    "shortcut",
                    "キーバインド",
                    "keybinding",
                    "キー操作",
                    "keyboard",
                ]
            } else {
                &["shortcut", "keybinding", "keyboard"]
            };
            for query in queries {
                search(query, cx);
                assert!(listed(cx), "{language:?} {translation} {query}");
                search("zzzz", cx);
                assert!(!listed(cx), "{language:?} {translation} {query}");
            }
            // Cleared, the page the search led to is shown whole again.
            search("shortcut", cx);
            search("", cx);
            assert!(listed(cx), "{language:?} {translation}");
        }
    }
}
