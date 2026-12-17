// SPDX-License-Identifier: MPL-2.0
//! Shared command-line parsing and standard I/O for `cayenchat translate` and
//! `cayenslate` (#1179). A host supplies language defaults, translation and
//! the panel socket; this crate does not read settings or credentials.
//!
//! Without `--panel` it reads standard input to the end and writes the
//! translation to standard output, asking the shared daemon (D125) or the
//! external server of the settings; CayenChat need not be running. With
//! `--panel` it asks the running CayenChat to open its translation window with
//! the text and prints nothing. When it cannot (translation off, no model,
//! for `--panel` no CayenChat) it says why on standard error and exits with a
//! non-zero status.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;

use cayenchat_model::display;
use cayenchat_translate::ipc;
pub use cayenchat_translate::{Language, MAX_INPUT_BYTES, ModelId, Request};

/// The name the command is also known by, as a link or a copy of the
/// executable (like `vi` and `view`).
pub const COMMAND_NAME: &str = "cayenslate";

pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

/// The command-line arguments after the command's own name when this process
/// was started as the translation command: by the name `cayenslate`
/// (argument 0, with or without an extension) or by `translate` as the first
/// argument. `None` for an ordinary start of the app.
pub fn translate_arguments(args: &[OsString]) -> Option<&[OsString]> {
    let name = Path::new(args.first()?).file_stem()?;
    if name.eq_ignore_ascii_case(COMMAND_NAME) {
        Some(&args[1..])
    } else if args.get(1).is_some_and(|arg| arg == "translate") {
        Some(&args[2..])
    } else {
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Parsed {
    Help,
    Run(Options),
}

#[derive(Debug, PartialEq, Eq, Default)]
struct Options {
    /// `Some(None)` is `--from auto`.
    from: Option<Option<Language>>,
    to: Option<Language>,
    /// `None`: the default model of CayenChat's settings, or with `--panel`
    /// the one of its translation window.
    model: Option<ModelId>,
    panel: bool,
}

const USAGE: &str = "\
Usage: cayenslate [--from LANG] [--to LANG] [--model MODEL] [--panel]
       cayenchat translate [--from LANG] [--to LANG] [--model MODEL] [--panel]

Translates the text read from standard input and writes the translation to
standard output. CayenChat's experimental translation must be switched on in
its settings, with the model downloaded or an external server set up.
CayenChat itself need not be running, except for --panel.

Options:
  -f, --from LANG   language of the text: a code such as ja, en, zh-hans, or
                    auto to let the model detect it
  -t, --to LANG     language to translate into
  -m, --model MODEL model to translate with: 0.8b, 2b, 8b or 31b (PLaMo 3
                    Translate, Q4_K_M); it must be downloaded in CayenChat,
                    or the command fails instead of using another one
  -p, --panel       open the text in CayenChat's translation window instead
                    of printing the translation
  -h, --help        show this help

A language left out is the one of the experimental \"translate and send\"
setting (Japanese into English by default). Use --from auto to have the
language of the text detected.

Without --model the translation uses the default model of CayenChat's
settings. With --panel it uses the model selected in the open translation
window; a new window starts with the window's model of the settings.
";

fn language(code: &str) -> Result<Language, String> {
    Language::from_code(&code.to_ascii_lowercase()).ok_or_else(|| {
        let codes: Vec<&str> = Language::ALL.iter().map(|l| l.code()).collect();
        format!("unknown language \"{code}\" (one of {})", codes.join(" "))
    })
}

fn model(code: &str) -> Result<ModelId, String> {
    ModelId::from_code(&code.to_ascii_lowercase()).ok_or_else(|| {
        let codes: Vec<&str> = ModelId::ALL.iter().map(|m| m.code()).collect();
        format!("unknown model \"{code}\" (one of {})", codes.join(" "))
    })
}

fn parse(args: &[OsString]) -> Result<Parsed, String> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let arg = arg
            .to_str()
            .ok_or_else(|| "the arguments must be valid Unicode".to_owned())?;
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg, None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            match inline.clone() {
                Some(value) => Ok(value),
                None => args
                    .next()
                    .and_then(|value| value.to_str())
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        let what = if matches!(name, "-m" | "--model") {
                            "a model"
                        } else {
                            "a language"
                        };
                        format!("{name} needs {what}")
                    }),
            }
        };
        match name {
            "-h" | "--help" => return Ok(Parsed::Help),
            "-p" | "--panel" => options.panel = true,
            "-f" | "--from" => {
                let code = value(name)?;
                options.from = Some(if code.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(language(&code)?)
                });
            }
            "-t" | "--to" => options.to = Some(language(&value(name)?)?),
            "-m" | "--model" => options.model = Some(model(&value(name)?)?),
            _ => return Err(format!("unknown argument \"{arg}\"")),
        }
    }
    Ok(Parsed::Run(options))
}

/// Language defaults supplied by the host's translation settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Defaults {
    pub from: Language,
    pub to: Language,
}

impl Options {
    /// The request's source and target. Each one left out follows the
    /// settings; `--from auto` is how the model is asked to detect the source.
    fn languages(&self, defaults: Defaults) -> (Option<Language>, Language) {
        let to = self.to.unwrap_or(defaults.to);
        let from = self.from.unwrap_or(Some(defaults.from));
        (from, to)
    }
}

/// Reads the text: all of `input`, at most [`MAX_INPUT_BYTES`], valid UTF-8,
/// without the line break that ends it.
fn read_text(input: &mut impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    input
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read the standard input: {error}"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "the text is longer than {MAX_INPUT_BYTES} bytes, the most CayenChat translates at once"
        ));
    }
    let mut text =
        String::from_utf8(bytes).map_err(|_| "the standard input is not valid UTF-8".to_owned())?;
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    if text.trim().is_empty() {
        return Err("there is no text to translate".into());
    }
    Ok(text)
}

/// Runs the command; the result is the exit status.
pub fn run(
    args: &[OsString],
    defaults: impl FnOnce() -> Defaults,
    translate: impl FnOnce(Request) -> Result<String, String>,
    socket: &Result<std::path::PathBuf, String>,
    input: &mut impl Read,
    out: &mut impl Write,
    err: &mut impl Write,
) -> i32 {
    let fail = |err: &mut dyn Write, status: i32, message: &str| {
        let _ = writeln!(err, "{COMMAND_NAME}: {message}");
        status
    };
    let options = match parse(args) {
        Ok(Parsed::Help) => {
            let _ = out.write_all(USAGE.as_bytes());
            return 0;
        }
        Ok(Parsed::Run(options)) => options,
        Err(message) => {
            let _ = writeln!(err, "{COMMAND_NAME}: {message}\n\n{USAGE}");
            return EXIT_USAGE;
        }
    };
    let (from, to) = options.languages(defaults());
    if from == Some(to) {
        return fail(
            err,
            EXIT_USAGE,
            "the text and the translation have the same language",
        );
    }
    let text = match read_text(input) {
        Ok(text) => text,
        Err(message) => return fail(err, EXIT_FAILURE, &message),
    };
    let request = Request {
        text,
        source: from,
        target: Some(to),
        model: options.model,
    };
    if options.panel {
        let path = match socket {
            Ok(path) => path,
            Err(message) => return fail(err, EXIT_FAILURE, message),
        };
        return match ipc::open_panel(path, &request) {
            Ok(()) => 0,
            Err(error) => fail(err, EXIT_FAILURE, &error.to_string()),
        };
    }
    match translate(request) {
        Ok(translation) => {
            // The answer is the model's: control characters (escape
            // sequences) and bidirectional controls do not reach the terminal.
            let shown = display::terminal_text(&translation);
            match writeln!(out, "{shown}").and_then(|()| out.flush()) {
                Ok(()) => 0,
                Err(error) => fail(err, EXIT_FAILURE, &format!("could not write: {error}")),
            }
        }
        // The daemon's or a server's words may carry anything.
        Err(message) => fail(err, EXIT_FAILURE, &display::terminal_text(&message)),
    }
}

#[cfg(test)]
mod tests;
