// SPDX-License-Identifier: GPL-3.0-only
//! "About Cayenslate": the shared window (`ui_common::about`) with this
//! program's build and what translates (#2135).
//!
//! The rows are what "Copy Info" puts on the clipboard, so only the items
//! named here go in: never the server's address, model or key, a path, a text
//! or an error's words. What runs is said by the daemon that answered, not
//! guessed from this build or the settings.

use std::rc::Rc;

use cayenchat_storage::{TranslationBackend, TranslationDevice};
use cayenchat_translate::daemon::{DeviceChoice, Memory, RunsOn, Status, StatusReply};
use cayenchat_translate::{Accelerator, ModelId};
use cayenchat_ui_common::about::{
    self, AboutContent, AboutHost, AboutWindow, BuildInfo, BuildKind, Labels,
};
use cayenslate::{Settings, backend};
use gpui::{prelude::*, *};

use crate::settings_window::{self, model_name};
use crate::text::Text;

/// Wide enough for the translation rows' labels.
const LABEL_WIDTH: Pixels = px(160.);

fn build_info() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION"),
        commit: cayenchat_build_info::COMMIT,
        kind: BuildKind::of(cfg!(feature = "test-build")),
    }
}

/// The window's content; `reply` is `None` while the daemon is being asked.
pub(crate) fn content(
    i18n: &Text,
    settings: &Settings,
    reply: Option<&StatusReply>,
) -> AboutContent {
    let text = |key| i18n.text(key);
    let labels = Labels {
        version: text("about_version"),
        commit: text("about_commit"),
        build: text("about_build"),
        build_release: text("about_build_release"),
        build_debug: text("about_build_debug"),
        build_test: text("about_build_test"),
        license: text("about_license"),
        license_value: text("about_license_value"),
        os: text("about_os"),
        architecture: text("about_architecture"),
        display: text("about_display"),
        copy_info: text("about_copy_info"),
        copied: text("about_copied"),
        copy_info_tooltip: text("cayenslate_about_copy_info_tooltip"),
        copyright: text("about_copyright"),
        close: text("about_close"),
    };
    let mut rows = build_info().rows(&labels);
    rows.extend(translation_rows(i18n, settings, reply));
    AboutContent {
        title: text("cayenslate_about"),
        name: "Cayenslate".into(),
        labels,
        rows,
    }
}

fn named_model(i18n: &Text, model: ModelId) -> String {
    let file = model.spec().file_name.trim_end_matches(".gguf");
    let quantization = file.rsplit('-').next().unwrap_or_default();
    format!("{} ({quantization})", model_name(i18n, model))
}

fn chosen(device: TranslationDevice) -> DeviceChoice {
    match device {
        TranslationDevice::Cpu => DeviceChoice::Cpu,
        TranslationDevice::Auto => DeviceChoice::Auto,
        TranslationDevice::Gpu => DeviceChoice::Gpu,
    }
}

fn accelerator_name(accelerator: Accelerator, i18n: &Text) -> String {
    match accelerator {
        Accelerator::Metal => "Metal".into(),
        Accelerator::Vulkan => "Vulkan".into(),
        Accelerator::Cuda => "CUDA".into(),
        Accelerator::Rocm => "ROCm".into(),
        Accelerator::Other => i18n.text("cayenslate_about_unavailable"),
    }
}

fn translation_rows(
    i18n: &Text,
    settings: &Settings,
    reply: Option<&StatusReply>,
) -> Vec<(String, String)> {
    let text = |key: &str| i18n.text(key);
    let status: Option<&Status> = match reply {
        Some(StatusReply::Answered(status)) => Some(status),
        _ => None,
    };
    // Why there is no answer of a daemon.
    let absent = text(match reply {
        None => "cayenslate_about_checking",
        Some(StatusReply::NotRunning) => "cayenslate_about_not_running",
        Some(StatusReply::Unsupported) => "cayenslate_about_unsupported",
        Some(StatusReply::NoResponse) => "cayenslate_about_no_response",
        Some(StatusReply::Unavailable | StatusReply::Answered(_)) => "cayenslate_about_unavailable",
    });
    let or_absent =
        |value: Option<&String>| value.map_or_else(|| absent.clone(), |value| value.clone());
    let external = settings.backend == TranslationBackend::External;
    let mut rows = vec![
        (
            text("cayenslate_about_daemon_version"),
            or_absent(status.and_then(|s| s.version.as_ref())),
        ),
        (
            text("cayenslate_about_daemon_commit"),
            or_absent(status.and_then(|s| s.commit.as_ref())),
        ),
        (
            text("cayenslate_about_method"),
            text(if external {
                "cayenslate_about_method_external"
            } else {
                "cayenslate_about_method_local"
            }),
        ),
    ];
    let local = [
        "cayenslate_about_setting_model",
        "cayenslate_about_setting_device",
        "cayenslate_about_loaded_model",
        "cayenslate_about_backend",
        "cayenslate_about_gpu",
        "cayenslate_about_offload",
    ];
    let values: [String; 6] = if external {
        std::array::from_fn(|_| text("cayenslate_about_not_applicable"))
    } else {
        let unavailable = || text("cayenslate_about_unavailable");
        // The daemon's settings; this program's copy of them only while
        // there is no answer. One that an answer does not tell is not known.
        let model = match status {
            Some(status) => status.setting_model,
            None => Some(settings.model()),
        };
        let model = model.map_or_else(unavailable, |model| named_model(i18n, model));
        let device = match status {
            Some(status) => status.setting_device,
            None => Some(chosen(settings.device)),
        };
        let device = device.map_or_else(unavailable, |device| {
            text(match device {
                DeviceChoice::Cpu => "translation_device_cpu",
                DeviceChoice::Auto => "translation_device_auto",
                DeviceChoice::Gpu => "translation_device_gpu",
            })
        });
        let [loaded, backend, gpu, offload] = match status.map(|status| &status.memory) {
            None => std::array::from_fn(|_| absent.clone()),
            Some(Memory::Unknown) => std::array::from_fn(|_| unavailable()),
            Some(Memory::Empty) => std::array::from_fn(|_| text("cayenslate_about_not_loaded")),
            Some(Memory::Loaded {
                model,
                runs_on,
                gpu,
            }) => {
                let loaded = model.map_or_else(unavailable, |model| named_model(i18n, model));
                let [backend, gpu, offload] = match runs_on {
                    None => std::array::from_fn(|_| unavailable()),
                    Some(on @ (RunsOn::Cpu | RunsOn::CpuFallback)) => [
                        text(if *on == RunsOn::CpuFallback {
                            "cayenslate_about_fallback"
                        } else {
                            "translation_device_cpu"
                        }),
                        text("cayenslate_about_not_applicable"),
                        text("cayenslate_about_offload_none"),
                    ],
                    Some(RunsOn::Gpu) => {
                        let backends: Vec<String> = gpu
                            .backends
                            .iter()
                            .map(|&b| accelerator_name(b, i18n))
                            .collect();
                        let listed = |values: &[String]| match values {
                            [] => unavailable(),
                            values => values.join(", "),
                        };
                        // Every layer is asked for on a GPU. llama.cpp does
                        // not tell this program how many that was.
                        let offload = text("cayenslate_about_offload_all");
                        [listed(&backends), listed(&gpu.names), offload]
                    }
                };
                [loaded, backend, gpu, offload]
            }
        };
        [model, device, loaded, backend, gpu, offload]
    };
    rows.extend(local.into_iter().map(text).zip(values));
    rows
}

/// Asks the running daemon, which may take a few seconds: off the UI thread.
/// Starts nothing.
pub(crate) fn ask_daemon() -> StatusReply {
    backend::daemon().map_or(StatusReply::Unavailable, |(client, _)| client.status())
}

struct Host;

impl AboutHost for Host {
    fn sync_kit(&self, cx: &mut App) {
        cayenchat_translate_ui::kit::sync(cx);
    }

    fn set_title(&self, window: &mut Window, title: &str) {
        #[allow(clippy::disallowed_methods)] // cleaned here
        window.set_window_title(&cayenchat_model::display::os_title(title));
    }

    fn tooltip(&self, text: SharedString, cx: &mut App) -> AnyView {
        cx.new(|_| Tooltip(text)).into()
    }

    fn decorate(
        &self,
        content: AnyElement,
        _title: &str,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        div()
            .size_full()
            .on_action(|_: &settings_window::FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &settings_window::FocusPrevious, window, cx| window.focus_prev(cx))
            .on_key_down(crate::close_window_on_key)
            .child(content)
            .into_any_element()
    }

    fn label_width(&self) -> Pixels {
        LABEL_WIDTH
    }
}

struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cayenchat_ui_common::theme::current(cx);
        div().pl(px(10.)).pt(px(18.)).child(
            div()
                .max_w(px(280.))
                .px(px(6.))
                .py(px(3.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .text_color(theme.text)
                .text_size(px(11.))
                .child(self.0.clone()),
        )
    }
}

/// Opens the window with `content`, or raises the one already open.
pub(crate) fn open(content: AboutContent, cx: &mut App) {
    cayenchat_translate_ui::kit::refresh(cx);
    let mut options = about::window_options(
        &content.title,
        crate::app::APP_ID,
        size(px(500.), px(750.)),
        cx,
    );
    options.icon = crate::app::window_icon();
    about::open(
        options,
        move |window, cx| {
            crate::app::follow_appearance(window, cx);
            AboutWindow::new(content, Rc::new(Host), window, cx)
        },
        cx,
    );
}

#[cfg(test)]
mod tests {
    use cayenchat_translate::GpuUse;
    use cayenchat_ui_common::about::{SystemDetails, report};

    // Named imports: `super::*` would bring in `gpui::test`, which shadows the
    // `#[test]` attribute.
    use std::rc::Rc;

    use cayenchat_storage::TranslationBackend;
    use cayenchat_translate::daemon::{DeviceChoice, Memory, RunsOn, Status, StatusReply};
    use cayenchat_translate::{Accelerator, ModelId};
    use cayenchat_ui_common::about::AboutWindow;
    use cayenslate::Settings;
    use gpui::Modifiers;

    use super::{Host, Text, content};

    /// The copied text with a server, a key's store and a path in the
    /// settings, none of which may show.
    fn copied(external: bool, reply: Option<StatusReply>) -> String {
        let settings = Settings {
            backend: if external {
                TranslationBackend::External
            } else {
                TranslationBackend::default()
            },
            server_url: "https://secret.example:8443/v1".into(),
            server_model: "private-model".into(),
            ..Settings::default()
        };
        let i18n = Text::new();
        let content = content(&i18n, &settings, reply.as_ref());
        let system = SystemDetails {
            os: "TestOS 1".into(),
            architecture: "x86_64",
            display: None,
        };
        let copied = report(&content.rows, &system, &content.labels);
        for secret in ["secret.example", "8443", "private-model"] {
            assert!(!copied.contains(secret), "{copied}");
        }
        copied
    }

    fn answered(memory: Memory) -> Option<StatusReply> {
        Some(StatusReply::Answered(Box::new(Status {
            version: Some("9.8.7".into()),
            commit: Some("feedfacecafe".into()),
            setting_model: Some(ModelId::Plamo2b),
            setting_device: Some(DeviceChoice::Gpu),
            memory,
        })))
    }

    fn running(runs_on: RunsOn, gpu: GpuUse) -> Option<StatusReply> {
        answered(Memory::Loaded {
            model: Some(ModelId::Plamo2b),
            runs_on: Some(runs_on),
            gpu,
        })
    }

    /// The value of the row labelled `key`.
    fn value(copied: &str, key: &str) -> String {
        let label = format!("{}: ", Text::new().text(key));
        copied
            .lines()
            .find_map(|line| line.strip_prefix(&label))
            .unwrap_or_else(|| panic!("no {key} in {copied}"))
            .to_owned()
    }

    #[test]
    fn a_gpu_shows_what_the_daemon_said() {
        let gpu = GpuUse {
            backends: vec![Accelerator::Vulkan],
            names: vec!["Test GPU".into()],
        };
        let text = copied(false, running(RunsOn::Gpu, gpu));
        let i18n = Text::new();
        assert_eq!(value(&text, "cayenslate_about_daemon_version"), "9.8.7");
        assert_eq!(
            value(&text, "cayenslate_about_daemon_commit"),
            "feedfacecafe"
        );
        assert!(value(&text, "cayenslate_about_loaded_model").ends_with("2B (Q4_K_M)"));
        assert_eq!(value(&text, "cayenslate_about_backend"), "Vulkan");
        assert_eq!(value(&text, "cayenslate_about_gpu"), "Test GPU");
        assert_eq!(
            value(&text, "cayenslate_about_offload"),
            i18n.text("cayenslate_about_offload_all")
        );
    }

    #[test]
    fn the_cpu_and_the_fallback_are_told_apart() {
        let i18n = Text::new();
        for (runs_on, key) in [
            (RunsOn::Cpu, "translation_device_cpu"),
            (RunsOn::CpuFallback, "cayenslate_about_fallback"),
        ] {
            let text = copied(false, running(runs_on, GpuUse::default()));
            assert_eq!(value(&text, "cayenslate_about_backend"), i18n.text(key));
            // What was asked for stays beside what runs.
            assert_eq!(
                value(&text, "cayenslate_about_setting_device"),
                i18n.text("translation_device_gpu")
            );
            assert_eq!(
                value(&text, "cayenslate_about_offload"),
                i18n.text("cayenslate_about_offload_none")
            );
        }
    }

    #[test]
    fn an_external_server_has_no_local_items() {
        let i18n = Text::new();
        let text = copied(true, running(RunsOn::Cpu, GpuUse::default()));
        assert_eq!(
            value(&text, "cayenslate_about_method"),
            i18n.text("cayenslate_about_method_external")
        );
        for key in [
            "cayenslate_about_loaded_model",
            "cayenslate_about_backend",
            "cayenslate_about_gpu",
        ] {
            assert_eq!(
                value(&text, key),
                i18n.text("cayenslate_about_not_applicable")
            );
        }
    }

    /// What an answer does not tell is "not available", not a default model
    /// or "not loaded".
    #[test]
    fn what_another_version_does_not_tell_is_not_available() {
        let i18n = Text::new();
        let unavailable = i18n.text("cayenslate_about_unavailable");
        let partial = |memory| {
            Some(StatusReply::Answered(Box::new(Status {
                version: Some("9.8.7".into()),
                memory,
                ..Status::default()
            })))
        };
        let unknown_model = partial(Memory::Loaded {
            model: None,
            runs_on: Some(RunsOn::Gpu),
            gpu: GpuUse::default(),
        });
        for (reply, keys) in [
            (
                unknown_model,
                &["loaded_model", "backend", "gpu"] as &[&str],
            ),
            (
                partial(Memory::Unknown),
                &["loaded_model", "backend", "gpu", "offload"],
            ),
        ] {
            let text = copied(false, reply);
            assert_eq!(value(&text, "cayenslate_about_daemon_version"), "9.8.7");
            for key in ["setting_model", "setting_device"].iter().chain(keys) {
                let row = format!("cayenslate_about_{key}");
                assert_eq!(value(&text, &row), unavailable, "{key}: {text}");
            }
        }
    }

    #[test]
    fn each_missing_answer_has_its_own_words() {
        let i18n = Text::new();
        let unloaded = copied(false, answered(Memory::Empty));
        assert_eq!(
            value(&unloaded, "cayenslate_about_loaded_model"),
            i18n.text("cayenslate_about_not_loaded")
        );
        for (reply, key) in [
            (None, "cayenslate_about_checking"),
            (
                Some(StatusReply::NotRunning),
                "cayenslate_about_not_running",
            ),
            (
                Some(StatusReply::Unsupported),
                "cayenslate_about_unsupported",
            ),
            (
                Some(StatusReply::NoResponse),
                "cayenslate_about_no_response",
            ),
            (
                Some(StatusReply::Unavailable),
                "cayenslate_about_unavailable",
            ),
        ] {
            let text = copied(false, reply);
            assert_ne!(i18n.text(key), key);
            for row in [
                "cayenslate_about_daemon_version",
                "cayenslate_about_backend",
            ] {
                assert_eq!(value(&text, row), i18n.text(key), "{text}");
            }
        }
    }

    #[gpui::test]
    fn the_window_copies_what_it_shows_and_takes_the_answer(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let i18n = Text::new();
        let settings = Settings::default();
        let first = content(&i18n, &settings, None);
        let (view, cx) =
            cx.add_window_view(|window, cx| AboutWindow::new(first, Rc::new(Host), window, cx));
        cx.run_until_parked();
        let reply = Some(StatusReply::NotRunning);
        let second = content(&i18n, &settings, reply.as_ref());
        view.update_in(cx, |view, window, cx| view.set_content(second, window, cx));
        cx.run_until_parked();
        let button = cx.debug_bounds("about-copy-info").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(
            copied
                .unwrap()
                .contains(&i18n.text("cayenslate_about_not_running"))
        );
    }
}
