//! `getaddrinfo` results → socket addresses (for the network-bound resolver on Android;
//! compiled on every Unix host so it is tested here).

#![allow(unsafe_code)] // walks the addrinfo list getaddrinfo returned

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Walks a `struct addrinfo` list (stream sockets) and returns the addresses it names.
///
/// # Safety
/// `head` must be null or point to a valid list as returned by `getaddrinfo`.
pub unsafe fn collect(head: *const libc::addrinfo, port: u16) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    let mut p = head;
    while !p.is_null() {
        // SAFETY: `p` is a node of a valid list (caller's contract).
        let ai = unsafe { &*p };
        if !ai.ai_addr.is_null() {
            match ai.ai_family {
                libc::AF_INET
                    if ai.ai_addrlen as usize >= std::mem::size_of::<libc::sockaddr_in>() =>
                {
                    // SAFETY: family and length say this is a `sockaddr_in`.
                    let a = unsafe { &*(ai.ai_addr as *const libc::sockaddr_in) };
                    out.push(SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr))),
                        port,
                    ));
                }
                libc::AF_INET6
                    if ai.ai_addrlen as usize >= std::mem::size_of::<libc::sockaddr_in6>() =>
                {
                    // SAFETY: family and length say this is a `sockaddr_in6`.
                    let a = unsafe { &*(ai.ai_addr as *const libc::sockaddr_in6) };
                    out.push(SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(a.sin6_addr.s6_addr)),
                        port,
                    ));
                }
                _ => {}
            }
        }
        p = ai.ai_next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_a_list_of_both_families_and_skips_others() {
        // SAFETY: zeroed C structs are valid starting points; the fields that matter are set below.
        let mut v4: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        v4.sin_family = libc::AF_INET as _;
        v4.sin_addr.s_addr = u32::from_ne_bytes([192, 168, 1, 7]);
        let mut v6: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
        v6.sin6_family = libc::AF_INET6 as _;
        v6.sin6_addr.s6_addr = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).octets();

        let mut other: libc::addrinfo = unsafe { std::mem::zeroed() };
        other.ai_family = libc::AF_UNIX;
        let mut n6: libc::addrinfo = unsafe { std::mem::zeroed() };
        n6.ai_family = libc::AF_INET6;
        n6.ai_addrlen = std::mem::size_of::<libc::sockaddr_in6>() as _;
        n6.ai_addr = &mut v6 as *mut _ as *mut libc::sockaddr;
        n6.ai_next = &mut other;
        let mut n4: libc::addrinfo = unsafe { std::mem::zeroed() };
        n4.ai_family = libc::AF_INET;
        n4.ai_addrlen = std::mem::size_of::<libc::sockaddr_in>() as _;
        n4.ai_addr = &mut v4 as *mut _ as *mut libc::sockaddr;
        n4.ai_next = &mut n6;

        let got = unsafe { collect(&n4, 80) };
        assert_eq!(
            got,
            [
                "192.168.1.7:80".parse::<SocketAddr>().unwrap(),
                "[2001:db8::1]:80".parse().unwrap()
            ]
        );
    }

    #[test]
    fn an_empty_list_and_a_too_short_address_give_nothing() {
        assert!(unsafe { collect(std::ptr::null(), 80) }.is_empty());
        let mut v4: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        let mut n: libc::addrinfo = unsafe { std::mem::zeroed() };
        n.ai_family = libc::AF_INET;
        n.ai_addrlen = 2; // shorter than a sockaddr_in
        n.ai_addr = &mut v4 as *mut _ as *mut libc::sockaddr;
        assert!(unsafe { collect(&n, 80) }.is_empty());
    }
}
