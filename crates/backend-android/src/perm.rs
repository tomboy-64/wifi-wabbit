//! The location permission that Android ties the Wi-Fi name, BSSID and scan list to.

use jni::JNIEnv;
use jni::objects::{JObject, JValue};

use crate::jni_util::{JResult, app_context, call, call_bool, call_int, system_service};
use crate::wifi_api::sdk_int;

pub const FINE_LOCATION: &str = "android.permission.ACCESS_FINE_LOCATION";
const REQUEST_CODE: i32 = 4711;

/// `Context.checkSelfPermission` (API 23+, our minimum is 26); the application `Context` is enough.
pub fn granted(env: &mut JNIEnv, ctx: &JObject) -> JResult<bool> {
    let s = env.new_string(FINE_LOCATION)?;
    Ok(call_int(
        env,
        ctx,
        "checkSelfPermission",
        "(Ljava/lang/String;)I",
        &[JValue::Object(&s)],
    )? == 0)
}

/// The system location switch. Android 9 and later only (`LocationManager.isLocationEnabled`);
/// earlier versions: assumed on.
pub fn location_on(env: &mut JNIEnv, ctx: &JObject) -> JResult<bool> {
    if sdk_int(env)? < 28 {
        return Ok(true);
    }
    let app = app_context(env, ctx)?;
    let lm = system_service(env, &app, "location")?;
    if lm.is_null() {
        return Ok(true);
    }
    call_bool(env, &lm, "isLocationEnabled", "()Z", &[])
}

/// Shows the system permission dialog (no effect if it was refused twice: Android then answers
/// "denied" without asking). The answer is not awaited – `granted` is polled. `activity` must be
/// the `Activity` (see `jni_util::with_activity`): only an activity can show the dialog.
pub fn request(env: &mut JNIEnv, activity: &JObject) -> JResult<()> {
    let cls = env.find_class("java/lang/String")?;
    let s = env.new_string(FINE_LOCATION)?;
    let arr = env.new_object_array(1, &cls, &s)?;
    call(
        env,
        activity,
        "requestPermissions",
        "([Ljava/lang/String;I)V",
        &[JValue::Object(&arr), JValue::Int(REQUEST_CODE)],
    )?;
    Ok(())
}
