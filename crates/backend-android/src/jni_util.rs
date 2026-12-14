//! Thin, exception-safe helpers over the `jni` crate.
//!
//! Every Java call can throw. A pending exception that is not cleared makes the *next* JNI call
//! abort the process, so each helper turns an exception into a [`JErr`] and clears it.

#![allow(unsafe_code)] // JNI: raw object handles from the NDK context

use std::ffi::c_void;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};

use jni::errors::Error;
use jni::objects::{JObject, JObjectArray, JString, JValue, JValueOwned};
use jni::{JNIEnv, JavaVM};

#[derive(Debug, Clone)]
pub enum JErr {
    /// `java.lang.SecurityException`: a permission is missing.
    Security(String),
    /// Any other Java exception (`class: message`).
    Java(String),
    /// The JNI call itself failed (bad signature, null where an object was needed …).
    Jni(String),
}

impl fmt::Display for JErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JErr::Security(s) | JErr::Java(s) | JErr::Jni(s) => f.write_str(s),
        }
    }
}

impl From<Error> for JErr {
    fn from(e: Error) -> Self {
        JErr::Jni(e.to_string())
    }
}

pub type JResult<T> = Result<T, JErr>;

/// Local references one attached call may hold (the helpers open smaller frames in loops).
const FRAME: i32 = 256;
/// Upper bound for lists that come from the system (scan results, addresses, routes …).
pub const MAX_LIST: i32 = 600;

/// The `Activity` (`AndroidApp::activity_as_ptr`), set by [`crate::sources`] and cleared by
/// [`clear_activity`] when the app's main loop ends. Only [`with_activity`] reads it: the
/// activity can be destroyed while the process (and the polling threads) live on, the
/// application context cannot.
static ACTIVITY: AtomicUsize = AtomicUsize::new(0);

/// Registers the activity reference. It is *not* owned here and stays valid while the
/// `AndroidApp` it came from is alive.
pub fn set_activity(activity: *mut c_void) {
    ACTIVITY.store(activity as usize, Ordering::Release);
}

/// Forgets the activity: from now on [`with_activity`] fails with an error instead of using a
/// reference that is about to be deleted. [`with_env`] is not affected.
pub fn clear_activity() {
    ACTIVITY.store(0, Ordering::Release);
}

/// Runs `f` on the current thread attached to the JVM, with the global reference `raw` as the
/// context object. The thread is detached again afterwards if this call attached it.
fn run<R>(raw: *mut c_void, f: impl FnOnce(&mut JNIEnv, &JObject) -> JResult<R>) -> JResult<R> {
    let ctx = ndk_context::android_context();
    // SAFETY: android-activity registers the process' `JavaVM` before `android_main` runs.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }?;
    let mut guard = vm.attach_current_thread()?;
    // SAFETY: `raw` is a global reference that android-activity owns (the `Application` it
    // creates once and never deletes, or the registered activity); it is only borrowed here
    // and never deleted.
    let obj = unsafe { JObject::from_raw(raw.cast()) };
    guard.with_local_frame(FRAME, |env| f(env, &obj))
}

/// Runs `f` with the application `Context` (from `ndk-context`: a global reference that lives
/// as long as the process). It serves everything that only needs a `Context`: system services,
/// permission checks, the content resolver.
pub fn with_env<R>(f: impl FnOnce(&mut JNIEnv, &JObject) -> JResult<R>) -> JResult<R> {
    run(ndk_context::android_context().context(), f)
}

/// Like [`with_env`], but with the `Activity`, for the few calls that need one (the permission
/// dialog, the share sheet). Fails with an error when no activity is registered – before
/// [`crate::sources`] was called and after the app has ended.
pub fn with_activity<R>(f: impl FnOnce(&mut JNIEnv, &JObject) -> JResult<R>) -> JResult<R> {
    let raw = ACTIVITY.load(Ordering::Acquire);
    if raw == 0 {
        return Err(JErr::Jni("no activity (the app is closing)".into()));
    }
    run(raw as *mut c_void, f)
}

/// Turns the exception pending on `env` (if any) into an error and clears it.
fn take_exception(env: &mut JNIEnv, fallback: String) -> JErr {
    if !env.exception_check().unwrap_or(false) {
        return JErr::Jni(fallback);
    }
    let ex = env.exception_occurred();
    let _ = env.exception_clear();
    let Ok(ex) = ex else {
        return JErr::Java("Java exception".into());
    };
    let text = env
        .call_method(&ex, "toString", "()Ljava/lang/String;", &[])
        .ok()
        .and_then(|v| v.l().ok())
        .and_then(|o| {
            let s = JString::from(o);
            env.get_string(&s).ok().map(String::from)
        });
    let _ = env.exception_clear();
    match text {
        Some(t) if t.starts_with("java.lang.SecurityException") => JErr::Security(t),
        Some(t) => JErr::Java(t),
        None => JErr::Java("Java exception".into()),
    }
}

fn fix<T>(env: &mut JNIEnv, r: Result<T, Error>) -> JResult<T> {
    r.map_err(|e| take_exception(env, e.to_string()))
}

pub fn call<'l>(
    env: &mut JNIEnv<'l>,
    obj: &JObject,
    name: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<JValueOwned<'l>> {
    let r = env.call_method(obj, name, sig, args);
    fix(env, r)
}

pub fn call_obj<'l>(
    env: &mut JNIEnv<'l>,
    obj: &JObject,
    name: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<JObject<'l>> {
    let v = call(env, obj, name, sig, args)?;
    Ok(v.l()?)
}

pub fn call_int(
    env: &mut JNIEnv,
    obj: &JObject,
    name: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<i32> {
    Ok(call(env, obj, name, sig, args)?.i()?)
}

pub fn call_bool(
    env: &mut JNIEnv,
    obj: &JObject,
    name: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<bool> {
    Ok(call(env, obj, name, sig, args)?.z()?)
}

pub fn call_long(
    env: &mut JNIEnv,
    obj: &JObject,
    name: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<i64> {
    Ok(call(env, obj, name, sig, args)?.j()?)
}

/// `new class(args)`.
pub fn new_object<'l>(
    env: &mut JNIEnv<'l>,
    class: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<JObject<'l>> {
    let r = env.new_object(class, sig, args);
    fix(env, r)
}

/// `class.name(args)` for a static method that returns an object.
pub fn call_static_obj<'l>(
    env: &mut JNIEnv<'l>,
    class: &str,
    name: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<JObject<'l>> {
    let r = env.call_static_method(class, name, sig, args);
    Ok(fix(env, r)?.l()?)
}

/// The static object field `class.name` of type `sig` (`Landroid/net/Uri;`).
pub fn static_obj_field<'l>(
    env: &mut JNIEnv<'l>,
    class: &str,
    name: &str,
    sig: &str,
) -> JResult<JObject<'l>> {
    let r = env.get_static_field(class, name, sig);
    Ok(fix(env, r)?.l()?)
}

/// Writes everything `src` yields into the `java.io.OutputStream` `stream`, in chunks through one
/// reused Java array (a long recording must not fill the local reference table).
pub fn copy_to_stream(
    env: &mut JNIEnv,
    stream: &JObject,
    src: &mut impl std::io::Read,
) -> JResult<u64> {
    const CHUNK: usize = 64 * 1024;
    let arr = env.new_byte_array(CHUNK as i32)?;
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(JErr::Java(format!("reading the zip: {e}"))),
        };
        // `read` promises `n <= buf.len()`; safe code does not rely on that in `unsafe`
        let Some(chunk) = buf.get(..n) else {
            return Err(JErr::Java(
                "reading the zip: the reader returned more than it was given".into(),
            ));
        };
        // SAFETY: `u8` and `i8` have the same size and layout; the `n` bytes of `chunk` are initialised.
        let signed =
            unsafe { std::slice::from_raw_parts(chunk.as_ptr().cast::<i8>(), chunk.len()) };
        let r = env.set_byte_array_region(&arr, 0, signed);
        fix(env, r)?;
        call(
            env,
            stream,
            "write",
            "([BII)V",
            &[JValue::Object(&arr), JValue::Int(0), JValue::Int(n as i32)],
        )?;
        total += n as u64;
    }
    Ok(total)
}

pub fn call_static_long(env: &mut JNIEnv, class: &str, name: &str) -> JResult<i64> {
    let r = env.call_static_method(class, name, "()J", &[]);
    Ok(fix(env, r)?.j()?)
}

pub fn static_int_field(env: &mut JNIEnv, class: &str, name: &str) -> JResult<i32> {
    let r = env.get_static_field(class, name, "I");
    Ok(fix(env, r)?.i()?)
}

pub fn int_field(env: &mut JNIEnv, obj: &JObject, name: &str) -> JResult<i32> {
    let r = env.get_field(obj, name, "I");
    Ok(fix(env, r)?.i()?)
}

pub fn long_field(env: &mut JNIEnv, obj: &JObject, name: &str) -> JResult<i64> {
    let r = env.get_field(obj, name, "J");
    Ok(fix(env, r)?.j()?)
}

pub fn string_field(env: &mut JNIEnv, obj: &JObject, name: &str) -> JResult<Option<String>> {
    let r = env.get_field(obj, name, "Ljava/lang/String;");
    let o = fix(env, r)?.l()?;
    string(env, &o)
}

/// A `java.lang.String` (or null) as a Rust string.
pub fn string(env: &mut JNIEnv, obj: &JObject) -> JResult<Option<String>> {
    if obj.is_null() {
        return Ok(None);
    }
    // the caller's object is a `java.lang.String` (every caller names that type in its signature)
    let s = JString::from(env.new_local_ref(obj)?);
    let r = env.get_string(&s).map(String::from);
    let _ = env.delete_local_ref(s); // one reference per call must not pile up in a long frame
    Ok(Some(fix(env, r)?))
}

/// `obj.name()` returning a `String` (or null).
pub fn call_string(env: &mut JNIEnv, obj: &JObject, name: &str) -> JResult<Option<String>> {
    let o = call_obj(env, obj, name, "()Ljava/lang/String;", &[])?;
    string(env, &o)
}

/// `Context.getSystemService(name)`.
pub fn system_service<'l>(env: &mut JNIEnv<'l>, ctx: &JObject, name: &str) -> JResult<JObject<'l>> {
    let n = env.new_string(name)?;
    call_obj(
        env,
        ctx,
        "getSystemService",
        "(Ljava/lang/String;)Ljava/lang/Object;",
        &[JValue::Object(&n)],
    )
}

/// `activity.getApplicationContext()` – the context system services should be taken from.
pub fn app_context<'l>(env: &mut JNIEnv<'l>, activity: &JObject) -> JResult<JObject<'l>> {
    call_obj(
        env,
        activity,
        "getApplicationContext",
        "()Landroid/content/Context;",
        &[],
    )
}

/// Visits the elements of a `java.util.List` (at most [`MAX_LIST`]), each in its own local frame.
/// An element that fails is skipped; the walk continues.
pub fn each<R>(
    env: &mut JNIEnv,
    list: &JObject,
    mut f: impl FnMut(&mut JNIEnv, &JObject) -> JResult<R>,
) -> JResult<Vec<R>> {
    if list.is_null() {
        return Ok(Vec::new());
    }
    let n = call_int(env, list, "size", "()I", &[])?.clamp(0, MAX_LIST);
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let item = env.with_local_frame(48, |env| -> JResult<Option<R>> {
            let o = call_obj(env, list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?;
            if o.is_null() {
                return Ok(None);
            }
            Ok(f(env, &o).ok())
        })?;
        out.extend(item);
    }
    Ok(out)
}

/// Visits the elements of an object array (at most [`MAX_LIST`]), each in its own local frame.
pub fn each_in_array<R>(
    env: &mut JNIEnv,
    arr: &JObjectArray,
    mut f: impl FnMut(&mut JNIEnv, &JObject) -> JResult<Option<R>>,
) -> JResult<Option<R>> {
    let n = env.get_array_length(arr)?.clamp(0, MAX_LIST);
    for i in 0..n {
        let found = env.with_local_frame(48, |env| -> JResult<Option<R>> {
            let o = env.get_object_array_element(arr, i)?;
            if o.is_null() {
                return Ok(None);
            }
            f(env, &o)
        })?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// The bytes left in a `java.nio.ByteBuffer` (read through a fresh copy of the position).
pub fn byte_buffer(env: &mut JNIEnv, bb: &JObject) -> JResult<Vec<u8>> {
    if bb.is_null() {
        return Ok(Vec::new());
    }
    let n = call_int(env, bb, "remaining", "()I", &[])?.clamp(0, 4096);
    let arr = env.new_byte_array(n)?;
    call(
        env,
        bb,
        "get",
        "([B)Ljava/nio/ByteBuffer;",
        &[JValue::Object(&arr)],
    )?;
    let r = env.convert_byte_array(&arr);
    fix(env, r)
}
