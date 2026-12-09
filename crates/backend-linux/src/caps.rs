//! Linux capabilities: of the running thread (read, drop) and of the executable file (read).
//!
//! Why this exists: opening a packet socket (passive DNS timing) needs `CAP_NET_RAW`, but
//! only *opening* does. The program therefore opens the socket right at start and then
//! **drops the capability**, so the GUI never runs with it afterwards. A process can only
//! drop capabilities, never grant itself one – granting is done on the file (`setcap`).

use std::ffi::CString;
use std::io;
use std::path::Path;

pub const CAP_NET_RAW: u32 = 13;

const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;

#[repr(C)]
struct Header {
    version: u32,
    pid: i32, // 0 = calling thread
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Data {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

fn capget() -> io::Result<[Data; 2]> {
    let mut h = Header {
        version: LINUX_CAPABILITY_VERSION_3,
        pid: 0,
    };
    let mut d = [Data::default(); 2];
    // SAFETY: `h` and `d` are valid for the sizes the kernel expects for version 3
    // (one header, two data structs).
    let r = unsafe { libc::syscall(libc::SYS_capget, &mut h as *mut Header, d.as_mut_ptr()) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(d)
    }
}

fn capset(d: &[Data; 2]) -> io::Result<()> {
    let mut h = Header {
        version: LINUX_CAPABILITY_VERSION_3,
        pid: 0,
    };
    // SAFETY: as in `capget`; the kernel only reads `d`.
    let r = unsafe { libc::syscall(libc::SYS_capset, &mut h as *mut Header, d.as_ptr()) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Is the capability in the **effective** set of the calling thread?
pub fn effective(cap: u32) -> io::Result<bool> {
    let d = capget()?;
    Ok(d[(cap / 32) as usize].effective & (1 << (cap % 32)) != 0)
}

/// Removes the capability from the effective, permitted and inheritable set of the calling
/// thread; threads started afterwards inherit that. Call it **before any other thread
/// exists** (capabilities are per thread), i.e. first thing in `main`.
pub fn drop_cap(cap: u32) -> io::Result<()> {
    let mut d = capget()?;
    let (i, bit) = ((cap / 32) as usize, 1u32 << (cap % 32));
    d[i].effective &= !bit;
    d[i].permitted &= !bit;
    d[i].inheritable &= !bit;
    capset(&d)
}

// ───────────────────────── File capabilities ─────────────────────────

/// `security.capability` (`struct vfs_cap_data`, little endian): revision/flags word,
/// then per 32 capabilities a permitted and an inheritable word (v3 adds a root id).
/// True if `cap` is permitted **and** the effective flag is set (what `setcap …+ep` writes).
pub fn parse_file_caps(raw: &[u8], cap: u32) -> bool {
    let word = |i: usize| {
        raw.get(i * 4..i * 4 + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let Some(magic) = word(0) else { return false };
    let words = match magic & 0xff00_0000 {
        0x0100_0000 => 1, // VFS_CAP_REVISION_1: capabilities 0–31 only
        0x0200_0000 | 0x0300_0000 => 2,
        _ => return false,
    };
    let idx = (cap / 32) as usize;
    if idx >= words || magic & 1 == 0 {
        return false; // not covered, or not effective (the program would have to raise it itself)
    }
    word(1 + idx * 2).is_some_and(|permitted| permitted & (1 << (cap % 32)) != 0)
}

/// Does the **file** carry `CAP_NET_RAW` (effective + permitted)? "No attribute" is `Ok(false)`.
pub fn file_has_net_raw(path: &Path) -> io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let p = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let mut buf = [0u8; 64];
    // SAFETY: valid NUL-terminated strings and a buffer of the stated length.
    let n = unsafe {
        libc::getxattr(
            p.as_ptr(),
            c"security.capability".as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if n < 0 {
        let e = io::Error::last_os_error();
        return match e.raw_os_error() {
            Some(libc::ENODATA) | Some(libc::EOPNOTSUPP) => Ok(false),
            _ => Err(e),
        };
    }
    Ok(parse_file_caps(&buf[..n as usize], CAP_NET_RAW))
}

// ───────────────────────── Kernel version ─────────────────────────

/// `"6.18.44-fc-v1422"` → `(6, 18)`.
pub fn parse_kernel_version(release: &str) -> Option<(u32, u32)> {
    let mut it = release
        .trim()
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty());
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

/// Running kernel at least `major.minor`? Unknown counts as "no" (the caller then keeps what it has).
pub fn kernel_at_least(major: u32, minor: u32) -> bool {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .and_then(|s| parse_kernel_version(&s))
        .is_some_and(|v| v >= (major, minor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vfs(magic: u32, permitted: [u32; 2]) -> Vec<u8> {
        let mut v = magic.to_le_bytes().to_vec();
        for p in permitted {
            v.extend_from_slice(&p.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes()); // inheritable
        }
        v
    }

    #[test]
    fn file_caps_need_permitted_and_effective() {
        let raw = 1u32 << CAP_NET_RAW;
        assert!(parse_file_caps(&vfs(0x0200_0001, [raw, 0]), CAP_NET_RAW)); // setcap cap_net_raw+ep
        assert!(parse_file_caps(&vfs(0x0300_0001, [raw, 0]), CAP_NET_RAW)); // v3 (namespaced root id follows)
        assert!(
            !parse_file_caps(&vfs(0x0200_0000, [raw, 0]), CAP_NET_RAW),
            "+p without +e is not enough"
        );
        assert!(
            !parse_file_caps(&vfs(0x0200_0001, [1 << 12, 0]), CAP_NET_RAW),
            "another capability"
        );
        assert!(
            !parse_file_caps(&vfs(0x0200_0001, [0, raw]), CAP_NET_RAW),
            "bit in the wrong word"
        );
        assert!(
            parse_file_caps(&vfs(0x0200_0001, [0, 1 << 1]), 33),
            "capabilities above 31 live in the second word"
        );
    }

    #[test]
    fn file_caps_old_short_and_garbage_formats() {
        let raw = 1u32 << CAP_NET_RAW;
        // revision 1 has a single data word
        let mut v1 = 0x0100_0001u32.to_le_bytes().to_vec();
        v1.extend_from_slice(&raw.to_le_bytes());
        v1.extend_from_slice(&0u32.to_le_bytes());
        assert!(parse_file_caps(&v1, CAP_NET_RAW));
        assert!(
            !parse_file_caps(&v1, 33),
            "v1 cannot hold capabilities above 31"
        );
        assert!(!parse_file_caps(&[], CAP_NET_RAW));
        assert!(!parse_file_caps(&[1, 2, 3], CAP_NET_RAW));
        assert!(
            !parse_file_caps(&vfs(0x0900_0001, [raw, 0]), CAP_NET_RAW),
            "unknown revision"
        );
        assert!(
            !parse_file_caps(&0x0200_0001u32.to_le_bytes(), CAP_NET_RAW),
            "truncated"
        );
    }

    #[test]
    fn kernel_versions() {
        assert_eq!(parse_kernel_version("6.18.44-fc-v1422\n"), Some((6, 18)));
        assert_eq!(parse_kernel_version("5.7.0"), Some((5, 7)));
        assert_eq!(parse_kernel_version("4.19"), Some((4, 19)));
        assert_eq!(parse_kernel_version("garbage"), None);
        assert_eq!(parse_kernel_version("5"), None);
        assert!(
            kernel_at_least(3, 0),
            "this machine runs a kernel newer than 3.0"
        );
    }

    #[test]
    fn a_file_without_the_attribute_is_simply_false() {
        let p = std::env::temp_dir().join(format!("wabbit-caps-{}", std::process::id()));
        std::fs::write(&p, b"x").unwrap();
        assert!(!file_has_net_raw(&p).unwrap());
        let _ = std::fs::remove_file(&p);
        assert!(file_has_net_raw(Path::new("/definitely/not/here")).is_err());
    }

    #[test]
    fn reads_the_real_attribute_back() {
        let p = std::env::temp_dir().join(format!("wabbit-caps-set-{}", std::process::id()));
        std::fs::write(&p, b"x").unwrap();
        let cp = CString::new(p.to_str().unwrap()).unwrap();
        let v = vfs(0x0200_0001, [1 << CAP_NET_RAW, 0]);
        // SAFETY: valid strings/buffer.
        let r = unsafe {
            libc::setxattr(
                cp.as_ptr(),
                c"security.capability".as_ptr(),
                v.as_ptr().cast(),
                v.len(),
                0,
            )
        };
        if r != 0 {
            let _ = std::fs::remove_file(&p);
            return eprintln!(
                "cannot set file capabilities here, skipped: {}",
                io::Error::last_os_error()
            );
        }
        assert!(file_has_net_raw(&p).unwrap());
        let _ = std::fs::remove_file(&p);
    }

    /// Capabilities are per thread: dropping in a test thread leaves the rest untouched.
    #[test]
    fn dropping_a_capability_is_visible_and_irreversible() {
        std::thread::spawn(|| {
            if !effective(CAP_NET_RAW).unwrap_or(false) {
                return eprintln!("CAP_NET_RAW not held here, skipped");
            }
            drop_cap(CAP_NET_RAW).unwrap();
            assert!(!effective(CAP_NET_RAW).unwrap());
            // and the kernel agrees: creating a packet socket is refused now
            // SAFETY: plain syscall; a returned fd is closed right away.
            let fd = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_DGRAM, 0) };
            assert!(fd < 0 && io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied);
            // it cannot be taken back
            let mut d = capget().unwrap();
            d[0].effective |= 1 << CAP_NET_RAW;
            assert!(capset(&d).is_err());
        })
        .join()
        .unwrap();
    }
}
