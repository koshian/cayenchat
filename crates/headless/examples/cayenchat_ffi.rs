// SPDX-License-Identifier: MPL-2.0
//! Small, single-threaded C ABI for the interactive example. See
//! examples/ruby/README.md for ownership, threading and error handling.

use cayenchat_headless::host::Client;
use cayenchat_model::{ConversationId, Message, display};
use cayenchat_storage::{self as storage, CredentialStore, credentials::MemoryBackend};
use std::{
    ffi::{CStr, CString, c_char},
    path::Path,
    ptr,
    sync::Arc,
    time::Duration,
};
use tokio::runtime::{Builder, Runtime};

struct Handle {
    // Drop the client first so it can flush QUIT and queued logs.
    client: Client,
    runtime: Runtime,
    output: CString,
}

impl Handle {
    fn open(path: Option<&str>) -> Result<Self, String> {
        let mut settings = match path {
            None => cayenchat_runtime::load_settings()?,
            Some(path) => storage::load_from(Path::new(path))?,
        }
        .ok_or("No settings file")?;
        // Never pass the user's saved credentials to an alternate profile.
        let store = if path.is_some() {
            CredentialStore::with_backend(Arc::new(MemoryBackend::new(settings.credential_backend)))
        } else {
            CredentialStore::open(settings.credential_backend)
        };
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        // The terminal has no nickname dialog.
        for profile in &mut settings.servers {
            if profile.nick_collision == storage::NickCollision::Dialog {
                profile.nick_collision = storage::NickCollision::Underscore;
            }
        }
        let client = runtime.block_on(async { Client::open(settings, &store) })?;
        Ok(Self {
            client,
            runtime,
            output: CString::default(),
        })
    }

    fn result(&mut self, result: Result<i32, String>) -> i32 {
        match result {
            Ok(n) => n,
            Err(message) => {
                self.output = safe(&message);
                -1
            }
        }
    }

    fn lines(&self) -> &[Message] {
        let lines = self
            .client
            .selected()
            .and_then(|id| self.client.chat().lines(id))
            .unwrap_or_default();
        &lines[lines.len().saturating_sub(100)..]
    }
}

fn safe(text: &str) -> CString {
    CString::new(display::terminal_text(text)).unwrap_or_default()
}

// SAFETY for all exports: the caller passes only a live handle, on its
// owning thread, with no concurrent calls. Input strings are valid until
// the call returns. Returned strings belong to the handle.
#[unsafe(no_mangle)]
unsafe extern "C" fn cc_open(path: *const c_char) -> *mut Handle {
    let path = if path.is_null() {
        None
    } else {
        // SAFETY: caller supplies a NUL-terminated string.
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return ptr::null_mut();
        };
        Some(path)
    };
    match Handle::open(path) {
        Ok(handle) => Box::into_raw(Box::new(handle)),
        Err(error) => {
            cayenchat_headless::host::report(&error);
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cc_close(handle: *mut Handle) {
    if !handle.is_null() {
        // SAFETY: cc_open returned this allocation and close consumes it once.
        drop(unsafe { Box::from_raw(handle) });
    }
}

#[unsafe(no_mangle)]
extern "C" fn cc_poll(h: &mut Handle, millis: u32) -> i32 {
    let wait = Duration::from_millis(millis.min(1000).into());
    let result = h.runtime.block_on(h.client.poll(wait));
    if let Some(failure) = h.client.take_failure() {
        h.output = safe(failure);
        return h.result(result.map(|_| 2));
    }
    h.result(result.map(i32::from))
}

#[unsafe(no_mangle)]
extern "C" fn cc_result(h: &Handle) -> *const c_char {
    h.output.as_ptr()
}

#[unsafe(no_mangle)]
extern "C" fn cc_select(h: &mut Handle, id: u32) -> i32 {
    let result = h.client.select(ConversationId(id));
    h.result(result.map(|()| 0).map_err(String::from))
}

#[unsafe(no_mangle)]
extern "C" fn cc_next_unread(h: &mut Handle) -> i32 {
    let result = h.client.next_unread();
    h.result(result.map(|()| 0))
}

#[unsafe(no_mangle)]
extern "C" fn cc_hold_selection(h: &mut Handle) {
    h.client.hold_selection();
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cc_submit(h: &mut Handle, line: *const c_char, paste_to: u32) -> i32 {
    if line.is_null() {
        return h.result(Err("Missing line".into()));
    }
    // SAFETY: NUL-terminated input, borrowed only for this call.
    let Ok(line) = unsafe { CStr::from_ptr(line) }.to_str() else {
        return h.result(Err("Invalid UTF-8".into()));
    };
    if line.len() > 8192 || line.contains(['\r', '\n']) {
        return h.result(Err("Expected a single line of up to 8192 bytes".into()));
    }
    let result = if paste_to == 0 {
        h.client.submit(line)
    } else {
        h.client
            .paste(ConversationId(paste_to), line)
            .map(|()| None)
    };
    match result {
        Ok(reply) => {
            h.output = safe(reply.unwrap_or_default());
            0
        }
        Err(error) => h.result(Err(error.into())),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cc_recall(h: &mut Handle, older: bool, draft: *const c_char) -> i32 {
    if draft.is_null() {
        return h.result(Err("Missing draft".into()));
    }
    // SAFETY: NUL-terminated input, borrowed only for this call.
    let Ok(draft) = unsafe { CStr::from_ptr(draft) }.to_str() else {
        return h.result(Err("Invalid UTF-8".into()));
    };
    if draft.len() > 8192 {
        return h.result(Err("Draft too long".into()));
    }
    if let Some(line) = h.client.recall(older, draft) {
        h.output = safe(&line);
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
extern "C" fn cc_selected(h: &Handle) -> u32 {
    h.client.selected().map_or(0, |id| id.0)
}

#[unsafe(no_mangle)]
extern "C" fn cc_conversation(h: &Handle, index: usize) -> u32 {
    h.client
        .chat()
        .conversations()
        .get(index)
        .map_or(0, |row| row.id.0)
}

#[unsafe(no_mangle)]
extern "C" fn cc_name(h: &mut Handle, id: u32) -> *const c_char {
    let Some(row) = h.client.chat().conversation(ConversationId(id)) else {
        return ptr::null();
    };
    h.output = safe(&row.name);
    h.output.as_ptr()
}

#[unsafe(no_mangle)]
extern "C" fn cc_network(h: &mut Handle, id: u32) -> *const c_char {
    let Some(name) = h.client.network_name(ConversationId(id)) else {
        return ptr::null();
    };
    h.output = safe(&name);
    h.output.as_ptr()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cc_sensitive(h: &Handle, line: *const c_char) -> bool {
    // SAFETY: the caller supplies a NUL-terminated string.
    line.is_null()
        || unsafe { CStr::from_ptr(line) }
            .to_str()
            .map_or(true, |s| h.client.sensitive(s))
}

#[unsafe(no_mangle)]
extern "C" fn cc_flags(h: &Handle, id: u32) -> u32 {
    let id = ConversationId(id);
    u32::from(h.client.unread(id))
        | (u32::from(h.client.highlighted(id)) << 1)
        | (u32::from(h.client.chat().is_active_channel(id)) << 2)
}

#[unsafe(no_mangle)]
extern "C" fn cc_member(h: &mut Handle, index: usize) -> *const c_char {
    let Some(member) = h
        .client
        .selected()
        .and_then(|id| h.client.chat().members(id))
        .and_then(|members| members.get(index))
    else {
        return ptr::null();
    };
    h.output = safe(&member.nickname);
    h.output.as_ptr()
}

#[unsafe(no_mangle)]
extern "C" fn cc_line_count(h: &Handle) -> usize {
    h.lines().len()
}

#[unsafe(no_mangle)]
extern "C" fn cc_line(h: &mut Handle, index: usize, sender: bool) -> *const c_char {
    let Some(line) = h.lines().get(index) else {
        return ptr::null();
    };
    h.output = safe(if sender { &line.sender } else { &line.text });
    h.output.as_ptr()
}
