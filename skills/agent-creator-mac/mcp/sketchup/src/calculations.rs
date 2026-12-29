//! Keep the MIT-licensed 1.10.0 quantity, furniture and projection algorithms
//! together. Only fixed bundled source is evaluated. Rust retains all I/O,
//! including the TCP command sequence, file validation and PNG encoding.
use crate::{bridge::Bridge, native::text};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const PROGRAM: &str = concat!(
    include_str!("../native_data/tags.js"),
    "\n",
    include_str!("../native_data/layout.js"),
    "\n",
    include_str!("../native_data/quantities.js"),
    "\n",
    include_str!("../native_data/symbols.js"),
    "\n",
    include_str!("../native_data/checks.js"),
    "\n",
    include_str!("../native_data/operations.js"),
    "\n",
    include_str!("../native_data/driver.js")
);

mod javascript {
    use serde_json::Value;
    use std::{
        ffi::{c_char, c_void, CString},
        ptr::null_mut,
    };
    type Ref = *mut c_void;
    #[link(name = "JavaScriptCore", kind = "framework")]
    unsafe extern "C" {
        fn JSGlobalContextCreate(class: Ref) -> Ref;
        fn JSGlobalContextRelease(ctx: Ref);
        fn JSContextGetGlobalObject(ctx: Ref) -> Ref;
        fn JSStringCreateWithUTF8CString(s: *const c_char) -> Ref;
        fn JSStringRelease(s: Ref);
        fn JSStringGetMaximumUTF8CStringSize(s: Ref) -> usize;
        fn JSStringGetUTF8CString(s: Ref, buf: *mut c_char, size: usize) -> usize;
        fn JSValueToStringCopy(ctx: Ref, value: Ref, exc: *mut Ref) -> Ref;
        fn JSObjectSetProperty(
            ctx: Ref,
            obj: Ref,
            name: Ref,
            value: Ref,
            attributes: u32,
            exc: *mut Ref,
        );
        fn JSValueMakeFromJSONString(ctx: Ref, source: Ref) -> Ref;
        fn JSEvaluateScript(
            ctx: Ref,
            source: Ref,
            this: Ref,
            url: Ref,
            line: i32,
            exc: *mut Ref,
        ) -> Ref;
        fn JSObjectGetTypedArrayByteLength(ctx: Ref, obj: Ref, exc: *mut Ref) -> usize;
        fn JSObjectGetTypedArrayBytesPtr(ctx: Ref, obj: Ref, exc: *mut Ref) -> *mut u8;
    }
    struct JsString(Ref);
    impl JsString {
        fn new(s: &str) -> Result<Self, String> {
            let s = CString::new(s).map_err(|e| e.to_string())?;
            let p = unsafe { JSStringCreateWithUTF8CString(s.as_ptr()) };
            if p.is_null() {
                return Err("Cannot allocate JavaScriptCore string".into());
            }
            Ok(Self(p))
        }
    }
    impl Drop for JsString {
        fn drop(&mut self) {
            unsafe { JSStringRelease(self.0) }
        }
    }
    pub(super) struct Context(Ref);
    impl Drop for Context {
        fn drop(&mut self) {
            unsafe { JSGlobalContextRelease(self.0) }
        }
    }
    impl Context {
        pub(super) fn new() -> Result<Self, String> {
            // One private, single-threaded context per MCP connection. No host bindings.
            let ptr = unsafe { JSGlobalContextCreate(null_mut()) };
            if ptr.is_null() {
                return Err("Cannot initialize JavaScriptCore".into());
            }
            let ctx = Self(ptr);
            ctx.eval(super::PROGRAM)?;
            Ok(ctx)
        }
        fn string(&self, value: Ref) -> String {
            if value.is_null() {
                return "JavaScriptCore evaluation failed".to_string();
            }
            // The returned string is owned until JsString::drop.
            unsafe {
                let raw = JSValueToStringCopy(self.0, value, null_mut());
                if raw.is_null() {
                    return "JavaScriptCore string conversion failed".to_string();
                }
                let s = JsString(raw);
                let mut buf = vec![0; JSStringGetMaximumUTF8CStringSize(s.0)];
                let len = JSStringGetUTF8CString(s.0, buf.as_mut_ptr().cast(), buf.len());
                buf.truncate(len.saturating_sub(1));
                String::from_utf8_lossy(&buf).into_owned()
            }
        }
        fn eval(&self, script: &'static str) -> Result<Ref, String> {
            let source = JsString::new(script)?;
            let mut exc = null_mut();
            let value =
                unsafe { JSEvaluateScript(self.0, source.0, null_mut(), null_mut(), 1, &mut exc) };
            if !exc.is_null() || value.is_null() {
                return Err(self.string(exc));
            }
            Ok(value)
        }
        pub(super) fn step(&self, input: &Value, start: bool) -> Result<Value, String> {
            let key = JsString::new("incoming")?;
            let source = JsString::new(&input.to_string())?;
            let mut exc = null_mut();
            // Passing data via JSON, rather than source code, keeps names and Ruby opaque.
            unsafe {
                let x = JSValueMakeFromJSONString(self.0, source.0);
                if x.is_null() {
                    return Err("Invalid calculation data".into());
                }
                JSObjectSetProperty(
                    self.0,
                    JSContextGetGlobalObject(self.0),
                    key.0,
                    x,
                    0,
                    &mut exc,
                );
            }
            if !exc.is_null() {
                return Err(self.string(exc));
            }
            self.eval(if start {
                "start(incoming); incoming=null;"
            } else {
                "advance(incoming); incoming=null;"
            })?;
            let state = self.eval("JSON.stringify(nextStep)")?;
            let step: Value =
                serde_json::from_str(&self.string(state)).map_err(|e| e.to_string())?;
            if let Some(error) = step["error"].as_str() {
                return Err(error.into());
            }
            Ok(step)
        }
        pub(super) fn pixels(&self, len: usize) -> Result<Vec<u8>, String> {
            let p = self.eval("previewImage.pixels")?;
            let mut exc = null_mut();
            // The typed array is rooted in previewImage. Copy before making
            // any further JavaScriptCore calls that could move the buffer.
            unsafe {
                let actual = JSObjectGetTypedArrayByteLength(self.0, p, &mut exc);
                if !exc.is_null() || actual != len || len == 0 {
                    return Err("Invalid preview size".into());
                }
                let ptr = JSObjectGetTypedArrayBytesPtr(self.0, p, &mut exc);
                if ptr.is_null() || !exc.is_null() {
                    return Err("Invalid preview data".into());
                }
                Ok(std::slice::from_raw_parts(ptr, len).to_vec())
            }
        }
    }
}
pub(crate) struct Calculator(javascript::Context);

fn path(name: &str, value: &str) -> Result<PathBuf, String> {
    let p = Path::new(value);
    if !p.is_absolute() || p.file_name().is_none() {
        return Err(format!("{name} must be an absolute file path"));
    }
    if matches!(name, "csv_path" | "compare_with")
        && !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv"))
    {
        return Err(format!("{name} must end with .csv"));
    }
    Ok(p.to_path_buf())
}
fn earlier_csv(file: &Path) -> Result<String, String> {
    let meta = fs::metadata(file).map_err(|e| format!("compare_with: {e}"))?;
    if !meta.is_file() || meta.len() > 20_000_000 {
        return Err("compare_with requires a regular CSV no larger than 20 MB".to_string());
    }
    let bytes = fs::read(file).map_err(|e| e.to_string())?;
    if bytes.starts_with(&[255, 254]) {
        let units = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect::<Vec<_>>();
        return String::from_utf16(&units).map_err(|e| e.to_string());
    }
    String::from_utf8(bytes).map_err(|_| "compare_with: use the CSV UTF-8 format".to_string())
}
fn publish(p: &Path, data: &str, kind: &str, overwrite: bool) -> Result<(), String> {
    let parent = p.parent().ok_or("Invalid output path")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut file = NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    if kind == "dxf" {
        let bytes: Vec<_> = data.encode_utf16().map(|x| x as u8).collect();
        file.write_all(&bytes)
    } else {
        file.write_all(data.as_bytes())
    }
    .map_err(|e| e.to_string())?;
    if overwrite {
        file.persist(p)
    } else {
        file.persist_noclobber(p)
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}

impl Calculator {
    pub(crate) fn new() -> Result<Self, String> {
        javascript::Context::new().map(Self)
    }
    pub(crate) fn run(
        &self,
        name: &str,
        mut args: Value,
        bridge: &mut Bridge,
    ) -> Result<Value, String> {
        let overwrite = args["overwrite"] == true;
        let mut files: Vec<(&str, PathBuf)> = vec![];
        for (key, kind) in [
            ("csv_path", "csv"),
            ("json_path", "json"),
            ("dxf_path", "dxf"),
        ] {
            if let Some(raw) = args[key].as_str().filter(|s| !s.is_empty()) {
                let p = path(key, raw.trim())?;
                if let Ok(m) = p.symlink_metadata() {
                    if !overwrite || !m.is_file() {
                        return Err(format!("{} already exists: use another file or overwrite=true for a regular file.",p.display()));
                    }
                }
                if files.iter().any(|(_, other)| {
                    crate::headless::paths_refer_to_same_file(other, &p)
                        || other
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&p.to_string_lossy())
                }) {
                    return Err("dxf_path and json_path are the same file: give two names.".into());
                }
                args[key] = json!(p);
                files.push((kind, p));
            }
        }
        let csv = if let Some(raw) = args["compare_with"].as_str().filter(|s| !s.is_empty()) {
            let p = path("compare_with", raw.trim())?;
            let data = earlier_csv(&p)?;
            args["compare_with"] = json!(p);
            Some(data)
        } else {
            None
        };
        let mut step = self
            .0
            .step(&json!({"name":name,"args":args,"csv":csv}), true)?;
        while let Some(cmd) = step["cmd"].as_str() {
            match (name, cmd) {
                ("furnish_room", "furnish")
                | ("check_model", "check_model")
                | ("check_design", "check_design")
                | ("interior_takeoff", "measure_tags")
                | ("plan_symbols" | "elevation_symbols", "plan_tree" | "plan_geometry") => {}
                _ => return Err("Invalid calculation command".to_string()),
            }
            let r = bridge.call(cmd, step["params"].clone())?;
            step = self.0.step(&r, false)?;
        }
        let mut result = step
            .get_mut("result")
            .ok_or("No result from desktop calculation")?
            .take();
        for (kind, p) in files {
            if let Some(data) = step["files"][kind].as_str() {
                if let Err(e) = publish(&p, data, kind, overwrite) {
                    if kind != "csv" {
                        return Err(e);
                    }
                    result["csv"] = json!({"path":p,"error":e});
                }
            }
        }
        let mut msg = text(result);
        if let Some(size) = step["preview"].as_array() {
            let dim = |i: usize| {
                size.get(i)
                    .and_then(Value::as_u64)
                    .filter(|v| (1..=1400).contains(v))
                    .ok_or("Invalid preview dimensions")
            };
            let (w, h) = (dim(0)?, dim(1)?);
            let rgb = self.0.pixels((w * h * 3) as usize)?;
            let mut data = Vec::new();
            let mut enc = png::Encoder::new(&mut data, w as u32, h as u32);
            enc.set_color(png::ColorType::Rgb);
            enc.write_header()
                .map_err(|e| e.to_string())?
                .write_image_data(&rgb)
                .map_err(|e| e.to_string())?;
            msg["content"].as_array_mut().unwrap().push(json!({"type":"image","mimeType":"image/png","data":base64::engine::general_purpose::STANDARD.encode(data)}));
        }
        Ok(msg)
    }
}
