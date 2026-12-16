//! Calls into `WifiManager`: the current connection, the scan results, the DHCP lease length.

use jni::JNIEnv;
use jni::objects::JObject;

use wifi_wabbit_core::models::{ApEntry, Band};

use crate::ie::RawIe;
use crate::jni_util::*;
use crate::net::RawDhcp;
use crate::scan::{RawScan, to_ap_entries};
use crate::wifi::RawWifi;

pub fn sdk_int(env: &mut JNIEnv) -> JResult<i32> {
    static_int_field(env, "android/os/Build$VERSION", "SDK_INT")
}

pub fn wifi_manager<'l>(env: &mut JNIEnv<'l>, ctx: &JObject) -> JResult<JObject<'l>> {
    let app = app_context(env, ctx)?;
    let wm = system_service(env, &app, "wifi")?;
    if wm.is_null() {
        return Err(JErr::Jni("this device has no WifiManager".into()));
    }
    Ok(wm)
}

/// `SystemClock.elapsedRealtime()` in microseconds – the clock `ScanResult.timestamp` uses.
pub fn now_us(env: &mut JNIEnv) -> JResult<i64> {
    Ok(call_static_long(env, "android/os/SystemClock", "elapsedRealtime")?.saturating_mul(1000))
}

/// `WifiManager.getConnectionInfo()` (deprecated since API 31, but the one call that exists on
/// every version we support and needs no Java callback class).
pub fn read_wifi(env: &mut JNIEnv, wifi: &JObject, sdk: i32) -> JResult<RawWifi> {
    let info = call_obj(
        env,
        wifi,
        "getConnectionInfo",
        "()Landroid/net/wifi/WifiInfo;",
        &[],
    )?;
    if info.is_null() {
        return Ok(RawWifi {
            supplicant: "UNKNOWN".into(),
            ..Default::default()
        });
    }
    let supplicant = {
        let st = call_obj(
            env,
            &info,
            "getSupplicantState",
            "()Landroid/net/wifi/SupplicantState;",
            &[],
        )?;
        if st.is_null() {
            None
        } else {
            call_string(env, &st, "name")?
        }
    };
    Ok(RawWifi {
        ssid: call_string(env, &info, "getSSID")?.unwrap_or_default(),
        bssid: call_string(env, &info, "getBSSID")?,
        rssi: call_int(env, &info, "getRssi", "()I", &[])?,
        link_speed: call_int(env, &info, "getLinkSpeed", "()I", &[])?,
        tx_speed: if sdk >= 29 {
            call_int(env, &info, "getTxLinkSpeedMbps", "()I", &[]).unwrap_or(-1)
        } else {
            -1
        },
        rx_speed: if sdk >= 29 {
            call_int(env, &info, "getRxLinkSpeedMbps", "()I", &[]).unwrap_or(-1)
        } else {
            -1
        },
        freq_mhz: call_int(env, &info, "getFrequency", "()I", &[])?,
        standard: if sdk >= 30 {
            call_int(env, &info, "getWifiStandard", "()I", &[]).unwrap_or(0)
        } else {
            0
        },
        supplicant: supplicant.unwrap_or_default(),
        // API 31+ (`SECURITY_TYPE_*`); a failing call means "not available"
        security: if sdk >= 31 {
            call_int(env, &info, "getCurrentSecurityType", "()I", &[]).ok()
        } else {
            None
        },
    })
}

fn read_ies(env: &mut JNIEnv, sr: &JObject) -> Vec<RawIe> {
    // `getInformationElements()` is API 30+. Any failure just means "no IEs": k/v/r then stay
    // "not measurable".
    let Ok(list) = call_obj(env, sr, "getInformationElements", "()Ljava/util/List;", &[]) else {
        return Vec::new();
    };
    each(env, &list, |env, ie| {
        let bytes = call_obj(env, ie, "getBytes", "()Ljava/nio/ByteBuffer;", &[])?;
        Ok(RawIe {
            id: call_int(env, ie, "getId", "()I", &[])?,
            id_ext: call_int(env, ie, "getIdExt", "()I", &[])?,
            bytes: byte_buffer(env, &bytes)?,
        })
    })
    .unwrap_or_default()
}

/// `WifiManager.startScan()` – **active**; only the "Scan now!" button calls it. Android limits
/// it (a foreground app: 4 scans in 2 minutes, switchable off in the developer options) and
/// answers `false` then; that is reported, not worked around. `Err(Security)` without the
/// `CHANGE_WIFI_STATE` permission.
pub fn start_scan(env: &mut JNIEnv, wifi: &JObject) -> JResult<bool> {
    call_bool(env, wifi, "startScan", "()Z", &[])
}

/// `WifiManager.getScanResults()` – what the system has already scanned; **no scan is started** here (see [`start_scan`]).
/// `Err(Security)` when the location permission is missing.
pub fn read_scan(env: &mut JNIEnv, wifi: &JObject, sdk: i32) -> JResult<Vec<ApEntry>> {
    let now = now_us(env)?;
    let list = call_obj(env, wifi, "getScanResults", "()Ljava/util/List;", &[])?;
    let raw = each(env, &list, |env, sr| {
        Ok(RawScan {
            bssid: string_field(env, sr, "BSSID")?.unwrap_or_default(),
            ssid: string_field(env, sr, "SSID")?.unwrap_or_default(),
            level: int_field(env, sr, "level")?,
            freq_mhz: int_field(env, sr, "frequency")?,
            timestamp_us: long_field(env, sr, "timestamp")?,
            standard: if sdk >= 30 {
                call_int(env, sr, "getWifiStandard", "()I", &[]).unwrap_or(0)
            } else {
                0
            },
            ies: if sdk >= 30 {
                read_ies(env, sr)
            } else {
                Vec::new()
            },
        })
    })?;
    Ok(to_ap_entries(&raw, now))
}

/// `WifiManager.getDhcpInfo()`: the DHCP server and the lease length (both IPv4 only).
pub fn read_dhcp(env: &mut JNIEnv, wifi: &JObject) -> JResult<Option<RawDhcp>> {
    let di = call_obj(env, wifi, "getDhcpInfo", "()Landroid/net/DhcpInfo;", &[])?;
    if di.is_null() {
        return Ok(None);
    }
    Ok(Some(RawDhcp {
        server: int_field(env, &di, "serverAddress")?,
        lease_secs: int_field(env, &di, "leaseDuration")?,
    }))
}

/// `WifiManager.is5GHzBandSupported()` (public API) and, from Android 11, `is6GHzBandSupported()`.
/// A call that fails leaves its band out (unknown); 2.4 GHz has no call and is not listed.
pub fn read_bands(env: &mut JNIEnv, wifi: &JObject, sdk: i32) -> Vec<(Band, bool)> {
    let mut v = Vec::new();
    if let Ok(b) = call_bool(env, wifi, "is5GHzBandSupported", "()Z", &[]) {
        v.push((Band::Ghz5, b));
    }
    if sdk >= 30
        && let Ok(b) = call_bool(env, wifi, "is6GHzBandSupported", "()Z", &[])
    {
        v.push((Band::Ghz6, b));
    }
    v
}

/// What `TrafficStats` counts: all traffic minus mobile traffic. `None` where the device does
/// not count (Android answers -1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    pub rx_bytes: Option<u64>,
    pub tx_bytes: Option<u64>,
    pub rx_packets: Option<u64>,
    pub tx_packets: Option<u64>,
}

pub fn read_traffic(env: &mut JNIEnv) -> JResult<Traffic> {
    const C: &str = "android/net/TrafficStats";
    let diff = |total: i64, mobile: i64| {
        (total >= 0 && mobile >= 0).then(|| total.saturating_sub(mobile).max(0) as u64)
    };
    let mut get = |total: &str, mobile: &str| -> JResult<Option<u64>> {
        Ok(diff(
            call_static_long(env, C, total)?,
            call_static_long(env, C, mobile)?,
        ))
    };
    Ok(Traffic {
        rx_bytes: get("getTotalRxBytes", "getMobileRxBytes")?,
        tx_bytes: get("getTotalTxBytes", "getMobileTxBytes")?,
        // The packets are a bonus: a device that fails here still has its bytes.
        rx_packets: get("getTotalRxPackets", "getMobileRxPackets").unwrap_or(None),
        tx_packets: get("getTotalTxPackets", "getMobileTxPackets").unwrap_or(None),
    })
}
