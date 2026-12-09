//! Linux capabilities: of the running thread (read, drop) and of the executable file (read).
//!
//! Why this exists: opening a packet socket (passive DNS timing) needs `CAP_NET_RAW`, but
//! only *opening* does. The program therefore opens the socket right at start and then
//! **drops the capability**, so the GUI never runs with it afterwards. A process can only
//! drop capabilities, never grant itself one – granting is done on the file (`setcap`).

use std::io;
use std::path::Path;

use rustix::io::Errno;
use rustix::thread::{CapabilitySet, capabilities, set_capabilities};

pub const CAP_NET_RAW: u32 = 13;

/// The one bit of capability number `cap` (rustix keeps both kernel words in one `u64`).
fn bit(cap: u32) -> io::Result<CapabilitySet> {
    if cap >= 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "capability number out of range",
        ));
    }
    Ok(CapabilitySet::from_bits_retain(1u64 << cap))
}

/// Is the capability in the **effective** set of the calling thread?
pub fn effective(cap: u32) -> io::Result<bool> {
    Ok(capabilities(None)?.effective.contains(bit(cap)?))
}

/// Removes the capability from the effective, permitted and inheritable set of the calling
/// thread; threads started afterwards inherit that. Call it **before any other thread
/// exists** (capabilities are per thread), i.e. first thing in `main`.
pub fn drop_cap(cap: u32) -> io::Result<()> {
    let bit = bit(cap)?;
    let mut sets = capabilities(None)?;
    sets.effective.remove(bit);
    sets.permitted.remove(bit);
    sets.inheritable.remove(bit);
    Ok(set_capabilities(None, sets)?)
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
    let mut buf = [0u8; 64];
    match rustix::fs::getxattr(path, "security.capability", &mut buf[..]) {
        Ok(n) => Ok(parse_file_caps(&buf[..n], CAP_NET_RAW)),
        Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(false),
        Err(e) => Err(e.into()),
    }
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
        let v = vfs(0x0200_0001, [1 << CAP_NET_RAW, 0]);
        if let Err(e) = rustix::fs::setxattr(
            &p,
            "security.capability",
            &v,
            rustix::fs::XattrFlags::empty(),
        ) {
            let _ = std::fs::remove_file(&p);
            return eprintln!("cannot set file capabilities here, skipped: {e}");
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
            use rustix::net::{AddressFamily, SocketType, socket};
            assert_eq!(
                socket(AddressFamily::PACKET, SocketType::DGRAM, None).err(),
                Some(Errno::PERM)
            );
            // it cannot be taken back
            let mut sets = capabilities(None).unwrap();
            sets.effective |= CapabilitySet::NET_RAW;
            assert!(set_capabilities(None, sets).is_err());
        })
        .join()
        .unwrap();
    }
}
