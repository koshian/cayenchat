// SPDX-License-Identifier: GPL-3.0-only
//! The engine settings both products show and `cayenslated` keeps (D131): the
//! default model and the device. The daemon is the one place that holds them;
//! a settings window only shows the answer of its last request, and sends a
//! change as the one item it names, so that an item changed in the other
//! product is never put back by an older view.

use std::sync::Arc;

use cayenchat_translate::daemon::{Client, DeviceChoice, Settings, Update};
use cayenchat_translate::{Error, ModelId};
use gpui::{App, AppContext as _, Context, SharedString};
use gpui_component::setting::SettingItem;

use crate::kit;

/// What a window knows of the daemon's settings.
#[derive(Debug, Default)]
pub struct Shared {
    value: Option<Settings>,
    /// Requests sent and not answered. Answers may come in any order, so only
    /// the one that ends the series shows: it is the last the daemon made.
    pending: u32,
}

impl Shared {
    /// The settings as the last answer gave them; `None` before one.
    pub fn value(&self) -> Option<Settings> {
        self.value
    }

    fn begin(&mut self) {
        self.pending += 1;
    }

    /// Takes in an answer; returns the settings when it is the one to show.
    fn settle(&mut self, result: Result<Settings, Error>) -> Option<Settings> {
        self.pending = self.pending.saturating_sub(1);
        let settings = result.ok()?;
        (self.pending == 0).then(|| *self.value.insert(settings))
    }
}

/// Sends `update` (the default one reads) to the daemon on a thread of the
/// executor and calls `done` with the settings when the answer is the one to
/// show. A daemon that cannot be reached leaves what is shown as it is.
pub fn ask<V: 'static>(
    this: &mut V,
    client: Arc<Client>,
    update: Update,
    shared: fn(&mut V) -> &mut Shared,
    done: fn(&mut V, Settings, &mut Context<V>),
    cx: &mut Context<V>,
) {
    shared(this).begin();
    let answer = cx.background_spawn(async move { client.change_settings(update) });
    cx.spawn(async move |this, cx| {
        let result = answer.await;
        if let Err(error) = &result {
            log::warn!("translation daemon: {error}");
        }
        let _ = this.update(cx, |this, cx| {
            if let Some(settings) = shared(this).settle(result) {
                done(this, settings, cx);
                cx.notify();
            }
        });
    })
    .detach();
}

/// The words of the rows, in the host's language.
pub struct Labels {
    /// That the rows are the same in CayenChat and Cayenslate.
    pub shared_note: String,
    pub model_title: String,
    pub model_hint: String,
    pub device_title: String,
    pub device_hint: String,
    pub models: Vec<(ModelId, String)>,
    /// CPU, automatic, GPU.
    pub devices: [String; 3],
}

/// The host's end of the rows: where its window keeps [`Shared`] and what it
/// does with a change.
pub struct Host<V> {
    pub shared: fn(&V) -> &Shared,
    pub change: fn(&mut V, Update, &mut Context<V>),
}

impl<V> Clone for Host<V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<V> Copy for Host<V> {}

/// The rows: a note that they are shared, the default model and the device.
/// Exactly three items, in that order.
pub fn items<V: 'static>(
    this: &gpui::WeakEntity<V>,
    host: Host<V>,
    labels: Labels,
) -> Vec<SettingItem> {
    let Labels {
        shared_note,
        model_title,
        model_hint,
        device_title,
        device_hint,
        models,
        devices,
    } = labels;
    let note = kit::element_item(this, move |_, _, cx| {
        use gpui::{IntoElement as _, ParentElement as _, Styled as _, div};
        use gpui_component::ActiveTheme as _;
        div()
            .text_color(cx.theme().muted_foreground)
            .child(shared_note.clone())
            .into_any_element()
    });
    let model = row(
        this,
        host,
        model_title,
        model_hint,
        models
            .into_iter()
            .map(|(model, label)| (model.code(), label))
            .collect(),
        |settings| settings.model.code(),
        |code| {
            ModelId::from_code(code).map(|model| Update {
                model: Some(model),
                device: None,
            })
        },
    );
    let device = row(
        this,
        host,
        device_title,
        device_hint,
        [DeviceChoice::Cpu, DeviceChoice::Auto, DeviceChoice::Gpu]
            .into_iter()
            .map(|choice| choice.code())
            .zip(devices)
            .collect(),
        |settings| settings.device.code(),
        |code| {
            DeviceChoice::from_code(code).map(|device| Update {
                model: None,
                device: Some(device),
            })
        },
    );
    vec![note, model, device]
}

fn row<V: 'static>(
    this: &gpui::WeakEntity<V>,
    host: Host<V>,
    title: String,
    hint: String,
    options: Vec<(&'static str, String)>,
    code: fn(&Settings) -> &'static str,
    update: fn(&str) -> Option<Update>,
) -> SettingItem {
    let options = options
        .into_iter()
        .map(|(code, label)| (SharedString::from(code), SharedString::from(label)))
        .collect();
    let read = {
        let this = this.clone();
        move |cx: &App| {
            let shown = this
                .read_with(cx, |this, _| (host.shared)(this).value().map(|s| code(&s)))
                .ok()
                .flatten();
            SharedString::from(shown.unwrap_or_default())
        }
    };
    let write = {
        let this = this.clone();
        move |chosen: SharedString, cx: &mut App| {
            let Some(update) = update(&chosen) else {
                return;
            };
            let _ = this.update(cx, |this, cx| (host.change)(this, update, cx));
        }
    };
    kit::choice_item(title, hint, options, read, write)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu() -> Settings {
        Settings {
            device: DeviceChoice::Gpu,
            ..Settings::default()
        }
    }

    #[test]
    fn only_the_answer_that_ends_a_series_of_requests_is_shown() {
        let mut shared = Shared::default();
        shared.begin();
        shared.begin();
        // The first answer to come is not the last the daemon made.
        assert_eq!(shared.settle(Ok(Settings::default())), None);
        assert_eq!(shared.value(), None);
        assert_eq!(shared.settle(Ok(gpu())), Some(gpu()));
        assert_eq!(shared.value(), Some(gpu()));
    }

    #[test]
    fn a_failed_request_keeps_what_is_shown() {
        let mut shared = Shared::default();
        shared.begin();
        assert_eq!(shared.settle(Ok(gpu())), Some(gpu()));
        shared.begin();
        assert_eq!(shared.settle(Err(Error::Unavailable)), None);
        assert_eq!(shared.value(), Some(gpu()));
    }
}

#[cfg(all(test, unix))]
mod daemon_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use cayenchat_translate::daemon::{Client, DeviceChoice, Settings, Update, serve};
    use cayenchat_translate::{ModelId, Translator, openai};
    use gpui::{AppContext as _, Context, TestAppContext};

    use super::{Shared, ask};

    /// One product's settings window.
    #[derive(Default)]
    struct Window {
        shared: Shared,
    }

    fn change(window: &mut Window, client: &Arc<Client>, update: Update, cx: &mut Context<Window>) {
        ask(
            window,
            client.clone(),
            update,
            |window| &mut window.shared,
            |_, _, _| {},
            cx,
        );
    }

    /// Waits for every request of `window` to be answered.
    fn settled(window: &gpui::Entity<Window>, cx: &mut TestAppContext) -> Option<Settings> {
        for _ in 0..4000 {
            cx.run_until_parked();
            if window.read_with(cx, |window, _| window.shared.pending == 0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        window.read_with(cx, |window, _| window.shared.value())
    }

    #[gpui::test]
    fn items_changed_one_after_another_in_two_windows_all_stay(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let directory = tempfile::tempdir().unwrap();
        let endpoint = directory.path().join("daemon.sock");
        let models = directory.path().join("models");
        let (at, kept) = (endpoint.clone(), models.clone());
        let translator =
            Translator::external(|_| Ok(openai::OpenAiBackend::new("", String::new(), None)));
        std::thread::spawn(move || serve(&at, translator, &kept, Duration::from_secs(60)));
        let client = Arc::new(Client::new(&endpoint, "cayenslated-not-there", &models));
        let (first, second) = (cx.new(|_| Window::default()), cx.new(|_| Window::default()));
        // Another product changes the device while this one holds the older
        // view of the model.
        first.update(cx, |window, cx| {
            change(window, &client, Update::default(), cx)
        });
        assert_eq!(settled(&first, cx), Some(Settings::default()));
        second.update(cx, |window, cx| {
            let device = Some(DeviceChoice::Auto);
            change(
                window,
                &client,
                Update {
                    model: None,
                    device,
                },
                cx,
            )
        });
        first.update(cx, |window, cx| {
            let model = Some(ModelId::Plamo2b);
            change(
                window,
                &client,
                Update {
                    model,
                    device: None,
                },
                cx,
            )
        });
        let expected = Settings {
            model: ModelId::Plamo2b,
            device: DeviceChoice::Auto,
        };
        assert_eq!(settled(&first, cx), Some(expected));
        // The other window reads the same.
        second.update(cx, |window, cx| {
            change(window, &client, Update::default(), cx)
        });
        assert_eq!(settled(&second, cx), Some(expected));
    }
}
