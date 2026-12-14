//! Hands a finished zip to the system without any Java code of our own: into the public
//! Downloads folder through `MediaStore`, and to the share sheet.
//!
//! `MediaStore.Downloads` (Android 10 and later) lets an app add a file to the Downloads folder
//! without any permission; on Android 8 and 9 that would need the storage permission, so
//! [`available`] is false there and the app offers no buttons (the recordings are in the app's
//! external folder instead, which a file manager or a USB connection reaches). The share sheet
//! gets the `content://` address of the file that was just added: no `FileProvider` – that is a
//! Java class – is needed for it.
//!
//! **Not run on a phone yet.** The calls are type-checked against the `jni` crate only; the class,
//! method and column names are those of the public Android API reference.

use std::fs::File;
use std::path::Path;

use jni::JNIEnv;
use jni::objects::{JObject, JValue};

use crate::jni_util::{
    JErr, JResult, call, call_int, call_obj, call_static_obj, call_string, copy_to_stream,
    new_object, static_int_field, static_obj_field, with_activity, with_env,
};

/// The first Android version with `MediaStore.Downloads` (Android 10).
const MIN_SDK: i32 = 29;
/// The folder inside the public Downloads folder.
pub const FOLDER: &str = "wifi-wabbit";

/// A file that was added to the Downloads folder.
#[derive(Clone, Debug)]
pub struct Saved {
    /// Its `content://` address, for the share sheet.
    pub uri: String,
    /// Where the user finds it: `Download/wifi-wabbit/<name>`.
    pub place: String,
}

/// Can zips be put into the Downloads folder (Android 10 and later)?
pub fn available() -> bool {
    with_env(|env, _| static_int_field(env, "android/os/Build$VERSION", "SDK_INT"))
        .is_ok_and(|v| v >= MIN_SDK)
}

/// Adds `zip` to `Download/wifi-wabbit/` under the display name `name`. The file is invisible to
/// other apps until it is complete (`IS_PENDING`); an entry that could not be written is removed
/// again. A name that is taken gets a number from the system.
pub fn save_to_downloads(zip: &Path, name: &str) -> JResult<Saved> {
    let mut file =
        File::open(zip).map_err(|e| JErr::Java(format!("cannot read {}: {e}", zip.display())))?;
    with_env(|env, ctx| {
        let resolver = call_obj(
            env,
            ctx,
            "getContentResolver",
            "()Landroid/content/ContentResolver;",
            &[],
        )?;
        let pending = content_values(env, 1)?;
        put_str(env, &pending, "_display_name", name)?;
        put_str(env, &pending, "mime_type", "application/zip")?;
        put_str(
            env,
            &pending,
            "relative_path",
            &format!("Download/{FOLDER}"),
        )?;
        let collection = static_obj_field(
            env,
            "android/provider/MediaStore$Downloads",
            "EXTERNAL_CONTENT_URI",
            "Landroid/net/Uri;",
        )?;
        let uri = call_obj(
            env,
            &resolver,
            "insert",
            "(Landroid/net/Uri;Landroid/content/ContentValues;)Landroid/net/Uri;",
            &[JValue::Object(&collection), JValue::Object(&pending)],
        )?;
        if uri.is_null() {
            return Err(JErr::Java(
                "the system did not accept a new file in Downloads".into(),
            ));
        }
        if let Err(e) = write_into(env, &resolver, &uri, &mut file) {
            let null = JObject::null();
            let _ = call_int(
                env,
                &resolver,
                "delete",
                "(Landroid/net/Uri;Ljava/lang/String;[Ljava/lang/String;)I",
                &[
                    JValue::Object(&uri),
                    JValue::Object(&null),
                    JValue::Object(&null),
                ],
            );
            return Err(e);
        }
        // complete: now other apps (and the file manager) may see it
        let done = content_values(env, 0)?;
        let null = JObject::null();
        call_int(
            env,
            &resolver,
            "update",
            "(Landroid/net/Uri;Landroid/content/ContentValues;Ljava/lang/String;[Ljava/lang/String;)I",
            &[
                JValue::Object(&uri),
                JValue::Object(&done),
                JValue::Object(&null),
                JValue::Object(&null),
            ],
        )?;
        Ok(Saved {
            uri: call_string(env, &uri, "toString")?.unwrap_or_default(),
            place: format!("Download/{FOLDER}/{name}"),
        })
    })
}

/// Opens the share sheet for the file at `uri` (see [`Saved::uri`]).
pub fn share(uri: &str, title: &str) -> JResult<()> {
    // `startActivity` is called on the Activity (the share sheet belongs to the screen the user sees)
    with_activity(|env, activity| {
        let text = env.new_string(uri)?;
        let parsed = call_static_obj(
            env,
            "android/net/Uri",
            "parse",
            "(Ljava/lang/String;)Landroid/net/Uri;",
            &[JValue::Object(&text)],
        )?;
        let action = env.new_string("android.intent.action.SEND")?;
        let intent = new_object(
            env,
            "android/content/Intent",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&action)],
        )?;
        let mime = env.new_string("application/zip")?;
        call_obj(
            env,
            &intent,
            "setType",
            "(Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&mime)],
        )?;
        let key = env.new_string("android.intent.extra.STREAM")?;
        call_obj(
            env,
            &intent,
            "putExtra",
            "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;",
            &[JValue::Object(&key), JValue::Object(&parsed)],
        )?;
        // Intent.FLAG_GRANT_READ_URI_PERMISSION: the receiving app may read the file
        call_obj(
            env,
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(1)],
        )?;
        let label = env.new_string(title)?;
        let chooser = call_static_obj(
            env,
            "android/content/Intent",
            "createChooser",
            "(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;",
            &[JValue::Object(&intent), JValue::Object(&label)],
        )?;
        call(
            env,
            activity,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&chooser)],
        )?;
        Ok(())
    })
}

/// A `ContentValues` that holds `is_pending` (`MediaColumns.IS_PENDING`): 1 hides the entry until
/// it is complete, 0 publishes it.
fn content_values<'l>(env: &mut JNIEnv<'l>, pending: i32) -> JResult<JObject<'l>> {
    let v = new_object(env, "android/content/ContentValues", "()V", &[])?;
    put_int(env, &v, "is_pending", pending)?;
    Ok(v)
}

fn put_str(env: &mut JNIEnv, values: &JObject, key: &str, text: &str) -> JResult<()> {
    let (k, t) = (env.new_string(key)?, env.new_string(text)?);
    call(
        env,
        values,
        "put",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        &[JValue::Object(&k), JValue::Object(&t)],
    )?;
    Ok(())
}

fn put_int(env: &mut JNIEnv, values: &JObject, key: &str, n: i32) -> JResult<()> {
    let k = env.new_string(key)?;
    let boxed = new_object(env, "java/lang/Integer", "(I)V", &[JValue::Int(n)])?;
    call(
        env,
        values,
        "put",
        "(Ljava/lang/String;Ljava/lang/Integer;)V",
        &[JValue::Object(&k), JValue::Object(&boxed)],
    )?;
    Ok(())
}

/// Opens the entry for writing, copies the file into it and closes it again.
fn write_into(env: &mut JNIEnv, resolver: &JObject, uri: &JObject, file: &mut File) -> JResult<()> {
    let out = call_obj(
        env,
        resolver,
        "openOutputStream",
        "(Landroid/net/Uri;)Ljava/io/OutputStream;",
        &[JValue::Object(uri)],
    )?;
    if out.is_null() {
        return Err(JErr::Java(
            "the new file in Downloads cannot be opened".into(),
        ));
    }
    let copied = copy_to_stream(env, &out, file);
    let closed = call(env, &out, "close", "()V", &[]);
    copied?;
    closed?;
    Ok(())
}
