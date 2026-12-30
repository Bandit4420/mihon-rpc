//! JNI bridge used by `io.github.bandit4420.mihonrpc.Native`.

pub mod engine;
mod login;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::OnceLock;

use jni::objects::{JClass, JObjectArray, JString};
use jni::sys::{jboolean, jstring};
use jni::JNIEnv;
use tokio::sync::mpsc;

use engine::Cmd;

struct Saved {
    dir: PathBuf,
    client_id: String,
    block_nsfw: bool,
}

static SAVED: std::sync::Mutex<Option<Saved>> = std::sync::Mutex::new(None);

fn send(cmd: Cmd) {
    static TX: OnceLock<mpsc::UnboundedSender<Cmd>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt.block_on(engine::run(rx)),
                Err(err) => engine::set_login_status(format!("Failed to start: {err}")),
            }
        });
        tx
    });
    let _ = tx.send(cmd);
}

/// Rebuild the session so it picks up fresh tokens after a login.
fn reconfigure() {
    let cmd = SAVED.lock().ok().and_then(|s| {
        s.as_ref().map(|s| Cmd::Configure {
            dir: s.dir.clone(),
            client_id: s.client_id.clone(),
            block_nsfw: s.block_nsfw,
        })
    });
    if let Some(cmd) = cmd {
        send(cmd);
    }
}

fn string(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(Into::into).unwrap_or_default()
}

fn strings(env: &mut JNIEnv, array: &JObjectArray) -> Vec<String> {
    let len = env.get_array_length(array).unwrap_or(0);
    (0..len)
        .filter_map(|i| {
            let item = JString::from(env.get_object_array_element(array, i).ok()?);
            let out = string(env, &item);
            let _ = env.delete_local_ref(item);
            Some(out)
        })
        .collect()
}

fn java_string(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s)
        .map(|j| j.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// A panic must never unwind into Java.
fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

#[no_mangle]
pub extern "system" fn Java_io_github_bandit4420_mihonrpc_Native_configure<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    dir: JString<'l>,
    client_id: JString<'l>,
    block_nsfw: jboolean,
) {
    guard((), || {
        let dir = PathBuf::from(string(&mut env, &dir));
        let client_id = string(&mut env, &client_id);
        let block_nsfw = block_nsfw != 0;
        if engine::has_tokens(&dir) {
            engine::set_login_status("Logged in to Discord");
        }
        if let Ok(mut saved) = SAVED.lock() {
            *saved = Some(Saved {
                dir,
                client_id,
                block_nsfw,
            });
        }
        reconfigure();
    })
}

#[no_mangle]
pub extern "system" fn Java_io_github_bandit4420_mihonrpc_Native_onScreen<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    texts: JObjectArray<'l>,
    descs: JObjectArray<'l>,
) {
    guard((), || {
        let texts = strings(&mut env, &texts);
        let descs = strings(&mut env, &descs);
        send(Cmd::Screen { texts, descs });
    })
}

#[no_mangle]
pub extern "system" fn Java_io_github_bandit4420_mihonrpc_Native_onPause<'l>(
    _env: JNIEnv<'l>,
    _class: JClass<'l>,
) {
    guard((), || send(Cmd::Pause))
}

#[no_mangle]
pub extern "system" fn Java_io_github_bandit4420_mihonrpc_Native_onClose<'l>(
    _env: JNIEnv<'l>,
    _class: JClass<'l>,
) {
    guard((), || send(Cmd::Close))
}

#[no_mangle]
pub extern "system" fn Java_io_github_bandit4420_mihonrpc_Native_status<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
) -> jstring {
    guard(std::ptr::null_mut(), || {
        java_string(&mut env, &engine::status_text())
    })
}

/// Returns the authorize URL, or an empty string (see `status`).
#[no_mangle]
pub extern "system" fn Java_io_github_bandit4420_mihonrpc_Native_beginLogin<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    dir: JString<'l>,
    client_id: JString<'l>,
) -> jstring {
    guard(std::ptr::null_mut(), || {
        let dir = PathBuf::from(string(&mut env, &dir));
        let client_id = string(&mut env, &client_id);
        let url = login::begin(dir, &client_id, reconfigure).unwrap_or_else(|err| {
            engine::set_login_status(err.to_string());
            String::new()
        });
        java_string(&mut env, &url)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_github_bandit4420_mihonrpc_Native_finishLogin<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    input: JString<'l>,
) {
    guard((), || {
        let input = string(&mut env, &input);
        login::paste(input, reconfigure);
    })
}
