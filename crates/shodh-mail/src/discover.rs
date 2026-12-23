//! Finding a domain's mail servers without telling anyone the address.
//!
//! In order: the built-in list, the domain's own SRV records (RFC 6186), where its mail is
//! delivered (MX, which names the provider behind an own domain), and the domain's own
//! autoconfig file. Only the domain is ever sent, and only to the computer's DNS servers and
//! to the domain itself, over HTTPS. No directory of a third party is asked.

use std::time::Duration;

use hickory_resolver::proto::rr::RData;
use hickory_resolver::TokioResolver;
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

async fn fetch(url: &str) -> Option<String> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::limited(3))
        .timeout(Duration::from_secs(5))
        .user_agent("Mozilla/5.0")
        .build()
        .ok()?;
    let mut response = client.get(url).send().await.ok()?;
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
