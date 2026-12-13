//! `ScanResult.getInformationElements()` (API 30+) hands out the elements already split into
//! id, extension id and body. The shared parser (`core::ie_parser`) wants the raw TLV bytes of a
//! beacon, so they are put back together here.

/// One `ScanResult.InformationElement`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawIe {
    pub id: i32,
    /// Only meaningful for id 255 (element ID extension).
    pub id_ext: i32,
    /// `getBytes()`: the body. Assumed to **exclude** the extension id (see docs/ARCHITECTURE.md, "First
    /// Android check"): the framework removes it when it splits the frame.
    pub bytes: Vec<u8>,
}

pub const EID_EXTENSION: i32 = 255;

/// Back to `id, length, body…` (with the extension id in front of the body for id 255).
/// Elements that cannot be encoded (id out of range, longer than 255 bytes) are dropped.
pub fn assemble(ies: &[RawIe]) -> Vec<u8> {
    let mut out = Vec::new();
    for ie in ies {
        let Ok(id) = u8::try_from(ie.id) else {
            continue;
        };
        let mut body = Vec::with_capacity(ie.bytes.len() + 1);
        if ie.id == EID_EXTENSION {
            let Ok(ext) = u8::try_from(ie.id_ext) else {
                continue;
            };
            body.push(ext);
        }
        body.extend_from_slice(&ie.bytes);
        let Ok(len) = u8::try_from(body.len()) else {
            continue;
        };
        out.push(id);
        out.push(len);
        out.extend_from_slice(&body);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wifi_wabbit_core::ie_parser::{iter_ies, parse_ssid, parse_standard};
    use wifi_wabbit_core::models::WifiStandard;

    fn ie(id: i32, id_ext: i32, bytes: &[u8]) -> RawIe {
        RawIe {
            id,
            id_ext,
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn plain_and_extension_elements() {
        let blob = assemble(&[
            ie(0, 0, b"Office"),
            ie(45, 0, &[1, 2, 3]),
            ie(255, 35, &[9, 9]),
        ]);
        assert_eq!(
            blob,
            [
                0, 6, b'O', b'f', b'f', b'i', b'c', b'e', 45, 3, 1, 2, 3, 255, 3, 35, 9, 9
            ]
        );
        let items: Vec<_> = iter_ies(&blob).map(|(id, b)| (id, b.len())).collect();
        assert_eq!(items, [(0, 6), (45, 3), (255, 3)]);
    }

    #[test]
    fn the_shared_parser_reads_what_was_assembled() {
        let blob = assemble(&[
            ie(0, 0, b"Lab"),
            ie(45, 0, &[0; 26]),
            ie(191, 0, &[0; 12]),
            ie(255, 35, &[0; 20]),
        ]);
        assert_eq!(parse_ssid(&blob).as_deref(), Some("Lab"));
        assert_eq!(
            parse_standard(&blob),
            WifiStandard::Wifi6,
            "HE capabilities are element 255 / extension 35"
        );
    }

    #[test]
    fn unencodable_elements_are_dropped_not_truncated() {
        let blob = assemble(&[
            ie(300, 0, &[1]),
            ie(7, 0, &[0; 256]),
            ie(255, 400, &[1]),
            ie(0, 0, b"x"),
        ]);
        assert_eq!(blob, [0, 1, b'x']);
        assert!(assemble(&[]).is_empty());
    }

    #[test]
    fn an_extension_element_with_a_full_body_cannot_be_encoded() {
        // 255 bytes of body + the extension id would be 256 bytes
        assert!(assemble(&[ie(255, 35, &[0; 255])]).is_empty());
        assert_eq!(assemble(&[ie(255, 35, &[0; 254])]).len(), 2 + 255);
    }
}
