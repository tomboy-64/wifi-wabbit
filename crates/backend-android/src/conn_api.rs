//! Calls into `ConnectivityManager`: the Wi-Fi `Network` and its `LinkProperties`.

#![allow(unsafe_code)] // JNI: re-wrapping a local reference

use jni::JNIEnv;
use jni::objects::{JObject, JObjectArray, JValue};

use crate::jni_util::*;
use crate::net::{RawLink, RawProxy, RawRoute};

/// `NetworkCapabilities.TRANSPORT_WIFI` / `TRANSPORT_VPN`.
const TRANSPORT_WIFI: i32 = 1;
const TRANSPORT_VPN: i32 = 4;

#[derive(Clone, Debug)]
pub struct WifiNet {
    /// `Network.getNetworkHandle()`: what the NDK calls (`android_setsocknetwork`, …) take.
    pub handle: u64,
    pub link: RawLink,
}

/// The Wi-Fi network (not a VPN on top of it), wherever the system's default route goes.
/// `None`: Wi-Fi is not connected. `with_link = false` skips reading the link properties.
pub fn wifi_network(
    env: &mut JNIEnv,
    activity: &JObject,
    sdk: i32,
    with_link: bool,
) -> JResult<Option<WifiNet>> {
    let app = app_context(env, activity)?;
    let cm = system_service(env, &app, "connectivity")?;
    if cm.is_null() {
        return Err(JErr::Jni("this device has no ConnectivityManager".into()));
    }
    // `getAllNetworks()` is deprecated since API 31 but still answers, and it is the call that
    // also lists the Wi-Fi network while mobile data is the default.
    let arr = call_obj(env, &cm, "getAllNetworks", "()[Landroid/net/Network;", &[])?;
    if arr.is_null() {
        return Ok(None);
    }
    // SAFETY: the method's return type is `Network[]`.
    let arr = JObjectArray::from(unsafe { JObject::from_raw(arr.as_raw()) });
    each_in_array(env, &arr, |env, net| {
        let net_arg = [JValue::Object(net)];
        let caps = call_obj(
            env,
            &cm,
            "getNetworkCapabilities",
            "(Landroid/net/Network;)Landroid/net/NetworkCapabilities;",
            &net_arg,
        )?;
        if caps.is_null() {
            return Ok(None);
        }
        let wifi = call_bool(
            env,
            &caps,
            "hasTransport",
            "(I)Z",
            &[JValue::Int(TRANSPORT_WIFI)],
        )?;
        let vpn = call_bool(
            env,
            &caps,
            "hasTransport",
            "(I)Z",
            &[JValue::Int(TRANSPORT_VPN)],
        )?;
        if !wifi || vpn {
            return Ok(None);
        }
        let handle = call_long(env, net, "getNetworkHandle", "()J", &[])? as u64;
        let link = if with_link {
            let lp = call_obj(
                env,
                &cm,
                "getLinkProperties",
                "(Landroid/net/Network;)Landroid/net/LinkProperties;",
                &net_arg,
            )?;
            if lp.is_null() {
                RawLink::default()
            } else {
                read_link(env, &lp, sdk)
            }
        } else {
            RawLink::default()
        };
        Ok(Some(WifiNet { handle, link }))
    })
}

fn host_address(env: &mut JNIEnv, addr: &JObject) -> Option<String> {
    if addr.is_null() {
        return None;
    }
    call_string(env, addr, "getHostAddress").ok().flatten()
}

/// Every part is read on its own: one that fails (a method this Android version lacks, a hidden
/// API) leaves that part empty instead of failing the whole card.
fn read_link(env: &mut JNIEnv, lp: &JObject, sdk: i32) -> RawLink {
    let mut link = RawLink {
        iface: call_string(env, lp, "getInterfaceName").ok().flatten(),
        ..Default::default()
    };

    if let Ok(list) = call_obj(env, lp, "getLinkAddresses", "()Ljava/util/List;", &[]) {
        link.addresses = each(env, &list, |env, la| {
            let a = call_obj(env, la, "getAddress", "()Ljava/net/InetAddress;", &[])?;
            let host =
                host_address(env, &a).ok_or_else(|| JErr::Jni("address without text".into()))?;
            Ok((
                host,
                call_int(env, la, "getPrefixLength", "()I", &[])?.max(0) as u32,
            ))
        })
        .unwrap_or_default();
    }

    if let Ok(list) = call_obj(env, lp, "getRoutes", "()Ljava/util/List;", &[]) {
        link.routes = each(env, &list, |env, r| {
            let gw = call_obj(env, r, "getGateway", "()Ljava/net/InetAddress;", &[])?;
            Ok(RawRoute {
                is_default: call_bool(env, r, "isDefaultRoute", "()Z", &[])?,
                gateway: host_address(env, &gw),
            })
        })
        .unwrap_or_default();
    }

    if let Ok(list) = call_obj(env, lp, "getDnsServers", "()Ljava/util/List;", &[]) {
        link.dns = each(env, &list, |env, a| {
            host_address(env, a).ok_or_else(|| JErr::Jni("address without text".into()))
        })
        .unwrap_or_default();
    }

    if sdk >= 30 {
        // Not every version exposes it to apps (hidden-API restrictions): then `DhcpInfo` is used.
        link.dhcp_server = call_obj(
            env,
            lp,
            "getDhcpServerAddress",
            "()Ljava/net/Inet4Address;",
            &[],
        )
        .ok()
        .and_then(|a| host_address(env, &a));
    }

    if let Ok(p) = call_obj(env, lp, "getHttpProxy", "()Landroid/net/ProxyInfo;", &[])
        && !p.is_null()
    {
        let pac = call_obj(env, &p, "getPacFileUrl", "()Landroid/net/Uri;", &[])
            .ok()
            .filter(|u| !u.is_null())
            .and_then(|u| call_string(env, &u, "toString").ok().flatten())
            .unwrap_or_default();
        link.proxy = Some(RawProxy {
            host: call_string(env, &p, "getHost")
                .ok()
                .flatten()
                .unwrap_or_default(),
            port: call_int(env, &p, "getPort", "()I", &[]).unwrap_or(-1),
            // an empty `Uri` ("") means "no PAC file"
            pac_url: if pac == "<empty>" { String::new() } else { pac },
        });
    }
    link
}
