//! The parsers of bytes and text that other parties write – access points (information elements),
//! DNS servers, web servers and captive portals, the helper process – are fed with generated
//! input: no panic, whatever arrives. A release build aborts the whole program on a panic, so
//! an index or slice that is not checked is a way to crash it from the network.
//!
//! The input is generated from a fixed seed (the same on every run, no extra crate). Tests build
//! with overflow checks, so an unchecked calculation fails here too, although the release build
//! would only wrap. For a longer run: `WABBIT_FUZZ_N=2000000 cargo test -p wifi-wabbit-core
//! --test parser_input`; another sequence: `WABBIT_FUZZ_SEED=<number>`. A failure names the
//! test, the number of the input and the input itself.

use std::fmt::Debug;
use std::panic::{AssertUnwindSafe, catch_unwind};

use wifi_wabbit_core::{dns_probe, http_probe, ie_parser, tcp_helper, text};

// ───────────────────────── Generator ─────────────────────────

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1) // xorshift must not start at 0
    }
    fn step(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// 0 … n-1
    fn below(&mut self, n: usize) -> usize {
        (self.step() % n.max(1) as u64) as usize
    }
    fn byte(&mut self) -> u8 {
        self.step() as u8
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    /// Length fields and counts live at these values.
    fn edge(&mut self) -> u8 {
        *self.pick(&[0, 1, 2, 3, 4, 7, 8, 15, 16, 31, 32, 127, 128, 254, 255])
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n)
            .map(|_| {
                if self.below(4) == 0 {
                    self.edge()
                } else {
                    self.byte()
                }
            })
            .collect()
    }
    /// Some of the tokens, one after the other.
    fn text(&mut self, tokens: &[&str], most: usize) -> String {
        let n = self.below(most + 1);
        (0..n).map(|_| *self.pick(tokens)).collect()
    }
}

fn runs() -> u32 {
    std::env::var("WABBIT_FUZZ_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000)
}

fn seed() -> u64 {
    std::env::var("WABBIT_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x5eed)
}

/// Generates `runs()` inputs and calls `run` with each; a panic fails the test and names the input.
fn check<T: Debug>(name: &str, gen_input: impl Fn(&mut Rng) -> T, run: impl Fn(&T)) {
    let mut rng = Rng::new(seed());
    for i in 0..runs() {
        let input = gen_input(&mut rng);
        if catch_unwind(AssertUnwindSafe(|| run(&input))).is_err() {
            panic!(
                "{name}: panic on input #{i} (seed {}): {input:02x?}",
                seed()
            );
        }
    }
}

// ───────────────────────── Information elements ─────────────────────────

/// A TLV stream with mostly consistent lengths (so the parsers get deep), sometimes cut short.
fn information_elements(r: &mut Rng) -> Vec<u8> {
    // SSID, Country, HT caps, RSN, MDE, FTE, HT op, RM caps, Ext caps, VHT caps, VHT op,
    // Extension, HE caps (35), HE op (36)
    const IDS: [u8; 14] = [0, 7, 45, 48, 54, 55, 61, 70, 127, 191, 192, 255, 35, 36];
    let mut v = Vec::new();
    for _ in 0..=r.below(10) {
        let id = if r.below(5) == 0 {
            r.byte()
        } else {
            *r.pick(&IDS)
        };
        let len = if r.below(6) == 0 {
            usize::from(r.edge())
        } else {
            r.below(48)
        };
        let mut body = r.bytes(len);
        if id == 255 && !body.is_empty() {
            // the extension id: HE caps, HE op, EHT op, EHT caps, anything
            let ext = [35, 36, 106, 108, r.byte()];
            body[0] = *r.pick(&ext);
        }
        v.push(id);
        v.push(len as u8);
        v.extend(body);
    }
    if r.below(5) == 0 {
        let cut = r.below(v.len() + 1);
        v.truncate(cut);
    }
    v
}

fn every_parser_of_information_elements(ies: &[u8]) {
    let _ = ie_parser::iter_ies(ies).count();
    for (_, body) in ie_parser::iter_ies(ies) {
        let _ = ie_parser::parse_rsn(body);
    }
    let _ = ie_parser::parse_capabilities(ies);
    let _ = ie_parser::parse_standard(ies);
    let _ = ie_parser::parse_ssid(ies);
    let _ = ie_parser::parse_assoc_ies(ies);
    // 2.4, 5 and 6 GHz channels, the ends of the band plan, and nonsense
    for freq in [2412, 2484, 5180, 5955, 6415, 7115, 0, 1, u32::MAX] {
        let _ = ie_parser::parse_radio(ies, freq);
    }
}

#[test]
fn information_elements_of_any_length_and_shape() {
    check("information elements (TLV)", information_elements, |ies| {
        every_parser_of_information_elements(ies)
    });
}

#[test]
fn information_elements_as_random_bytes() {
    check(
        "information elements (random bytes)",
        |r| {
            let n = r.below(300);
            r.bytes(n)
        },
        |ies| every_parser_of_information_elements(ies),
    );
}

// ───────────────────────── DNS ─────────────────────────

#[test]
fn dns_replies_of_any_length_with_the_right_and_a_wrong_id() {
    check(
        "dns replies",
        |r| {
            let n = r.below(80);
            let mut reply = r.bytes(n);
            let id = r.step() as u16;
            if r.below(2) == 0 && reply.len() >= 2 {
                reply[..2].copy_from_slice(&id.to_be_bytes()); // an answer to our question
            }
            (reply, id)
        },
        |(reply, id)| {
            let _ = dns_probe::parse_reply(reply, *id);
        },
    );
}

#[test]
fn domain_names_of_any_kind() {
    check(
        "domain names",
        |r| {
            let n = r.below(260);
            (0..n)
                .map(|_| *r.pick(&['a', 'b', 'Z', '0', '.', '-', ' ', 'é', '\u{0}']))
                .collect::<String>()
        },
        |name| {
            let _ = dns_probe::valid_domain(name);
            let _ = dns_probe::build_query(0x1234, name);
        },
    );
}

// ───────────────────────── HTTP ─────────────────────────

#[test]
fn http_status_lines_of_any_kind() {
    check(
        "http status lines",
        |r| {
            if r.below(3) == 0 {
                let n = r.below(40);
                return r.bytes(n);
            }
            let line = format!(
                "HTTP/1.{} {}{}",
                r.pick(&["0", "1", "é", "", "11"]),
                r.pick(&["204", "20", "2é4", "999999", "", "-1", "+20", "200 OK\r\n"]),
                r.pick(&["", " ", "\r\n", "\u{0}"]),
            );
            line.into_bytes()
        },
        |head| {
            let _ = http_probe::parse_status(head);
        },
    );
}

#[test]
fn urls_of_any_kind() {
    const TOKENS: [&str; 17] = [
        "http://", "https://", "[", "]", ":", "/", "@", "é", "a", "1", "65536", "::1", " ", "\r\n",
        "%", "user:pw", "\u{0}",
    ];
    check(
        "urls",
        |r| r.text(&TOKENS, 12),
        |url| {
            let _ = http_probe::parse_url(url);
            let _ = text::mask_userinfo(url);
        },
    );
}

// ───────────────────────── The helper process ─────────────────────────

#[test]
fn lines_of_the_helper_protocol_and_its_command_line() {
    const TOKENS: [&str; 15] = [
        "IFACE ",
        "QUIT",
        "S\t",
        "E\t",
        "\t",
        "1.5",
        "nan",
        "inf",
        "-1",
        "99999999999999999999",
        "é",
        "\n",
        "\r",
        "",
        "--tcp-helper",
    ];
    check(
        "helper protocol",
        |r| r.text(&TOKENS, 10),
        |line| {
            let _ = tcp_helper::decode_request(line);
            let _ = tcp_helper::decode_report(line);
            let _ = tcp_helper::parse_args(line.split('\t').map(String::from));
        },
    );
}
