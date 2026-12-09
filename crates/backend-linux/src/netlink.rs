//! Minimal Netlink/Generic Netlink toolkit.
//!
//! Two parts:
//! * **Pure byte parsers/builders** (`Attr`, `attrs`, `messages`, `genl`,
//!   `put_attr`, `build_genl`, `parse_family`) – run and test on any
//!   machine, without a socket.
//! * **Thin socket part** (`GenlSocket`, Linux only) – `socket/bind/send/recv`
//!   over `libc`, nothing else.
//!
//! Netlink encodes numbers in **host byte order** (not network order) –
//! hence `from_ne_bytes`/`to_ne_bytes` everywhere. In contrast, fields *inside*
//! embedded 802.11 frames are always little-endian (see `nl80211`).

pub const NLMSG_ERROR: u16 = 2;
pub const NLMSG_DONE: u16 = 3;
pub const NLM_F_REQUEST: u16 = 0x1;
pub const NLM_F_ACK: u16 = 0x4;
/// `NLM_F_ROOT | NLM_F_MATCH`
pub const NLM_F_DUMP: u16 = 0x300;

pub const GENL_ID_CTRL: u16 = 16;
pub const CTRL_CMD_GETFAMILY: u8 = 3;
pub const CTRL_ATTR_FAMILY_ID: u16 = 1;
pub const CTRL_ATTR_FAMILY_NAME: u16 = 2;
pub const CTRL_ATTR_MCAST_GROUPS: u16 = 7;
pub const CTRL_ATTR_MCAST_GRP_NAME: u16 = 1;
pub const CTRL_ATTR_MCAST_GRP_ID: u16 = 2;

const NLA_F_NESTED: u16 = 1 << 15;
const NLA_TYPE_MASK: u16 = 0x3fff;
const NLMSG_HDRLEN: usize = 16;
const GENL_HDRLEN: usize = 4;

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

// ───────────────────────── Attribute ─────────────────────────

/// A Netlink attribute (TLV). `ty` without NESTED/BYTEORDER flags.
#[derive(Clone, Copy, Debug)]
pub struct Attr<'a> {
    pub ty: u16,
    pub data: &'a [u8],
}

impl<'a> Attr<'a> {
    pub fn u8(&self) -> Option<u8> {
        self.data.first().copied()
    }
    pub fn i8(&self) -> Option<i8> {
        self.u8().map(|v| v as i8)
    }
    pub fn u16(&self) -> Option<u16> {
        Some(u16::from_ne_bytes(self.data.get(..2)?.try_into().ok()?))
    }
    pub fn u32(&self) -> Option<u32> {
        Some(u32::from_ne_bytes(self.data.get(..4)?.try_into().ok()?))
    }
    pub fn i32(&self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }
    pub fn u64(&self) -> Option<u64> {
        Some(u64::from_ne_bytes(self.data.get(..8)?.try_into().ok()?))
    }
    /// Null-terminated (or unterminated) string.
    pub fn cstr(&self) -> Option<String> {
        let end = self
            .data
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(self.data.len());
        Some(String::from_utf8_lossy(&self.data[..end]).into_owned())
    }
    pub fn mac(&self) -> Option<[u8; 6]> {
        self.data.get(..6)?.try_into().ok()
    }
    /// Nested attributes (`data` is itself an attribute list).
    pub fn nested(&self) -> AttrIter<'a> {
        attrs(self.data)
    }
}

pub struct AttrIter<'a>(&'a [u8]);

impl<'a> Iterator for AttrIter<'a> {
    type Item = Attr<'a>;
    fn next(&mut self) -> Option<Attr<'a>> {
        if self.0.len() < 4 {
            return None;
        }
        let len = u16::from_ne_bytes([self.0[0], self.0[1]]) as usize;
        let ty = u16::from_ne_bytes([self.0[2], self.0[3]]) & NLA_TYPE_MASK;
        // Broken length ⇒ iteration ends instead of panicking or guessing.
        if len < 4 || len > self.0.len() {
            self.0 = &[];
            return None;
        }
        let data = &self.0[4..len];
        self.0 = &self.0[align4(len).min(self.0.len())..];
        Some(Attr { ty, data })
    }
}

pub fn attrs(buf: &[u8]) -> AttrIter<'_> {
    AttrIter(buf)
}

/// First attribute of this type.
pub fn find(buf: &[u8], ty: u16) -> Option<Attr<'_>> {
    attrs(buf).find(|a| a.ty == ty)
}

pub fn put_attr(buf: &mut Vec<u8>, ty: u16, data: &[u8]) {
    buf.extend_from_slice(&((4 + data.len()) as u16).to_ne_bytes());
    buf.extend_from_slice(&ty.to_ne_bytes());
    buf.extend_from_slice(data);
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

pub fn put_u32(buf: &mut Vec<u8>, ty: u16, v: u32) {
    put_attr(buf, ty, &v.to_ne_bytes());
}

pub fn put_cstr(buf: &mut Vec<u8>, ty: u16, s: &str) {
    let mut d = s.as_bytes().to_vec();
    d.push(0);
    put_attr(buf, ty, &d);
}

pub fn put_nested(buf: &mut Vec<u8>, ty: u16, inner: &[u8]) {
    put_attr(buf, ty | NLA_F_NESTED, inner);
}

// ───────────────────────── Nachrichten ─────────────────────────

#[derive(Clone, Copy, Debug)]
pub struct NlMsg<'a> {
    pub ty: u16,
    pub flags: u16,
    pub seq: u32,
    pub payload: &'a [u8],
}

pub struct MsgIter<'a>(&'a [u8]);

impl<'a> Iterator for MsgIter<'a> {
    type Item = NlMsg<'a>;
    fn next(&mut self) -> Option<NlMsg<'a>> {
        let b = self.0;
        if b.len() < NLMSG_HDRLEN {
            return None;
        }
        let len = u32::from_ne_bytes(b[0..4].try_into().ok()?) as usize;
        if len < NLMSG_HDRLEN || len > b.len() {
            self.0 = &[];
            return None;
        }
        let m = NlMsg {
            ty: u16::from_ne_bytes([b[4], b[5]]),
            flags: u16::from_ne_bytes([b[6], b[7]]),
            seq: u32::from_ne_bytes(b[8..12].try_into().ok()?),
            payload: &b[NLMSG_HDRLEN..len],
        };
        self.0 = &b[align4(len).min(b.len())..];
        Some(m)
    }
}

pub fn messages(buf: &[u8]) -> MsgIter<'_> {
    MsgIter(buf)
}

/// Generic Netlink payload: `cmd` + attribute list.
#[derive(Clone, Copy, Debug)]
pub struct Genl<'a> {
    pub cmd: u8,
    pub attrs: &'a [u8],
}

pub fn genl(payload: &[u8]) -> Option<Genl<'_>> {
    Some(Genl {
        cmd: *payload.first()?,
        attrs: payload.get(GENL_HDRLEN..)?,
    })
}

pub fn build_genl(msg_type: u16, flags: u16, seq: u32, cmd: u8, attr_bytes: &[u8]) -> Vec<u8> {
    let total = NLMSG_HDRLEN + GENL_HDRLEN + attr_bytes.len();
    let mut v = Vec::with_capacity(total);
    v.extend_from_slice(&(total as u32).to_ne_bytes());
    v.extend_from_slice(&msg_type.to_ne_bytes());
    v.extend_from_slice(&flags.to_ne_bytes());
    v.extend_from_slice(&seq.to_ne_bytes());
    v.extend_from_slice(&0u32.to_ne_bytes()); // pid: assigned by the kernel
    v.push(cmd);
    v.push(1); // genl version
    v.extend_from_slice(&0u16.to_ne_bytes());
    v.extend_from_slice(attr_bytes);
    v
}

// ───────────────────────── Family resolution ─────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Family {
    pub id: u16,
    /// (group name, group ID) – e.g. `("mlme", 5)` for nl80211.
    pub groups: Vec<(String, u32)>,
}

impl Family {
    pub fn group(&self, name: &str) -> Option<u32> {
        self.groups
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, id)| *id)
    }
}

/// Evaluates the reply to `CTRL_CMD_GETFAMILY`.
pub fn parse_family(attr_bytes: &[u8]) -> Option<Family> {
    let id = find(attr_bytes, CTRL_ATTR_FAMILY_ID)?.u16()?;
    let mut groups = Vec::new();
    if let Some(g) = find(attr_bytes, CTRL_ATTR_MCAST_GROUPS) {
        for entry in g.nested() {
            let name = find(entry.data, CTRL_ATTR_MCAST_GRP_NAME).and_then(|a| a.cstr());
            let gid = find(entry.data, CTRL_ATTR_MCAST_GRP_ID).and_then(|a| a.u32());
            if let (Some(n), Some(i)) = (name, gid) {
                groups.push((n, i));
            }
        }
    }
    Some(Family { id, groups })
}

// ───────────────────────── Socket (Linux only) ─────────────────────────

#[cfg(target_os = "linux")]
pub use sock::{GenlSocket, dump_raw};

#[cfg(target_os = "linux")]
mod sock {
    use super::*;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    static SEQ: AtomicU32 = AtomicU32::new(1);
    /// Dumps (e.g. GET_SCAN with many BSS) deliver messages > 16 KiB.
    const RECV_BUF: usize = 128 * 1024;

    pub struct GenlSocket {
        fd: OwnedFd,
    }

    /// One-shot **dump** on any Netlink protocol: sends `body` after the Netlink header
    /// and returns `(message type, payload)` of every reply up to `NLMSG_DONE`.
    /// No root needed for the read-only dumps used here (addresses, sockets).
    pub fn dump_raw(
        protocol: libc::c_int,
        msg_type: u16,
        body: &[u8],
    ) -> io::Result<Vec<(u16, Vec<u8>)>> {
        let s = GenlSocket::open_proto(protocol)?;
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut req = Vec::with_capacity(NLMSG_HDRLEN + body.len());
        req.extend_from_slice(&((NLMSG_HDRLEN + body.len()) as u32).to_ne_bytes());
        req.extend_from_slice(&msg_type.to_ne_bytes());
        req.extend_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
        req.extend_from_slice(&seq.to_ne_bytes());
        req.extend_from_slice(&0u32.to_ne_bytes());
        req.extend_from_slice(body);
        s.send(&req)?;
        let mut out = Vec::new();
        let mut buf = Vec::new();
        loop {
            s.recv(&mut buf)?;
            for m in messages(&buf) {
                if m.seq != seq {
                    continue;
                }
                match m.ty {
                    NLMSG_DONE => return Ok(out),
                    NLMSG_ERROR => {
                        let errno = m
                            .payload
                            .get(..4)
                            .map(|b| i32::from_ne_bytes(b.try_into().unwrap_or([0; 4])));
                        return match errno {
                            Some(0) => Ok(out),
                            Some(e) => Err(io::Error::from_raw_os_error(-e)),
                            None => Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "malformed NLMSG_ERROR",
                            )),
                        };
                    }
                    t => out.push((t, m.payload.to_vec())),
                }
            }
        }
    }

    fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(r)
        }
    }

    impl GenlSocket {
        /// Opens a NETLINK_GENERIC socket. Default timeout 3 s.
        pub fn open() -> io::Result<Self> {
            Self::open_proto(libc::NETLINK_GENERIC)
        }

        /// Opens a Netlink socket of any protocol (`NETLINK_ROUTE`, `NETLINK_SOCK_DIAG`, …).
        pub fn open_proto(protocol: libc::c_int) -> io::Result<Self> {
            // SAFETY: plain syscalls with valid arguments; the returned fd
            // is immediately taken over by an OwnedFd (RAII).
            let fd = cvt(unsafe {
                libc::socket(
                    libc::AF_NETLINK,
                    libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                    protocol,
                )
            })?;
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            let mut sa: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
            sa.nl_family = libc::AF_NETLINK as libc::sa_family_t;
            cvt(unsafe {
                libc::bind(
                    fd.as_raw_fd(),
                    (&sa as *const libc::sockaddr_nl).cast(),
                    size_of::<libc::sockaddr_nl>() as libc::socklen_t,
                )
            })?;
            let s = GenlSocket { fd };
            s.set_timeout(Duration::from_secs(3))?;
            Ok(s)
        }

        pub fn set_timeout(&self, d: Duration) -> io::Result<()> {
            let tv = libc::timeval {
                tv_sec: d.as_secs() as libc::time_t,
                tv_usec: d.subsec_micros() as libc::suseconds_t,
            };
            cvt(unsafe {
                libc::setsockopt(
                    self.fd.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVTIMEO,
                    (&tv as *const libc::timeval).cast(),
                    size_of::<libc::timeval>() as libc::socklen_t,
                )
            })?;
            Ok(())
        }

        /// Subscribe to a multicast group (`NETLINK_ADD_MEMBERSHIP`).
        pub fn add_membership(&self, group: u32) -> io::Result<()> {
            cvt(unsafe {
                libc::setsockopt(
                    self.fd.as_raw_fd(),
                    libc::SOL_NETLINK,
                    libc::NETLINK_ADD_MEMBERSHIP,
                    (&group as *const u32).cast(),
                    size_of::<u32>() as libc::socklen_t,
                )
            })?;
            Ok(())
        }

        fn send(&self, msg: &[u8]) -> io::Result<()> {
            let n = unsafe { libc::send(self.fd.as_raw_fd(), msg.as_ptr().cast(), msg.len(), 0) };
            if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        /// Receives a datagram (may contain several Netlink messages).
        /// Timeout ⇒ `ErrorKind::WouldBlock`; kernel buffer overflow ⇒
        /// `raw_os_error() == Some(ENOBUFS)`.
        pub fn recv(&self, buf: &mut Vec<u8>) -> io::Result<()> {
            buf.resize(RECV_BUF, 0);
            let n = unsafe {
                libc::recv(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    libc::MSG_TRUNC,
                )
            };
            if n < 0 {
                buf.clear();
                return Err(io::Error::last_os_error());
            }
            let n = n as usize;
            if n > RECV_BUF {
                buf.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Netlink message larger than receive buffer",
                ));
            }
            buf.truncate(n);
            Ok(())
        }

        /// Sends a request and collects all replies to this request.
        /// Ends at `NLMSG_DONE` (dump) or ACK (`NLMSG_ERROR` with 0).
        /// Returns: `(cmd, attribute bytes)` per reply message.
        pub fn request(
            &self,
            family: u16,
            flags: u16,
            cmd: u8,
            attr_bytes: &[u8],
        ) -> io::Result<Vec<(u8, Vec<u8>)>> {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            self.send(&build_genl(
                family,
                flags | NLM_F_REQUEST,
                seq,
                cmd,
                attr_bytes,
            ))?;
            let mut out = Vec::new();
            let mut buf = Vec::new();
            loop {
                self.recv(&mut buf)?;
                for m in messages(&buf) {
                    if m.seq != seq {
                        continue; // remainder of an earlier request
                    }
                    match m.ty {
                        NLMSG_DONE => return Ok(out),
                        NLMSG_ERROR => {
                            let errno = m
                                .payload
                                .get(..4)
                                .map(|b| i32::from_ne_bytes(b.try_into().unwrap_or([0; 4])));
                            return match errno {
                                Some(0) => Ok(out),
                                Some(e) => Err(io::Error::from_raw_os_error(-e)),
                                None => Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "malformed NLMSG_ERROR",
                                )),
                            };
                        }
                        t if t == family => {
                            if let Some(g) = genl(m.payload) {
                                out.push((g.cmd, g.attrs.to_vec()));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        /// Resolves a Generic Netlink family by name (e.g. `"nl80211"`).
        /// Unknown family ⇒ `ErrorKind::NotFound`.
        pub fn resolve_family(&self, name: &str) -> io::Result<Family> {
            let mut a = Vec::new();
            put_cstr(&mut a, CTRL_ATTR_FAMILY_NAME, name);
            let replies = self.request(GENL_ID_CTRL, NLM_F_ACK, CTRL_CMD_GETFAMILY, &a)?;
            replies
                .iter()
                .find_map(|(_, at)| parse_family(at))
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "family not found"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribute_roundtrip_mit_padding() {
        let mut b = Vec::new();
        put_attr(&mut b, 1, &[0xAA]); // 5 bytes ⇒ padded to 8
        put_u32(&mut b, 2, 0xDEADBEEF);
        put_cstr(&mut b, 3, "wlan0");
        assert_eq!(b.len() % 4, 0);
        let v: Vec<_> = attrs(&b).collect();
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].u8(), Some(0xAA));
        assert_eq!(v[1].u32(), Some(0xDEADBEEF));
        assert_eq!(v[2].cstr().as_deref(), Some("wlan0"));
    }

    #[test]
    fn kaputte_laenge_beendet_iteration_ohne_panik() {
        let mut b = Vec::new();
        put_u32(&mut b, 1, 7);
        // second attribute claims 200 bytes but is only 8 long
        b.extend_from_slice(&200u16.to_ne_bytes());
        b.extend_from_slice(&2u16.to_ne_bytes());
        b.extend_from_slice(&[0; 4]);
        assert_eq!(attrs(&b).count(), 1);
        // length < 4 must not loop forever
        let z = [0u8, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(attrs(&z).count(), 0);
        assert_eq!(attrs(&[1, 2]).count(), 0);
    }

    #[test]
    fn letztes_attribut_ohne_padding() {
        // 5-byte attribute at the end of the buffer, no padding left
        let mut b = Vec::new();
        b.extend_from_slice(&5u16.to_ne_bytes());
        b.extend_from_slice(&9u16.to_ne_bytes());
        b.push(0x42);
        let v: Vec<_> = attrs(&b).collect();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].data, &[0x42]);
    }

    #[test]
    fn nested_flag_wird_aus_typ_maskiert() {
        let mut inner = Vec::new();
        put_u32(&mut inner, 5, 1);
        let mut b = Vec::new();
        put_nested(&mut b, 94, &inner);
        let a = attrs(&b).next().unwrap();
        assert_eq!(a.ty, 94);
        assert_eq!(a.nested().next().unwrap().ty, 5);
    }

    #[test]
    fn nachricht_bauen_und_zerlegen() {
        let mut a = Vec::new();
        put_u32(&mut a, 3, 42);
        let m = build_genl(0x1c, NLM_F_REQUEST | NLM_F_DUMP, 77, 32, &a);
        assert_eq!(m.len() % 4, 0);
        let msgs: Vec<_> = messages(&m).collect();
        assert_eq!(msgs.len(), 1);
        assert_eq!((msgs[0].ty, msgs[0].seq), (0x1c, 77));
        let g = genl(msgs[0].payload).unwrap();
        assert_eq!(g.cmd, 32);
        assert_eq!(find(g.attrs, 3).and_then(|x| x.u32()), Some(42));
    }

    #[test]
    fn mehrere_nachrichten_in_einem_datagramm() {
        let mut d = build_genl(20, 0, 1, 1, &[]);
        d.extend(build_genl(21, 0, 2, 2, &[]));
        let v: Vec<_> = messages(&d).collect();
        assert_eq!(v.iter().map(|m| m.ty).collect::<Vec<_>>(), [20, 21]);
        // truncated second message is discarded
        d.truncate(d.len() - 2);
        assert_eq!(messages(&d).count(), 1);
    }

    #[test]
    fn familie_mit_multicast_gruppen() {
        let mut groups = Vec::new();
        for (i, (name, id)) in [("config", 4u32), ("mlme", 7u32)].iter().enumerate() {
            let mut g = Vec::new();
            put_cstr(&mut g, CTRL_ATTR_MCAST_GRP_NAME, name);
            put_u32(&mut g, CTRL_ATTR_MCAST_GRP_ID, *id);
            put_nested(&mut groups, (i + 1) as u16, &g);
        }
        let mut a = Vec::new();
        put_attr(&mut a, CTRL_ATTR_FAMILY_ID, &33u16.to_ne_bytes());
        put_nested(&mut a, CTRL_ATTR_MCAST_GROUPS, &groups);
        let f = parse_family(&a).unwrap();
        assert_eq!(f.id, 33);
        assert_eq!(f.group("mlme"), Some(7));
        assert_eq!(f.group("scan"), None);
        assert!(parse_family(&[]).is_none());
    }

    /// Real socket test against the kernel controller "nlctrl" (exists
    /// everywhere, needs no Wi-Fi hardware). Checks sending, receiving,
    /// seq matching, dump/ACK termination and family resolution.
    #[cfg(target_os = "linux")]
    #[test]
    fn nlctrl_ueber_echten_socket() {
        let Ok(s) = GenlSocket::open() else {
            eprintln!("Netlink socket unavailable – test skipped");
            return;
        };
        let f = s.resolve_family("nlctrl").expect("nlctrl must exist");
        assert_eq!(f.id, GENL_ID_CTRL);
        assert!(
            f.group("notify").is_some(),
            "nlctrl has the group 'notify': {f:?}"
        );
        // unknown family ⇒ NotFound (ENOENT), no hang/panic.
        // (Names > 15 characters are rejected by the kernel with EINVAL – GENL_NAMSIZ.)
        let e = s.resolve_family("no-such-fam").unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        // dump of all families (multi-part reply, ends with NLMSG_DONE)
        let all = s
            .request(GENL_ID_CTRL, NLM_F_DUMP, CTRL_CMD_GETFAMILY, &[])
            .unwrap();
        assert!(all.len() >= 2);
        assert!(
            all.iter()
                .any(|(_, a)| parse_family(a).is_some_and(|f| f.id == GENL_ID_CTRL))
        );
    }
}
