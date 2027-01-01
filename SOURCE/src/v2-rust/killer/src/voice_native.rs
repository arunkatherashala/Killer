//! `voice_*` builtins: offline speech recognition from the microphone, for voice-controlled scripts.
//!
//! * `h = voice_open(opts)`: opens the Windows speech recognizer (SAPI 5, in-process, no network, no extra install:
//!   the "Microsoft Speech Recognizer" that ships with Windows). `opts` is a dict:
//!   `"phrases"`: array of strings: a command grammar, the recognizer only reports one of these phrases (accurate,
//!   because the vocabulary is closed);
//!   `"dictation"`: true to also load free dictation, switched on and off with `voice_dictation`;
//!   `"accept_low"`: true to also report a rejected (low-confidence) result when its best guess is exactly one of
//!   the phrases, which helps an untrained voice profile but accepts more mishearings;
//!   `"wav"`: a path: recognize that WAV file instead of the microphone (for tests and batch work).
//! * `voice_listen(h, timeout_ms)` -> the recognized text (lower case, a string), `null` after `timeout_ms` with
//!   nothing heard, `false` once a WAV file has been fully read.
//! * `voice_dictation(h, on)`: with `on` true the free-dictation grammar listens and the phrase list is paused;
//!   false switches back. Needs `"dictation": true` in `voice_open`.
//! * `voice_close(h)`.
//!
//! The COM interfaces are called through their vtables by hand (no crates); every index below is the method's
//! position in the interface as declared in the Windows SDK's `sapi.h`.
#![allow(unsafe_code)] // COM calls through vtables; every unsafe block is confined to `sapi` and works on objects this module owns

use crate::error::VmError;
use crate::value::Value;

const NAMES: &[&str] = &["voice_open", "voice_listen", "voice_dictation", "voice_close"];

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    Some(dispatch(name, args))
}

fn err<T>(name: &str, msg: impl std::fmt::Display) -> Result<T, VmError> {
    Err(VmError::runtime_error(format!("{name}: {msg}")))
}

/// The SAPI XML grammar for a list of phrases: one top-level rule that accepts any one of them.
#[cfg(any(windows, test))]
pub(crate) fn grammar_xml(phrases: &[String]) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut xml = String::from("<GRAMMAR LANGID=\"409\"><RULE NAME=\"commands\" TOPLEVEL=\"ACTIVE\"><L>");
    for p in phrases {
        xml.push_str("<P>");
        xml.push_str(&esc(p));
        xml.push_str("</P>");
    }
    xml.push_str("</L></RULE></GRAMMAR>");
    xml
}

struct Options {
    phrases: Vec<String>,
    dictation: bool,
    accept_low: bool,
    wav: Option<String>,
}

fn parse_options(name: &str, args: &[Value]) -> Result<Options, VmError> {
    let mut o = Options {
        phrases: Vec::new(),
        dictation: false,
        accept_low: false,
        wav: None,
    };
    let Some(first) = args.first() else { return Ok(o) };
    let Value::Dict(d) = first else {
        return err(
            name,
            "the options must be a dict such as {\"phrases\": [\"click\", \"scroll down\"]}",
        );
    };
    if let Some(v) = d.get("phrases") {
        let Value::Array(a) = v else {
            return err(name, "\"phrases\" must be an array of strings");
        };
        for p in a.to_vec() {
            match p {
                Value::Str(s) if !s.trim().is_empty() => o.phrases.push(s.trim().to_lowercase()),
                _ => return err(name, "every phrase must be a non-empty string"),
            }
        }
        if o.phrases.len() > 2000 {
            return err(name, "at most 2000 phrases");
        }
    }
    if let Some(Value::Bool(b)) = d.get("dictation") {
        o.dictation = b;
    }
    if let Some(Value::Bool(b)) = d.get("accept_low") {
        o.accept_low = b;
    }
    match d.get("wav") {
        None | Some(Value::Null) => {}
        Some(Value::Str(s)) => o.wav = Some(s.to_string()),
        Some(_) => return err(name, "\"wav\" must be a file path"),
    }
    Ok(o)
}

#[cfg(not(windows))]
fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    let _ = (args, parse_options as fn(&str, &[Value]) -> Result<Options, VmError>);
    err(name, "speech recognition needs Windows (SAPI)")
}

#[cfg(windows)]
fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    crate::security::require_process_spawn()?;
    match name {
        "voice_open" => {
            let o = parse_options(name, args)?;
            if o.wav.is_some() {
                crate::security::require_file_read()?;
            }
            let session = sapi::Session::open(&o).map_err(|e| VmError::runtime_error(format!("{name}: {e}")))?;
            Ok(Value::Number(sapi::insert(session) as f64))
        }
        "voice_close" => {
            sapi::remove(sapi::handle(name, args)?);
            Ok(Value::Null)
        }
        "voice_listen" => {
            let id = sapi::handle(name, args)?;
            let ms = match args.get(1) {
                Some(Value::Number(n)) if (0.0..=3_600_000.0).contains(n) => *n as u32,
                None => 1000,
                _ => return err(name, "the timeout must be milliseconds (0 to 3600000)"),
            };
            sapi::with(id, name, |s| s.listen(ms)).map(|h| match h {
                sapi::Heard::Text(t) => Value::Str(t.into()),
                sapi::Heard::Timeout => Value::Null,
                sapi::Heard::Ended => Value::Bool(false),
            })
        }
        _ => {
            let id = sapi::handle(name, args)?;
            let on = matches!(args.get(1), Some(Value::Bool(true)));
            sapi::with(id, name, |s| s.set_dictation(on)).map(|()| Value::Null)
        }
    }
}

#[cfg(windows)]
mod sapi {
    use super::{err, Options};
    use crate::error::VmError;
    use crate::value::Value;
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, VecDeque};
    use std::ffi::c_void;
    use std::time::{Duration, Instant};

    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);

    const CLSID_SP_INPROC_RECOGNIZER: Guid = Guid(
        0x41B89B6B,
        0x9399,
        0x11D2,
        [0x96, 0x23, 0x00, 0xC0, 0x4F, 0x8E, 0xE6, 0x28],
    );
    const CLSID_SP_MMAUDIO_IN: Guid = Guid(
        0xCF3D2E50,
        0x53F2,
        0x11D2,
        [0x96, 0x0C, 0x00, 0xC0, 0x4F, 0x8E, 0xE6, 0x28],
    );
    const CLSID_SP_STREAM: Guid = Guid(
        0x715D9C59,
        0x4442,
        0x11D2,
        [0x96, 0x05, 0x00, 0xC0, 0x4F, 0x8E, 0xE6, 0x28],
    );
    const IID_ISP_RECOGNIZER: Guid = Guid(
        0xC2B5F241,
        0xDAA0,
        0x4507,
        [0x9E, 0x16, 0x5A, 0x1E, 0xAA, 0x2B, 0x7A, 0x5C],
    );
    const IID_ISP_STREAM: Guid = Guid(
        0x12E3CCA9,
        0x7518,
        0x44C5,
        [0xA5, 0xE7, 0xBA, 0x5A, 0x79, 0xCB, 0x92, 0x9E],
    );
    const IID_IUNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
        fn CoCreateInstance(
            clsid: *const Guid,
            outer: *mut c_void,
            ctx: u32,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(p: *mut c_void);
    }

    const CLSCTX_ALL: u32 = 0x17;
    const SPEI_END_SR_STREAM: u16 = 34;
    const SPEI_SOUND_START: u16 = 35;
    const SPEI_SOUND_END: u16 = 36;
    const SPEI_RECOGNITION: u16 = 38;
    const SPEI_HYPOTHESIS: u16 = 39;
    const SPEI_FALSE_RECOGNITION: u16 = 43;
    const SPEI_INTERFERENCE: u16 = 44;
    const SPEI_SR_AUDIO_LEVEL: u16 = 50;
    /// `SPFEI_FLAGCHECK`: bits 30 and 33 must be set in every event-interest mask.
    const FLAGCHECK: u64 = (1 << 30) | (1 << 33);
    const SPET_LPARAM_IS_TOKEN: u16 = 1;
    const SPET_LPARAM_IS_OBJECT: u16 = 2;
    const SPET_LPARAM_IS_POINTER: u16 = 3;
    const SPET_LPARAM_IS_STRING: u16 = 4;
    const SP_GETWHOLEPHRASE: u32 = 0xFFFF_FFFF;

    /// `SPEVENT`
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Event {
        id: u16,
        param_type: u16,
        stream: u32,
        offset: u64,
        wparam: usize,
        lparam: isize,
    }

    type Obj = *mut c_void;

    /// The method at position `index` of the interface behind `obj`, as the function type `F`.
    ///
    /// # Safety
    /// `obj` must be a live COM object whose vtable has a method of type `F` at `index`.
    unsafe fn method<F: Copy>(obj: Obj, index: usize) -> F {
        let table = *(obj as *const *const usize);
        std::mem::transmute_copy::<usize, F>(&*table.add(index))
    }

    unsafe fn release(obj: Obj) {
        if !obj.is_null() {
            let f: unsafe extern "system" fn(Obj) -> u32 = method(obj, 2);
            f(obj);
        }
    }

    fn tracing() -> bool {
        std::env::var_os("KILLER_VOICE_TRACE").is_some()
    }

    fn check(step: &str, hr: i32) -> Result<(), String> {
        if tracing() {
            eprintln!("voice: {step} -> 0x{:08X}", hr as u32);
        }
        if hr < 0 {
            Err(format!("{step} failed (0x{:08X})", hr as u32))
        } else {
            Ok(())
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub enum Heard {
        Text(String),
        Timeout,
        Ended,
    }

    pub struct Session {
        recognizer: Obj,
        context: Obj,
        commands: Obj,
        dictation: Obj,
        input: Obj,
        pending: VecDeque<String>,
        accept_low: bool,
        phrases: Vec<String>,
        ended: bool,
    }

    impl Session {
        pub fn open(o: &Options) -> Result<Session, String> {
            // SAFETY: every call follows the SAPI 5 interface declarations in sapi.h (vtable indices are the
            // methods' positions there); out pointers are initialised by the callee on success, and a failed
            // step releases everything created so far.
            unsafe {
                // 0 = COINIT_MULTITHREADED; S_FALSE (already initialised) and a different apartment mode are fine
                let hr = CoInitializeEx(std::ptr::null_mut(), 0);
                if hr < 0 && hr as u32 != 0x8001_0106 {
                    check("CoInitializeEx", hr)?;
                }
                let mut s = Session {
                    recognizer: std::ptr::null_mut(),
                    context: std::ptr::null_mut(),
                    commands: std::ptr::null_mut(),
                    dictation: std::ptr::null_mut(),
                    input: std::ptr::null_mut(),
                    pending: VecDeque::new(),
                    accept_low: o.accept_low,
                    phrases: o.phrases.clone(),
                    ended: false,
                };
                match s.setup(o) {
                    Ok(()) => Ok(s),
                    Err(e) => {
                        s.close();
                        Err(e)
                    }
                }
            }
        }

        unsafe fn setup(&mut self, o: &Options) -> Result<(), String> {
            let hr = CoCreateInstance(
                &CLSID_SP_INPROC_RECOGNIZER,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_ISP_RECOGNIZER,
                &mut self.recognizer,
            );
            if hr as u32 == 0x8004_0154 {
                return Err("the Windows speech recognizer is not installed (no SAPI in-process recognizer)".into());
            }
            check("creating the recognizer", hr)?;

            // input: a WAV file, or the default microphone
            let set_input: unsafe extern "system" fn(Obj, Obj, i32) -> i32 = method(self.recognizer, 9);
            if let Some(path) = &o.wav {
                let hr = CoCreateInstance(
                    &CLSID_SP_STREAM,
                    std::ptr::null_mut(),
                    CLSCTX_ALL,
                    &IID_ISP_STREAM,
                    &mut self.input,
                );
                check("creating the audio stream", hr)?;
                let bind: unsafe extern "system" fn(Obj, *const u16, u32, *const Guid, *const c_void, u64) -> i32 =
                    method(self.input, 17);
                let w = wide(path);
                check(
                    &format!("opening '{path}'"),
                    bind(self.input, w.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0),
                )?;
            } else {
                // the multimedia-system audio object opens the default microphone
                let hr = CoCreateInstance(
                    &CLSID_SP_MMAUDIO_IN,
                    std::ptr::null_mut(),
                    CLSCTX_ALL,
                    &IID_IUNKNOWN,
                    &mut self.input,
                );
                check("opening the microphone", hr)?;
            }
            check("selecting the audio input", set_input(self.recognizer, self.input, 1))?;

            let create_context: unsafe extern "system" fn(Obj, *mut Obj) -> i32 = method(self.recognizer, 12);
            check(
                "creating the recognition context",
                create_context(self.recognizer, &mut self.context),
            )?;
            let set_event: unsafe extern "system" fn(Obj) -> i32 = method(self.context, 7);
            check("enabling notifications", set_event(self.context))?;
            let mut interest = (1u64 << SPEI_RECOGNITION)
                | (1u64 << SPEI_END_SR_STREAM)
                | (1u64 << SPEI_FALSE_RECOGNITION)
                | FLAGCHECK;
            if tracing() {
                for e in [
                    SPEI_SOUND_START,
                    SPEI_SOUND_END,
                    SPEI_HYPOTHESIS,
                    SPEI_INTERFERENCE,
                    SPEI_SR_AUDIO_LEVEL,
                ] {
                    interest |= 1u64 << e;
                }
            }
            let set_interest: unsafe extern "system" fn(Obj, u64, u64) -> i32 = method(self.context, 10);
            check("selecting events", set_interest(self.context, interest, interest))?;

            let create_grammar: unsafe extern "system" fn(Obj, u64, *mut Obj) -> i32 = method(self.context, 14);
            if !o.phrases.is_empty() {
                check(
                    "creating the command grammar",
                    create_grammar(self.context, 1, &mut self.commands),
                )?;
                let file = std::env::temp_dir().join(format!("killer_voice_{}.xml", std::process::id()));
                std::fs::write(&file, super::grammar_xml(&o.phrases))
                    .map_err(|e| format!("cannot write the grammar file: {e}"))?;
                let load: unsafe extern "system" fn(Obj, *const u16, u32) -> i32 = method(self.commands, 13);
                let w = wide(&file.to_string_lossy());
                let hr = load(self.commands, w.as_ptr(), 0);
                let _ = std::fs::remove_file(&file);
                check("loading the command grammar", hr)?;
                let set_rule: unsafe extern "system" fn(Obj, *const u16, *mut c_void, u32) -> i32 =
                    method(self.commands, 18);
                check(
                    "activating the commands",
                    set_rule(self.commands, std::ptr::null(), std::ptr::null_mut(), 1),
                )?;
            }
            if o.dictation {
                check(
                    "creating the dictation grammar",
                    create_grammar(self.context, 2, &mut self.dictation),
                )?;
                let load: unsafe extern "system" fn(Obj, *const u16, u32) -> i32 = method(self.dictation, 20);
                check("loading dictation", load(self.dictation, std::ptr::null(), 0))?;
            }
            if self.commands.is_null() && self.dictation.is_null() {
                return Err("give \"phrases\" (a command list) or \"dictation\": true".into());
            }
            let set_state: unsafe extern "system" fn(Obj, i32) -> i32 = method(self.recognizer, 17);
            check("starting recognition", set_state(self.recognizer, 1))?;
            Ok(())
        }

        pub fn set_dictation(&mut self, on: bool) -> Result<(), String> {
            if self.dictation.is_null() {
                return Err("dictation was not enabled: open with {\"dictation\": true}".into());
            }
            // SAFETY: both grammars are live ISpRecoGrammar objects (SetDictationState 22, SetGrammarState 26).
            unsafe {
                let dictate: unsafe extern "system" fn(Obj, u32) -> i32 = method(self.dictation, 22);
                check("switching dictation", dictate(self.dictation, u32::from(on)))?;
                if !self.commands.is_null() {
                    let state: unsafe extern "system" fn(Obj, u32) -> i32 = method(self.commands, 26);
                    check("switching the commands", state(self.commands, u32::from(!on)))?;
                }
            }
            Ok(())
        }

        /// Moves the recognizer's queued events into `pending`.
        fn drain(&mut self) -> Result<(), String> {
            // SAFETY: GetEvents (11) fills at most 8 events; each event's lParam is released or freed according
            // to its type, as SpClearEvent does.
            unsafe {
                let get_events: unsafe extern "system" fn(Obj, u32, *mut Event, *mut u32) -> i32 =
                    method(self.context, 11);
                loop {
                    let mut buf = [Event {
                        id: 0,
                        param_type: 0,
                        stream: 0,
                        offset: 0,
                        wparam: 0,
                        lparam: 0,
                    }; 8];
                    let mut got = 0u32;
                    let hr = get_events(self.context, 8, buf.as_mut_ptr(), &mut got);
                    if hr < 0 {
                        return Err(format!("reading events failed (0x{:08X})", hr as u32));
                    }
                    if got == 0 {
                        return Ok(());
                    }
                    for e in &buf[..(got as usize).min(8)] {
                        let object = e.lparam as Obj;
                        match e.id {
                            SPEI_RECOGNITION if e.param_type == SPET_LPARAM_IS_OBJECT && !object.is_null() => {
                                if let Some(t) = phrase_text(object) {
                                    self.pending.push_back(t);
                                }
                            }
                            SPEI_FALSE_RECOGNITION if e.param_type == SPET_LPARAM_IS_OBJECT && !object.is_null() => {
                                // the recognizer's best guess was below its confidence bar
                                let guess = phrase_text(object);
                                if tracing() {
                                    eprintln!("voice: rejected, best guess {guess:?}");
                                }
                                if let Some(t) = guess {
                                    if self.accept_low && self.phrases.contains(&t) {
                                        self.pending.push_back(t);
                                    }
                                }
                            }
                            SPEI_END_SR_STREAM => self.ended = true,
                            SPEI_HYPOTHESIS if tracing() && !object.is_null() => {
                                eprintln!("voice: hypothesis '{}'", phrase_text(object).unwrap_or_default());
                            }
                            SPEI_SR_AUDIO_LEVEL if tracing() => eprintln!("voice: audio level {}", e.wparam),
                            SPEI_SOUND_START | SPEI_SOUND_END | SPEI_FALSE_RECOGNITION | SPEI_INTERFERENCE
                                if tracing() =>
                            {
                                eprintln!("voice: event {} (wparam {})", e.id, e.wparam);
                            }
                            _ => {}
                        }
                        match e.param_type {
                            SPET_LPARAM_IS_TOKEN | SPET_LPARAM_IS_OBJECT => release(object),
                            SPET_LPARAM_IS_POINTER | SPET_LPARAM_IS_STRING if !object.is_null() => {
                                CoTaskMemFree(object)
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        pub fn listen(&mut self, ms: u32) -> Result<Heard, String> {
            let deadline = Instant::now() + Duration::from_millis(u64::from(ms));
            loop {
                self.drain()?;
                if let Some(t) = self.pending.pop_front() {
                    return Ok(Heard::Text(t));
                }
                if self.ended {
                    return Ok(Heard::Ended);
                }
                let now = Instant::now();
                if now >= deadline {
                    return Ok(Heard::Timeout);
                }
                let wait = (deadline - now).min(Duration::from_millis(250)).as_millis() as u32;
                // SAFETY: WaitForNotifyEvent is ISpNotifySource method 8; it returns S_OK or S_FALSE (timeout).
                unsafe {
                    let wait_event: unsafe extern "system" fn(Obj, u32) -> i32 = method(self.context, 8);
                    let hr = wait_event(self.context, wait.max(1));
                    if hr < 0 {
                        return Err(format!("waiting for speech failed (0x{:08X})", hr as u32));
                    }
                }
            }
        }

        fn close(&mut self) {
            // SAFETY: each pointer is null or a COM object this session owns one reference to.
            unsafe {
                for p in [self.commands, self.dictation, self.context, self.recognizer, self.input] {
                    release(p);
                }
            }
            self.commands = std::ptr::null_mut();
            self.dictation = std::ptr::null_mut();
            self.context = std::ptr::null_mut();
            self.recognizer = std::ptr::null_mut();
            self.input = std::ptr::null_mut();
        }
    }

    /// The whole text of a recognition result (an `ISpRecoResult`, which is an `ISpPhrase`), lower case.
    unsafe fn phrase_text(result: Obj) -> Option<String> {
        let get_text: unsafe extern "system" fn(Obj, u32, u32, i32, *mut *mut u16, *mut u8) -> i32 = method(result, 5);
        let mut text: *mut u16 = std::ptr::null_mut();
        if get_text(
            result,
            SP_GETWHOLEPHRASE,
            SP_GETWHOLEPHRASE,
            1,
            &mut text,
            std::ptr::null_mut(),
        ) < 0
            || text.is_null()
        {
            return None;
        }
        let mut len = 0;
        while len < 4096 && *text.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
            .trim()
            .to_lowercase();
        CoTaskMemFree(text as *mut c_void);
        Some(s)
    }

    // Sessions live in a thread-local table; `Session` has no Drop, so the thread's exit never calls into COM
    // from a thread-local destructor. COM objects are released by `voice_close`, in normal code.
    thread_local! {
        static SESSIONS: RefCell<HashMap<u64, Session>> = RefCell::new(HashMap::new());
        static NEXT: Cell<u64> = const { Cell::new(1) };
    }

    pub fn insert(s: Session) -> u64 {
        let id = NEXT.with(|n| {
            let id = n.get();
            n.set(id + 1);
            id
        });
        SESSIONS.with(|t| t.borrow_mut().insert(id, s));
        id
    }

    pub fn remove(id: u64) {
        if let Some(mut s) = SESSIONS.with(|t| t.borrow_mut().remove(&id)) {
            s.close();
        }
    }

    pub fn handle(name: &str, args: &[Value]) -> Result<u64, VmError> {
        match args.first() {
            Some(Value::Number(n)) if *n >= 1.0 && n.fract() == 0.0 => Ok(*n as u64),
            _ => err(name, "the first argument must be a voice handle from voice_open()"),
        }
    }

    pub fn with<T>(id: u64, name: &str, f: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, VmError> {
        SESSIONS.with(|t| {
            let mut t = t.borrow_mut();
            let s = t
                .get_mut(&id)
                .ok_or_else(|| VmError::runtime_error(format!("{name}: the voice session is closed")))?;
            f(s).map_err(|e| VmError::runtime_error(format!("{name}: {e}")))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grammar_lists_every_phrase_and_escapes_markup() {
        let xml = grammar_xml(&["click".to_string(), "save & exit".to_string()]);
        assert_eq!(
            xml,
            "<GRAMMAR LANGID=\"409\"><RULE NAME=\"commands\" TOPLEVEL=\"ACTIVE\"><L><P>click</P><P>save &amp; exit</P></L></RULE></GRAMMAR>"
        );
    }

    #[test]
    fn options_are_checked() {
        let d = |pairs: Vec<(&str, Value)>| Value::Dict(crate::value::SharedDict::from_pairs(pairs));
        assert!(parse_options("voice_open", &[Value::Number(1.0)]).is_err());
        assert!(parse_options("voice_open", &[d(vec![("phrases", Value::Str("click".into()))])]).is_err());
        let ok = parse_options("voice_open", &[d(vec![("dictation", Value::Bool(true))])]);
        assert!(ok.is_ok_and(|o| o.dictation && o.phrases.is_empty()));
    }
}
