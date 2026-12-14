//! TLS for the HTTPS check: rustls with the `ring` crypto provider and the trust anchors of
//! `webpki-roots` (the Mozilla root programme), the same on every platform.
//!
//! * **No system certificate store.** The roots are part of the program; a network that
//!   inspects TLS with its own CA, or a server with a private CA, therefore ends in a TLS error
//!   (`UnknownIssuer`) – which is itself a finding about the network.
//! * **The certificate is checked** (chain, host name or IP address, validity period against the
//!   clock of this computer – a clock that is far off shows as `NotValidYet`/`Expired`), but not
//!   for revocation.
//! * TLS 1.2 and 1.3, no client certificate, no session resumption, no ALPN (HTTP/1.1 only).
//! * Everything here is a way to get a *timing result*: [`Failure`] says what stopped the
//!   handshake; the caller turns it into a [`ProbeOutcome`](crate::models::ProbeOutcome).

use std::io;
use std::sync::{Arc, OnceLock};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use super::Limited;

/// An open TLS session over the adapter-bound socket.
pub(super) type Session = StreamOwned<ClientConnection, Limited>;

/// Why no session came about.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    /// The time limit ran out (a silent server, a lost packet).
    Timeout,
    /// Something answered, but not with a TLS handshake that was accepted: the reason as text.
    Refused(String),
}

/// The crypto provider: `ring`, the one that builds for every release target without CMake or NASM.
/// rustls marks it deprecated since 0.23.48 because it has no post-quantum key exchange – a server
/// that offers one still agrees on X25519 or P-256, and a timing check protects no secret.
#[allow(deprecated)]
pub(super) fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The configuration of the checks: built on first use, then shared.
pub(super) fn default_config() -> Result<Arc<ClientConfig>, String> {
    static CONFIG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            ClientConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()
                .map(|b| Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
                .map_err(|e| describe(&e))
        })
        .clone()
}

/// The name the certificate is checked against (and sent as SNI): a DNS name or an IP address.
/// `None` for a host that is neither.
pub(super) fn server_name(host: &str) -> Option<ServerName<'static>> {
    ServerName::try_from(host.to_string()).ok()
}

/// Runs the handshake to its end. The socket carries the time limit of the whole check.
pub(super) fn handshake(
    config: &Arc<ClientConfig>,
    name: ServerName<'static>,
    io: Limited,
) -> Result<Session, Failure> {
    let conn =
        ClientConnection::new(config.clone(), name).map_err(|e| Failure::Refused(describe(&e)))?;
    let mut session = StreamOwned::new(conn, io);
    while session.conn.is_handshaking() {
        session
            .conn
            .complete_io(&mut session.sock)
            .map_err(|e| failure_of(&e))?;
    }
    Ok(session)
}

/// What an I/O error in the handshake means.
fn failure_of(e: &io::Error) -> Failure {
    if is_timeout(e) {
        Failure::Timeout
    } else if let Some(d) = detail_of(e) {
        Failure::Refused(d)
    } else {
        // a reset or a close before the handshake was done: not a TLS server, or one that refused
        Failure::Refused(format!(
            "connection closed during the TLS handshake ({})",
            e.kind()
        ))
    }
}

pub(super) fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

/// The TLS error inside an I/O error of a [`Session`] (a rejected certificate, an alert of the
/// server, a message that is no TLS), as text; `None` for any other I/O error.
pub(super) fn detail_of(e: &io::Error) -> Option<String> {
    e.get_ref()?.downcast_ref::<rustls::Error>().map(describe)
}

/// One line of at most 160 characters, no control characters (it goes to the log and the CSV).
fn describe(e: &rustls::Error) -> String {
    e.to_string()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(160)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_is_a_dns_name_or_an_address() {
        assert!(matches!(
            server_name("example.org"),
            Some(ServerName::DnsName(_))
        ));
        assert!(matches!(
            server_name("192.0.2.1"),
            Some(ServerName::IpAddress(_))
        ));
        assert!(matches!(server_name("::1"), Some(ServerName::IpAddress(_))));
        assert!(server_name("not a name").is_none());
        assert!(server_name("").is_none());
    }

    #[test]
    fn the_default_configuration_builds_with_the_bundled_roots() {
        let c = default_config().unwrap();
        // the second call is the same configuration, not another one
        assert!(Arc::ptr_eq(&c, &default_config().unwrap()));
        assert!(!webpki_roots::TLS_SERVER_ROOTS.is_empty());
    }

    #[test]
    fn io_errors_are_told_apart() {
        assert_eq!(
            failure_of(&io::ErrorKind::TimedOut.into()),
            Failure::Timeout
        );
        assert_eq!(
            failure_of(&io::ErrorKind::WouldBlock.into()),
            Failure::Timeout
        );
        let reset = failure_of(&io::ErrorKind::ConnectionReset.into());
        assert!(
            matches!(&reset, Failure::Refused(d) if d.contains("closed during")),
            "{reset:?}"
        );
        let tls = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::General("bad\r\nthing".into()),
        );
        let Failure::Refused(d) = failure_of(&tls) else {
            panic!("a TLS error is a refusal")
        };
        assert!(
            d.contains("bad") && !d.contains('\n') && !d.contains('\r'),
            "{d:?}"
        );
        assert!(detail_of(&io::Error::other("plain")).is_none());
    }
}
