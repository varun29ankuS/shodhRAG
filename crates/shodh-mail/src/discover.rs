//! Finding a domain's mail servers without telling anyone the address.
//!
//! In order: the built-in list, the domain's own SRV records (RFC 6186), where its mail is
//! delivered (MX, which names the provider behind an own domain), and the domain's own
//! autoconfig file. Only the domain is ever sent, and only to the computer's DNS servers and
//! to the domain itself, over HTTPS. No directory of a third party is asked.
//!
//! The domain is somebody's word (it can come from a message), and so is where its web server
//! redirects to: the lookup connects to public addresses only, never to this computer or the
//! network it is in. Servers the person types are not looked up, and may be anywhere.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use hickory_resolver::proto::rr::RData;
use hickory_resolver::TokioResolver;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, ClientBuilder, Url};
use serde::{Deserialize, Serialize};

use crate::address::valid_domain;
use crate::settings::{
    known_domain, known_mail_exchange, Known, Provider, Security, Server, Unsupported,
};

/// How long the whole search may take.
const LIMIT: Duration = Duration::from_secs(15);
/// How much of an autoconfig file is read.
const MAX_FILE: usize = 64 * 1024;

/// What was found for a domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Discovery {
    /// Its servers. The person confirms them before a password goes there.
    Found {
        /// The provider, when it is a known one.
        provider: Option<Provider>,
        /// Reading.
        imap: Server,
        /// Sending.
        smtp: Server,
        /// The user name is only the part before the `@`.
        #[serde(default)]
        short_user: bool,
    },
    /// A provider that cannot be connected with a password.
    Unsupported {
        /// Which.
        provider: Unsupported,
    },
    /// Nothing: the person fills the servers in.
    Unknown,
}

impl From<Known> for Discovery {
    fn from(known: Known) -> Self {
        match known {
            Known::Provider {
                provider,
                imap,
                smtp,
            } => Self::Found {
                provider: Some(provider),
                imap,
                smtp,
                short_user: false,
            },
            Known::Unsupported(provider) => Self::Unsupported { provider },
        }
    }
}

/// Find the servers of `domain`.
pub async fn discover(domain: &str) -> Discovery {
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if !valid_domain(&domain) {
        return Discovery::Unknown;
    }
    if let Some(known) = known_domain(&domain) {
        return known.into();
    }
    tokio::time::timeout(LIMIT, ask(&domain))
        .await
        .unwrap_or(Discovery::Unknown)
}

async fn ask(domain: &str) -> Discovery {
    if let Some(resolver) = resolver() {
        // Where the mail is delivered is asked first: it is the one thing that tells a
        // Microsoft 365 domain, whose SRV records would lead to a sign-in that must fail.
        let exchanges = mail_exchanges(&resolver, domain).await;
        if let Some(known) = known_mail_exchange(&exchanges) {
            return known.into();
        }
        let imaps = service(&resolver, "_imaps._tcp", domain).await;
        let submissions = service(&resolver, "_submissions._tcp", domain).await;
        let submission = match submissions {
            Some(server) => Some(server),
            None => service(&resolver, "_submission._tcp", domain).await,
        };
        if let Some(found) = from_services(imaps, submission) {
            return found;
        }
    }
    for url in [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
    ] {
        if let Some(found) = fetch(&url).await.and_then(|xml| from_autoconfig(&xml)) {
            return found;
        }
    }
    Discovery::Unknown
}

/// The computer's own DNS servers. When they cannot be read, DNS is skipped: no public one
/// takes their place.
fn resolver() -> Option<TokioResolver> {
    let mut builder = TokioResolver::builder_tokio().ok()?;
    let options = builder.options_mut();
    options.timeout = Duration::from_secs(3);
    options.attempts = 2;
    builder.build().ok()
}

async fn mail_exchanges(resolver: &TokioResolver, domain: &str) -> Vec<String> {
    let Ok(answer) = resolver.mx_lookup(format!("{domain}.")).await else {
        return Vec::new();
    };
    let mut found: Vec<(u16, String)> = answer
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::MX(mx) => Some((mx.preference, mx.exchange.to_ascii())),
            _ => None,
        })
        .collect();
    found.sort();
    found.into_iter().take(20).map(|(_, host)| host).collect()
}

async fn service(resolver: &TokioResolver, name: &str, domain: &str) -> Option<(String, u16)> {
    let answer = resolver
        .srv_lookup(format!("{name}.{domain}."))
        .await
        .ok()?;
    answer
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::SRV(srv) => Some((srv.priority, srv.target.to_ascii(), srv.port)),
            _ => None,
        })
        .min()
        .map(|(_, host, port)| (host.trim_end_matches('.').to_ascii_lowercase(), port))
}

fn from_services(imap: Option<(String, u16)>, smtp: Option<(String, u16)>) -> Option<Discovery> {
    // A target of "." means the service is not offered, and is no host name.
    let (imap_host, imap_port) = imap?;
    let (smtp_host, smtp_port) = smtp?;
    let imap = Server::tls(imap_host, imap_port);
    let smtp = if smtp_port == 465 {
        Server::tls(smtp_host, smtp_port)
    } else {
        Server::starttls(smtp_host, smtp_port)
    };
    imap.check().ok()?;
    smtp.check().ok()?;
    Some(Discovery::Found {
        provider: None,
        imap,
        smtp,
        short_user: false,
    })
}

/// Whether an address is out on the internet: not this computer, not the network it is in, and
/// not one of the ranges set aside for something else.
fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || a >= 240
                // Between a provider and its customers; benchmarks; protocol assignments.
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (b == 18 || b == 19))
                || (a == 192 && b == 0 && c == 0))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let inside = |high: u16, low: u16| {
                let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
                is_public(IpAddr::V4(Ipv4Addr::new(a, b, c, d)))
            };
            // An IPv4 address in IPv6 clothes is what it wraps: mapped, NAT64, 6to4.
            if v6.to_ipv4_mapped().is_some() || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return inside(s[6], s[7]);
            }
            if s[0] == 0x2002 {
                return inside(s[1], s[2]);
            }
            // The one block given out for the internet, without Teredo and the examples'.
            s[0] & 0xe000 == 0x2000 && !(s[0] == 0x2001 && (s[1] == 0 || s[1] == 0xdb8))
        }
    }
}

/// The computer's own name lookup, without the addresses that are not public.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = found.filter(|a| is_public(a.ip())).collect();
            if public.is_empty() {
                return Err("no public address".into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// Whether the lookup may ask this address: HTTPS, and a name. An address in numbers would
/// never pass the resolver.
fn may_ask(url: &Url) -> bool {
    url.scheme() == "https" && url.domain().is_some()
}

/// No proxy: one would be asked for the name, and connect to whatever it is.
fn web(resolver: Arc<dyn Resolve>) -> ClientBuilder {
    reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .dns_resolver(resolver)
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > 3 || !may_ask(attempt.url()) {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .timeout(Duration::from_secs(5))
        .user_agent("Mozilla/5.0")
}

async fn fetch(url: &str) -> Option<String> {
    read(web(Arc::new(PublicOnly)), url).await
}

async fn read(web: ClientBuilder, url: &str) -> Option<String> {
    let url = Url::parse(url).ok().filter(may_ask)?;
    let mut response = web.build().ok()?.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_FILE {
            return None;
        }
    }
    String::from_utf8(body).ok()
}

/// The servers in an autoconfig file (the format mail apps share): the first encrypted IMAP
/// and SMTP server that takes a password.
fn from_autoconfig(xml: &str) -> Option<Discovery> {
    let document = roxmltree::Document::parse(xml).ok()?;
    let mut short_user = false;
    let mut server = |tag: &str, kind: &str| -> Option<Server> {
        document
            .descendants()
            .filter(|n| n.has_tag_name(tag) && n.attribute("type") == Some(kind))
            .find_map(|node| {
                let text = |name: &str| {
                    node.children()
                        .find(|c| c.has_tag_name(name))
                        .and_then(|c| c.text())
                        .map(str::trim)
                };
                let security = match text("socketType")? {
                    "SSL" => Security::Tls,
                    "STARTTLS" => Security::StartTls,
                    _ => return None,
                };
                let passwords = node
                    .children()
                    .filter(|c| c.has_tag_name("authentication"))
                    .filter_map(|c| c.text())
                    .any(|a| matches!(a.trim(), "password-cleartext" | "plain"));
                if !passwords {
                    return None;
                }
                let server = Server {
                    host: text("hostname")?.to_ascii_lowercase(),
                    port: text("port")?.parse().ok()?,
                    security,
                };
                server.check().ok()?;
                if tag == "incomingServer" {
                    short_user = text("username") == Some("%EMAILLOCALPART%");
                }
                Some(server)
            })
    };
    let imap = server("incomingServer", "imap")?;
    let smtp = server("outgoingServer", "smtp")?;
    Some(Discovery::Found {
        provider: None,
        imap,
        smtp,
        short_user,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"<?xml version="1.0"?><clientConfig version="1.1"><emailProvider id="example.com">
        <incomingServer type="pop3"><hostname>pop.example.com</hostname><port>995</port><socketType>SSL</socketType><authentication>password-cleartext</authentication></incomingServer>
        <incomingServer type="imap"><hostname>plain.example.com</hostname><port>143</port><socketType>plain</socketType><authentication>password-cleartext</authentication></incomingServer>
        <incomingServer type="imap"><hostname>Mail.example.com</hostname><port>993</port><socketType>SSL</socketType><username>%EMAILLOCALPART%</username><authentication>password-cleartext</authentication></incomingServer>
        <outgoingServer type="smtp"><hostname>mail.example.com</hostname><port>587</port><socketType>STARTTLS</socketType><authentication>password-cleartext</authentication></outgoingServer>
        </emailProvider></clientConfig>"#;

    #[test]
    fn an_autoconfig_file_gives_its_encrypted_servers() {
        assert_eq!(
            from_autoconfig(FILE),
            Some(Discovery::Found {
                provider: None,
                imap: Server::tls("mail.example.com", 993),
                smtp: Server::starttls("mail.example.com", 587),
                short_user: true,
            })
        );
    }

    #[test]
    fn an_autoconfig_file_without_encryption_or_with_nonsense_gives_nothing() {
        assert_eq!(from_autoconfig(&FILE.replace("SSL", "plain")), None);
        assert_eq!(
            from_autoconfig(&FILE.replace("Mail.example.com", "evil.example/x")),
            None
        );
        assert_eq!(
            from_autoconfig(&FILE.replace("password-cleartext", "OAuth2")),
            None
        );
        assert_eq!(from_autoconfig("<html>not found</html>"), None);
        assert_eq!(from_autoconfig("not xml"), None);
    }

    #[test]
    fn service_records_need_both_servers() {
        let imap = Some(("imap.example.com".to_string(), 993));
        let found = from_services(imap.clone(), Some(("smtp.example.com".into(), 587)));
        assert!(
            matches!(found, Some(Discovery::Found { smtp, .. }) if smtp.security == Security::StartTls)
        );
        assert_eq!(from_services(imap.clone(), None), None);
        assert_eq!(from_services(Some((String::new(), 0)), imap), None);
    }

    #[test]
    fn only_addresses_of_the_internet_are_public() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "192.0.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "fec0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
            "::127.0.0.1",
            "64:ff9b::10.0.0.1",
            "2002:c0a8:101::1",
            "2001:db8::1",
            "2001:0:1::1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in [
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "198.20.0.1",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::8.8.8.8",
        ] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }

    /// `public.test` is the test's own server; every other name goes the real way.
    struct WithTestServer;

    impl Resolve for WithTestServer {
        fn resolve(&self, name: Name) -> Resolving {
            if name.as_str() != "public.test" {
                return PublicOnly.resolve(name);
            }
            let here = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
            Box::pin(async move { Ok(Box::new(std::iter::once(here)) as Addrs) })
        }
    }

    /// Serves HTTPS on `listener`: a path `/to/<url>` redirects there, any other says "found".
    async fn serve(listener: tokio::net::TcpListener) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_rustls::rustls::{self, pki_types::PrivateKeyDer, ServerConfig};
        let made = rcgen::generate_simple_self_signed(vec!["public.test".to_string()]).unwrap();
        let key = PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let Ok(mut tls) = acceptor.accept(stream).await else {
                continue;
            };
            let mut request = vec![0; 4096];
            let n = tls.read(&mut request).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..n]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default();
            let answer = match path.strip_prefix("/to/") {
                Some(target) => format!(
                    "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
                None => "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfound"
                    .to_string(),
            };
            let _ = tls.write_all(answer.as_bytes()).await;
            let _ = tls.shutdown().await;
        }
    }

    #[tokio::test]
    async fn the_lookup_never_connects_to_this_computer_or_its_network() {
        let listen = || tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
        let server = listen().await.unwrap();
        let at = server.local_addr().unwrap().port();
        tokio::spawn(serve(server));
        // What must not be reached: a service of this computer.
        let inside = listen().await.unwrap();
        let port = inside.local_addr().unwrap().port();
        // The certificate is not what is tested here.
        let ask = |url: String| async move {
            let web = web(Arc::new(WithTestServer)).danger_accept_invalid_certs(true);
            read(web, &url).await
        };
        let public = format!("https://public.test:{at}");
        assert_eq!(ask(format!("{public}/")).await.as_deref(), Some("found"));
        assert_eq!(
            ask(format!("{public}/to/{public}/there")).await.as_deref(),
            Some("found"),
            "a redirect to a public place is followed"
        );
        for target in [
            format!("https://127.0.0.1:{port}/"),
            format!("https://localhost:{port}/"),
            format!("https://[::1]:{port}/"),
            format!("https://[::ffff:127.0.0.1]:{port}/"),
            format!("https://2130706433:{port}/"),
            format!("http://public.test:{port}/"),
        ] {
            assert_eq!(ask(target.clone()).await, None, "{target}");
            assert_eq!(ask(format!("{public}/to/{target}")).await, None, "{target}");
        }
        let reached = tokio::time::timeout(Duration::from_millis(200), inside.accept()).await;
        assert!(reached.is_err(), "the lookup connected to this computer");
    }

    #[tokio::test]
    async fn known_domains_are_answered_without_a_lookup() {
        assert!(matches!(
            discover("GMAIL.com").await,
            Discovery::Found {
                provider: Some(Provider::Google),
                ..
            }
        ));
        assert_eq!(
            discover("hotmail.com").await,
            Discovery::Unsupported {
                provider: Unsupported::Microsoft
            }
        );
        assert_eq!(discover("not a domain").await, Discovery::Unknown);
    }
}
