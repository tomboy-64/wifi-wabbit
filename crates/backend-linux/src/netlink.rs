//! Minimaler Netlink-/Generic-Netlink-Baukasten.
//!
//! Zweigeteilt:
//! * **Reine Byte-Parser/-Builder** (`Attr`, `attrs`, `messages`, `genl`,
//!   `put_attr`, `build_genl`, `parse_family`) – laufen und testen auf jedem
//!   Rechner, ohne Socket.
//! * **Dünner Socket-Teil** (`GenlSocket`, nur Linux) – `socket/bind/send/recv`
//!   über `libc`, sonst nichts.
//!
//! Netlink kodiert Zahlen in **Host-Byte-Order** (nicht Network-Order) –
//! deshalb überall `from_ne_bytes`/`to_ne_bytes`. Dagegen sind Felder *in*
//! eingebetteten 802.11-Frames immer Little-Endian (siehe `nl80211`).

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

/// Ein Netlink-Attribut (TLV). `ty` ohne NESTED-/BYTEORDER-Flags.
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
    /// Nullterminierter (oder unterminierter) String.
    pub fn cstr(&self) -> Option<String> {
        let end = self.data.iter().position(|b| *b == 0).unwrap_or(self.data.len());
        Some(String::from_utf8_lossy(&self.data[..end]).into_owned())
    }
    pub fn mac(&self) -> Option<[u8; 6]> {
        self.data.get(..6)?.try_into().ok()
    }
    /// Verschachtelte Attribute (`data` ist selbst eine Attributliste).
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
        // Kaputte Länge ⇒ Iteration endet, statt zu paniken oder zu raten.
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

/// Erstes Attribut dieses Typs.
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

/// Generic-Netlink-Nutzlast: `cmd` + Attributliste.
#[derive(Clone, Copy, Debug)]
pub struct Genl<'a> {
    pub cmd: u8,
    pub attrs: &'a [u8],
}

pub fn genl(payload: &[u8]) -> Option<Genl<'_>> {
    Some(Genl { cmd: *payload.first()?, attrs: payload.get(GENL_HDRLEN..)? })
}

pub fn build_genl(msg_type: u16, flags: u16, seq: u32, cmd: u8, attr_bytes: &[u8]) -> Vec<u8> {
    let total = NLMSG_HDRLEN + GENL_HDRLEN + attr_bytes.len();
    let mut v = Vec::with_capacity(total);
    v.extend_from_slice(&(total as u32).to_ne_bytes());
    v.extend_from_slice(&msg_type.to_ne_bytes());
    v.extend_from_slice(&flags.to_ne_bytes());
    v.extend_from_slice(&seq.to_ne_bytes());
    v.extend_from_slice(&0u32.to_ne_bytes()); // pid: Kernel vergibt
    v.push(cmd);
    v.push(1); // genl version
    v.extend_from_slice(&0u16.to_ne_bytes());
    v.extend_from_slice(attr_bytes);
    v
}

// ───────────────────────── Familien-Auflösung ─────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Family {
    pub id: u16,
    /// (Gruppenname, Gruppen-ID) – z. B. `("mlme", 5)` bei nl80211.
    pub groups: Vec<(String, u32)>,
}

impl Family {
    pub fn group(&self, name: &str) -> Option<u32> {
        self.groups.iter().find(|(n, _)| n == name).map(|(_, id)| *id)
    }
}

/// Wertet die Antwort auf `CTRL_CMD_GETFAMILY` aus.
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

// ───────────────────────── Socket (nur Linux) ─────────────────────────

#[cfg(target_os = "linux")]
pub use sock::GenlSocket;

#[cfg(target_os = "linux")]
mod sock {
    use super::*;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    static SEQ: AtomicU32 = AtomicU32::new(1);
    /// Dumps (z. B. GET_SCAN mit vielen BSS) liefern Nachrichten > 16 KiB.
    const RECV_BUF: usize = 128 * 1024;

    pub struct GenlSocket {
        fd: OwnedFd,
    }

    fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) }
    }

    impl GenlSocket {
        /// Öffnet einen NETLINK_GENERIC-Socket. Standard-Timeout 3 s.
        pub fn open() -> io::Result<Self> {
            // SAFETY: reine Syscalls mit gültigen Argumenten; der Rückgabe-fd
            // wird sofort in einen OwnedFd (RAII) übernommen.
            let fd = cvt(unsafe {
                libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_GENERIC)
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

        /// Multicast-Gruppe abonnieren (`NETLINK_ADD_MEMBERSHIP`).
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
            if n < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
        }

        /// Empfängt ein Datagramm (kann mehrere Netlink-Nachrichten enthalten).
        /// Timeout ⇒ `ErrorKind::WouldBlock`; Pufferüberlauf im Kernel ⇒
        /// `raw_os_error() == Some(ENOBUFS)`.
        pub fn recv(&self, buf: &mut Vec<u8>) -> io::Result<()> {
            buf.resize(RECV_BUF, 0);
            let n = unsafe {
                libc::recv(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), libc::MSG_TRUNC)
            };
            if n < 0 {
                buf.clear();
                return Err(io::Error::last_os_error());
            }
            let n = n as usize;
            if n > RECV_BUF {
                buf.clear();
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Netlink-Nachricht größer als Empfangspuffer"));
            }
            buf.truncate(n);
            Ok(())
        }

        /// Anfrage senden und alle Antworten dieser Anfrage einsammeln.
        /// Endet bei `NLMSG_DONE` (Dump) bzw. ACK (`NLMSG_ERROR` mit 0).
        /// Rückgabe: `(cmd, Attributbytes)` je Antwortnachricht.
        pub fn request(&self, family: u16, flags: u16, cmd: u8, attr_bytes: &[u8]) -> io::Result<Vec<(u8, Vec<u8>)>> {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            self.send(&build_genl(family, flags | NLM_F_REQUEST, seq, cmd, attr_bytes))?;
            let mut out = Vec::new();
            let mut buf = Vec::new();
            loop {
                self.recv(&mut buf)?;
                for m in messages(&buf) {
                    if m.seq != seq {
                        continue; // Rest einer früheren Anfrage
                    }
                    match m.ty {
                        NLMSG_DONE => return Ok(out),
                        NLMSG_ERROR => {
                            let errno = m.payload.get(..4).map(|b| i32::from_ne_bytes(b.try_into().unwrap_or([0; 4])));
                            return match errno {
                                Some(0) => Ok(out),
                                Some(e) => Err(io::Error::from_raw_os_error(-e)),
                                None => Err(io::Error::new(io::ErrorKind::InvalidData, "kaputte NLMSG_ERROR")),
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

        /// Generic-Netlink-Familie per Name auflösen (z. B. `"nl80211"`).
        /// Unbekannte Familie ⇒ `ErrorKind::NotFound`.
        pub fn resolve_family(&self, name: &str) -> io::Result<Family> {
            let mut a = Vec::new();
            put_cstr(&mut a, CTRL_ATTR_FAMILY_NAME, name);
            let replies = self.request(GENL_ID_CTRL, NLM_F_ACK, CTRL_CMD_GETFAMILY, &a)?;
            replies
                .iter()
                .find_map(|(_, at)| parse_family(at))
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Familie nicht gefunden"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribute_roundtrip_mit_padding() {
        let mut b = Vec::new();
        put_attr(&mut b, 1, &[0xAA]); // 5 Byte ⇒ auf 8 aufgefüllt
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
        // zweites Attribut behauptet 200 Byte, ist aber nur 8 lang
        b.extend_from_slice(&200u16.to_ne_bytes());
        b.extend_from_slice(&2u16.to_ne_bytes());
        b.extend_from_slice(&[0; 4]);
        assert_eq!(attrs(&b).count(), 1);
        // Länge < 4 darf nicht endlos laufen
        let z = [0u8, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(attrs(&z).count(), 0);
        assert_eq!(attrs(&[1, 2]).count(), 0);
    }

    #[test]
    fn letztes_attribut_ohne_padding() {
        // 5 Byte Attribut am Pufferende, kein Padding mehr vorhanden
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
        // abgeschnittene zweite Nachricht wird verworfen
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

    /// Echter Socket-Test gegen den Kernel-Controller „nlctrl“ (gibt es
    /// überall, braucht keine WLAN-Hardware). Prüft Senden, Empfangen,
    /// Seq-Zuordnung, Dump-/ACK-Ende und die Familien-Auflösung.
    #[cfg(target_os = "linux")]
    #[test]
    fn nlctrl_ueber_echten_socket() {
        let Ok(s) = GenlSocket::open() else {
            eprintln!("Netlink-Socket nicht verfügbar – Test übersprungen");
            return;
        };
        let f = s.resolve_family("nlctrl").expect("nlctrl muss existieren");
        assert_eq!(f.id, GENL_ID_CTRL);
        assert!(f.group("notify").is_some(), "nlctrl hat die Gruppe 'notify': {f:?}");
        // unbekannte Familie ⇒ NotFound (ENOENT), nicht Hängen/Panik.
        // (Namen > 15 Zeichen lehnt der Kernel mit EINVAL ab – GENL_NAMSIZ.)
        let e = s.resolve_family("no-such-fam").unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        // Dump aller Familien (mehrteilige Antwort, Ende per NLMSG_DONE)
        let all = s.request(GENL_ID_CTRL, NLM_F_DUMP, CTRL_CMD_GETFAMILY, &[]).unwrap();
        assert!(all.len() >= 2);
        assert!(all.iter().any(|(_, a)| parse_family(a).is_some_and(|f| f.id == GENL_ID_CTRL)));
    }
}
