//! DNS latency from the Windows DNS client's own event channel
//! `Microsoft-Windows-DNS-Client/Operational` (disabled by default; enabling it needs
//! administrator rights once).
//!
//! Event 3006 = "DNS query is called for the name …", 3008 = "DNS query is completed for the
//! name …". The event carries no latency; it is the **difference of the two time stamps** of the
//! pair with the same process, name and type.
//!
//! Two honest limits, both repeated in the tooltip:
//! * the pair spans the whole call, including answers from the local DNS cache. An answer that
//!   completes in under [`MIN_WIRE_MS`] cannot have crossed the network and is not counted;
//! * the format of the event XML is taken from documentation – it has not been checked against a
//!   live system. If it differs, no sample is produced and the tooltip says "no query seen".
//!
//! This file is the pure part: XML → [`DnsEvent`], and the pairing/median logic.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::util::median;

pub const CHANNEL: &str = "Microsoft-Windows-DNS-Client/Operational";
pub const EV_QUERY: u32 = 3006;
pub const EV_DONE: u32 = 3008;

pub const WINDOW: Duration = Duration::from_secs(60);
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PENDING: usize = 512;
const MAX_SAMPLES: usize = 2000;
/// Faster than this: answered from the local cache, never on the wire.
pub const MIN_WIRE_MS: f32 = 1.0;

#[derive(Clone, Debug, PartialEq)]
pub struct DnsEvent {
    pub id: u32,
    /// `TimeCreated/@SystemTime` in microseconds since the Unix epoch.
    pub time_us: i64,
    pub pid: u32,
    pub name: String,
    pub qtype: String,
}

// ───────────────────────── XML ─────────────────────────

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// `attr="value"` inside the first `<tag …>` of `xml`.
fn attr<'a>(xml: &'a str, tag: &str, name: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{tag} "))?;
    let end = start + xml[start..].find('>')?;
    let head = &xml[start..end];
    let pos = head.find(&format!("{name}=\""))? + name.len() + 2;
    let len = head[pos..].find('"')?;
    Some(&head[pos..pos + len])
}

fn element_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{tag}"))?;
    let open_end = start + xml[start..].find('>')? + 1;
    let close = open_end + xml[open_end..].find(&format!("</{tag}>"))?;
    Some(xml[open_end..close].trim())
}

/// `<Data Name="QueryName">value</Data>`
fn data<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let marker = format!("<Data Name=\"{name}\"");
    let start = xml.find(&marker)?;
    let open_end = start + xml[start..].find('>')?;
    if xml[..open_end].ends_with('/') {
        return Some(""); // <Data Name="…"/> = empty
    }
    let open_end = open_end + 1;
    let close = open_end + xml[open_end..].find("</Data>")?;
    Some(xml[open_end..close].trim())
}

/// `2024-05-01T12:34:56.1234567Z` → µs since the Unix epoch.
pub fn parse_system_time(s: &str) -> Option<i64> {
    let s = s.trim().strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.split(':');
    let (h, mi, se): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    // microseconds from up to 6 fraction digits (the 7th is 100 ns)
    let us: i64 = format!("{frac:0<6}").get(..6)?.parse().ok()?;
    // days from civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000_000 + se * 1_000_000 + us)
}

/// Event XML (as rendered by `EvtRender`) → the fields we need. `None` = not a DNS query event
/// (or one we cannot read).
pub fn parse_event(xml: &str) -> Option<DnsEvent> {
    let id: u32 = element_text(xml, "EventID")?.parse().ok()?;
    if id != EV_QUERY && id != EV_DONE {
        return None;
    }
    Some(DnsEvent {
        id,
        time_us: parse_system_time(attr(xml, "TimeCreated", "SystemTime")?)?,
        pid: attr(xml, "Execution", "ProcessID")
            .and_then(|p| p.parse().ok())
            .unwrap_or(0),
        name: unescape(data(xml, "QueryName")?).to_ascii_lowercase(),
        qtype: unescape(data(xml, "QueryType").unwrap_or("")),
    })
}

// ───────────────────────── Pairing ─────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DnsStats {
    /// Median call-to-answer time of the lookups that went to the network.
    pub median_ms: Option<f32>,
    pub samples: u32,
    /// Lookups in the window answered too fast to have used the network (cache).
    pub cached: u32,
}

type Key = (u32, String, String);

#[derive(Default)]
pub struct Tracker {
    pending: HashMap<Key, i64>,
    /// (arrival, ms, from the network?)
    samples: VecDeque<(Instant, f32, bool)>,
}

impl Tracker {
    pub fn feed(&mut self, now: Instant, ev: DnsEvent) {
        let key = (ev.pid, ev.name, ev.qtype);
        match ev.id {
            EV_QUERY => {
                if self.pending.len() >= MAX_PENDING {
                    let limit = ev.time_us - QUERY_TIMEOUT.as_micros() as i64;
                    self.pending.retain(|_, t| *t > limit);
                    if self.pending.len() >= MAX_PENDING {
                        self.pending.clear();
                    }
                }
                self.pending.entry(key).or_insert(ev.time_us); // a repeated call keeps the first stamp
            }
            EV_DONE => {
                let Some(t0) = self.pending.remove(&key) else {
                    return;
                };
                let ms = (ev.time_us - t0) as f32 / 1000.0;
                // negative = clock step, beyond the timeout = belongs to some other, forgotten call
                if !(0.0..QUERY_TIMEOUT.as_secs_f32() * 1000.0).contains(&ms) {
                    return;
                }
                if self.samples.len() >= MAX_SAMPLES {
                    self.samples.pop_front();
                }
                self.samples.push_back((now, ms, ms >= MIN_WIRE_MS));
            }
            _ => {}
        }
    }

    pub fn stats(&mut self, now: Instant) -> DnsStats {
        while self
            .samples
            .front()
            .is_some_and(|(t, ..)| now.duration_since(*t) > WINDOW)
        {
            self.samples.pop_front();
        }
        let mut wire: Vec<f32> = self.samples.iter().filter(|s| s.2).map(|s| s.1).collect();
        DnsStats {
            median_ms: median(&mut wire),
            samples: wire.len() as u32,
            cached: (self.samples.len() - wire.len()) as u32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xml(id: u32, time: &str, pid: u32, name: &str, qtype: &str) -> String {
        format!(
            "<Event xmlns=\"http://schemas.microsoft.com/win/2004/08/events/event\"><System>\
             <Provider Name=\"Microsoft-Windows-DNS-Client\" Guid=\"{{1C95126E-7EEA-49A9-A3FE-A378B03DDB4D}}\"/>\
             <EventID>{id}</EventID><Version>0</Version><Level>4</Level>\
             <TimeCreated SystemTime=\"{time}\"/><EventRecordID>77</EventRecordID>\
             <Execution ProcessID=\"{pid}\" ThreadID=\"9\"/><Channel>{CHANNEL}</Channel></System>\
             <EventData><Data Name=\"QueryName\">{name}</Data><Data Name=\"QueryType\">{qtype}</Data>\
             <Data Name=\"QueryOptions\">140737488355328</Data><Data Name=\"ServerList\"/></EventData></Event>"
        )
    }

    #[test]
    fn system_time_to_microseconds() {
        assert_eq!(parse_system_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_system_time("1970-01-02T00:00:00.5Z"),
            Some(86_400_000_000 + 500_000)
        );
        // 2024-05-01T12:34:56.1234567Z: day number 19844 since the epoch
        assert_eq!(
            parse_system_time("2024-05-01T12:34:56.1234567Z"),
            Some((19_844 * 86_400 + 12 * 3600 + 34 * 60 + 56) * 1_000_000 + 123_456)
        );
        assert_eq!(
            parse_system_time("2000-03-01T00:00:00Z"),
            Some(951_868_800_000_000)
        ); // after a leap day
        for bad in [
            "",
            "2024-05-01",
            "2024-13-01T00:00:00Z",
            "2024-05-01T25:00:00Z",
            "garbage",
            "2024-05-01T12:34:56",
        ] {
            assert_eq!(parse_system_time(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn event_xml_is_read() {
        let e = parse_event(&xml(
            3006,
            "2024-05-01T12:34:56.1000000Z",
            4321,
            "WWW.Example.ORG",
            "1",
        ))
        .unwrap();
        assert_eq!(
            (e.id, e.pid, e.name.as_str(), e.qtype.as_str()),
            (3006, 4321, "www.example.org", "1")
        );
        assert_eq!(e.time_us % 1_000_000, 100_000);
        // escaped characters, an empty element, other event ids, nonsense
        assert_eq!(
            parse_event(&xml(
                3008,
                "2024-05-01T12:34:56Z",
                1,
                "a&amp;b.example",
                "28"
            ))
            .unwrap()
            .name,
            "a&b.example"
        );
        assert_eq!(
            parse_event(&xml(3010, "2024-05-01T12:34:56Z", 1, "x", "1")),
            None
        );
        assert_eq!(parse_event("<Event><System></System></Event>"), None);
        assert_eq!(parse_event(""), None);
        assert_eq!(data("<Data Name=\"ServerList\"/>", "ServerList"), Some(""));
        // EventID with attributes (Qualifiers) as some providers write it
        let x = xml(3008, "2024-05-01T12:34:56Z", 1, "x.example", "1")
            .replace("<EventID>", "<EventID Qualifiers=\"0\">");
        assert_eq!(parse_event(&x).map(|e| e.id), Some(3008));
    }

    fn ev(id: u32, ms: i64, pid: u32, name: &str) -> DnsEvent {
        DnsEvent {
            id,
            time_us: 1_700_000_000_000_000 + ms * 1000,
            pid,
            name: name.into(),
            qtype: "1".into(),
        }
    }

    #[test]
    fn latency_is_the_difference_of_the_pair_and_cache_hits_are_set_aside() {
        let now = Instant::now();
        let mut t = Tracker::default();
        for (i, (wait, name)) in [(12, "a.example"), (20, "b.example"), (40, "c.example")]
            .into_iter()
            .enumerate()
        {
            t.feed(now, ev(EV_QUERY, i as i64 * 1000, 100, name));
            t.feed(now, ev(EV_DONE, i as i64 * 1000 + wait, 100, name));
        }
        // answered after 0.2 ms: a cache hit
        t.feed(
            now,
            DnsEvent {
                time_us: 1_700_000_100_000_000,
                ..ev(EV_QUERY, 0, 100, "cached.example")
            },
        );
        t.feed(
            now,
            DnsEvent {
                time_us: 1_700_000_100_000_200,
                ..ev(EV_DONE, 0, 100, "cached.example")
            },
        );
        let s = t.stats(now);
        assert_eq!((s.median_ms, s.samples, s.cached), (Some(20.0), 3, 1));
    }

    #[test]
    fn unrelated_events_do_not_pair() {
        let now = Instant::now();
        let mut t = Tracker::default();
        t.feed(now, ev(EV_QUERY, 0, 100, "a.example"));
        t.feed(now, ev(EV_DONE, 10, 200, "a.example")); // other process
        t.feed(now, ev(EV_DONE, 10, 100, "b.example")); // other name
        t.feed(now, ev(EV_DONE, 10, 100, "a.example"));
        t.feed(now, ev(EV_DONE, 20, 100, "a.example")); // second answer, nothing pending any more
        assert_eq!(t.stats(now).samples, 1);
        // an answer long after the call belongs to something else
        t.feed(now, ev(EV_QUERY, 0, 1, "slow.example"));
        t.feed(now, ev(EV_DONE, 9000, 1, "slow.example"));
        // time going backwards (clock step)
        t.feed(now, ev(EV_QUERY, 5000, 2, "back.example"));
        t.feed(now, ev(EV_DONE, 4000, 2, "back.example"));
        assert_eq!(t.stats(now).samples, 1);
    }

    #[test]
    fn samples_leave_the_window_and_memory_is_bounded() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.feed(t0, ev(EV_QUERY, 0, 1, "a.example"));
        t.feed(t0, ev(EV_DONE, 10, 1, "a.example"));
        assert_eq!(t.stats(t0 + Duration::from_secs(30)).samples, 1);
        assert_eq!(t.stats(t0 + Duration::from_secs(61)), DnsStats::default());
        for i in 0..2000 {
            t.feed(t0, ev(EV_QUERY, i, 1, &format!("n{i}.example"))); // never answered
        }
        assert!(t.pending.len() <= MAX_PENDING);
    }
}
