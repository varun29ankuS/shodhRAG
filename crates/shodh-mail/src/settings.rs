//! A mailbox's servers and how to sign in, and the providers known without asking anyone.

use serde::{Deserialize, Serialize};

use crate::address::valid_domain;
use crate::MailError;

/// How the connection is encrypted. There is no third choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// TLS from the first byte (993, 465).
    Tls,
    /// STARTTLS, required (143, 587).
    StartTls,
}

/// One server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// Its host name.
    pub host: String,
    /// Its port.
    pub port: u16,
    /// How the connection is encrypted.
    pub security: Security,
}

impl Server {
    /// TLS from the first byte.
    pub fn tls(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            security: Security::Tls,
        }
    }

    /// STARTTLS, required.
    pub fn starttls(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            security: Security::StartTls,
        }
    }

    /// Refuses anything that is not a host name and a port.
    pub fn check(&self) -> Result<(), MailError> {
        if valid_domain(&self.host) && self.port != 0 {
            Ok(())
        } else {
            Err(MailError::Invalid(
                "Enter the server's name, like imap.example.com, and its port.".into(),
            ))
        }
    }
}

/// Where a mailbox is and who signs in. Holds no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// The person's address, which mail is sent from.
    pub address: String,
    /// The name the servers know the person by: usually the address.
    pub user: String,
    /// Reading.
    pub imap: Server,
    /// Sending.
    pub smtp: Server,
}

impl Settings {
    /// Refuses unusable settings.
    pub fn check(&self) -> Result<(), MailError> {
        crate::address::check_address(&self.address)?;
        if self.user.is_empty() || self.user.len() > 254 || self.user.chars().any(char::is_control)
        {
            return Err(MailError::Invalid("Enter the user name.".into()));
        }
        self.imap.check()?;
        self.smtp.check()
    }
}

/// What proves to the servers who the person is. One type, so that another way of signing in
/// (an OAuth token, for "Sign in with Google") is another variant here and in the two places
/// that use it, [`crate::imap`] and [`crate::smtp`].
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    /// A password or app password.
    Password(String),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Password(_) => f.write_str("Password([REDACTED])"),
        }
    }
}

impl Credential {
    /// A password as typed. Google shows app passwords in groups of four letters; the spaces
    /// are not part of them.
    pub fn password(typed: &str, provider: Option<Provider>) -> Result<Self, MailError> {
        let typed = typed.trim_matches(['\r', '\n']);
        let password = if provider == Some(Provider::Google) && looks_like_app_password(typed) {
            typed.chars().filter(|c| !c.is_whitespace()).collect()
        } else {
            typed.to_string()
        };
        if password.is_empty() || password.len() > 1024 || password.chars().any(char::is_control) {
            return Err(MailError::Invalid("Enter the password.".into()));
        }
        Ok(Self::Password(password))
    }
}

/// Whether `typed` has the shape of a Google app password: sixteen letters, spaces aside.
pub fn looks_like_app_password(typed: &str) -> bool {
    let letters: Vec<char> = typed.chars().filter(|c| !c.is_whitespace()).collect();
    letters.len() == 16 && letters.iter().all(char::is_ascii_lowercase)
}

/// A provider whose servers are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// Gmail and Google Workspace.
    Google,
    /// Yahoo Mail.
    Yahoo,
    /// AOL Mail.
    Aol,
    /// iCloud Mail.
    Icloud,
    /// Zoho Mail.
    Zoho,
    /// Fastmail.
    Fastmail,
    /// Hostinger Email.
    Hostinger,
    /// Titan Email.
    Titan,
    /// GoDaddy's own mail.
    Godaddy,
    /// Namecheap Private Email.
    Namecheap,
    /// GMX.
    Gmx,
    /// WEB.DE.
    Webde,
}

/// A provider that cannot be connected with a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Unsupported {
    /// Outlook.com, Hotmail, Live and Microsoft 365: Microsoft's own sign-in only.
    Microsoft,
    /// Proton Mail: no servers reachable from outside its own apps.
    Proton,
}

impl Provider {
    /// The name people know it by.
    pub fn name(self) -> &'static str {
        match self {
            Self::Google => "Gmail",
            Self::Yahoo => "Yahoo Mail",
            Self::Aol => "AOL Mail",
            Self::Icloud => "iCloud Mail",
            Self::Zoho => "Zoho Mail",
            Self::Fastmail => "Fastmail",
            Self::Hostinger => "Hostinger",
            Self::Titan => "Titan",
            Self::Godaddy => "GoDaddy",
            Self::Namecheap => "Namecheap",
            Self::Gmx => "GMX",
            Self::Webde => "WEB.DE",
        }
    }

    /// Where the person makes an app password, when the provider wants one.
    pub fn app_password_page(self) -> Option<&'static str> {
        match self {
            Self::Google => Some("https://myaccount.google.com/apppasswords"),
            Self::Yahoo => Some("https://login.yahoo.com/account/security"),
            Self::Aol => Some("https://login.aol.com/account/security"),
            Self::Icloud => Some("https://account.apple.com/account/manage"),
            Self::Fastmail => Some("https://app.fastmail.com/settings/security/tokens"),
            _ => None,
        }
    }

    /// Whether sending through its server puts a copy in Sent by itself. Where it is not
    /// certain, the client looks before adding one.
    pub fn keeps_sent_copy(self) -> bool {
        matches!(self, Self::Google)
    }

    /// Its reading and sending servers. `region` is the ending of the domain that named the
    /// provider (Zoho keeps each region's mail apart), `own_domain` whether the address is on
    /// the person's own domain.
    fn servers(self, region: &str, own_domain: bool) -> (Server, Server) {
        match self {
            Self::Google => (
                Server::tls("imap.gmail.com", 993),
                Server::tls("smtp.gmail.com", 465),
            ),
            Self::Yahoo => (
                Server::tls("imap.mail.yahoo.com", 993),
                Server::tls("smtp.mail.yahoo.com", 465),
            ),
            Self::Aol => (
                Server::tls("imap.aol.com", 993),
                Server::tls("smtp.aol.com", 465),
            ),
            Self::Icloud => (
                Server::tls("imap.mail.me.com", 993),
                Server::starttls("smtp.mail.me.com", 587),
            ),
            Self::Zoho => {
                let kind = if own_domain { "pro" } else { "" };
                (
                    Server::tls(format!("imap{kind}.zoho.{region}"), 993),
                    Server::tls(format!("smtp{kind}.zoho.{region}"), 465),
                )
            }
            Self::Fastmail => (
                Server::tls("imap.fastmail.com", 993),
                Server::tls("smtp.fastmail.com", 465),
            ),
            Self::Hostinger => (
                Server::tls("imap.hostinger.com", 993),
                Server::tls("smtp.hostinger.com", 465),
            ),
            Self::Titan => (
                Server::tls("imap.titan.email", 993),
                Server::tls("smtp.titan.email", 465),
            ),
            Self::Godaddy => (
                Server::tls("imap.secureserver.net", 993),
                Server::tls("smtpout.secureserver.net", 465),
            ),
            Self::Namecheap => (
                Server::tls("mail.privateemail.com", 993),
                Server::tls("mail.privateemail.com", 465),
            ),
            Self::Gmx => (
                Server::tls(format!("imap.gmx.{region}"), 993),
                Server::starttls(format!("mail.gmx.{region}"), 587),
            ),
            Self::Webde => (
                Server::tls("imap.web.de", 993),
                Server::starttls("smtp.web.de", 587),
            ),
        }
    }
}

/// What a domain turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Known {
    /// A provider in the list, with its servers.
    Provider {
        /// Which.
        provider: Provider,
        /// Reading.
        imap: Server,
        /// Sending.
        smtp: Server,
    },
    /// A provider that needs a sign-in Shodh does not have.
    Unsupported(Unsupported),
}

impl Known {
    fn of(provider: Provider, region: &str, own_domain: bool) -> Self {
        let (imap, smtp) = provider.servers(region, own_domain);
        Self::Provider {
            provider,
            imap,
            smtp,
        }
    }
}

/// Whether `domain` is `suffix` or under it.
fn under(domain: &str, suffix: &str) -> bool {
    domain == suffix
        || domain
            .strip_suffix(suffix)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// The provider of an address's domain, from the built-in list. Asks nobody.
pub fn known_domain(domain: &str) -> Option<Known> {
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    let first = domain.split('.').next().unwrap_or_default();
    let ending = domain.split_once('.').map(|(_, e)| e).unwrap_or_default();
    // Names a provider uses in many countries (hotmail.co.uk, yahoo.co.in): the ending has to
    // look like one, so that yahoo.example.com is not Yahoo.
    let country = ending == "com"
        || ending.len() == 2
        || ending
            .split_once('.')
            .is_some_and(|(a, b)| matches!(a, "co" | "com" | "ne") && b.len() == 2);
    let known = match (first, domain.as_str()) {
        (_, "gmail.com" | "googlemail.com") => Known::of(Provider::Google, "com", false),
        ("outlook" | "hotmail" | "live", _) if country => {
            Known::Unsupported(Unsupported::Microsoft)
        }
        (_, "msn.com" | "windowslive.com" | "passport.com") => {
            Known::Unsupported(Unsupported::Microsoft)
        }
        (_, d) if under(d, "onmicrosoft.com") => Known::Unsupported(Unsupported::Microsoft),
        (_, "proton.me" | "protonmail.com" | "protonmail.ch" | "pm.me") => {
            Known::Unsupported(Unsupported::Proton)
        }
        ("yahoo", _) if country => Known::of(Provider::Yahoo, "com", false),
        (_, "ymail.com" | "rocketmail.com") => Known::of(Provider::Yahoo, "com", false),
        (_, "aol.com" | "aim.com") => Known::of(Provider::Aol, "com", false),
        (_, "icloud.com" | "me.com" | "mac.com") => Known::of(Provider::Icloud, "com", false),
        (_, "zoho.com" | "zohomail.com") => Known::of(Provider::Zoho, "com", false),
        (_, "zoho.in" | "zohomail.in") => Known::of(Provider::Zoho, "in", false),
        (_, "zoho.eu" | "zohomail.eu") => Known::of(Provider::Zoho, "eu", false),
        (_, "fastmail.com" | "fastmail.fm") => Known::of(Provider::Fastmail, "com", false),
        (_, "gmx.com" | "gmx.us") => Known::of(Provider::Gmx, "com", false),
        (_, "gmx.net" | "gmx.de" | "gmx.at" | "gmx.ch") => Known::of(Provider::Gmx, "net", false),
        (_, "web.de") => Known::of(Provider::Webde, "de", false),
        _ => return None,
    };
    Some(known)
}

/// The provider behind the person's own domain, from where the domain's mail is delivered
/// (its MX records, best first).
pub fn known_mail_exchange(hosts: &[String]) -> Option<Known> {
    hosts.iter().find_map(|host| {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let on = |suffix: &str| under(&host, suffix);
        if on("google.com") || on("googlemail.com") {
            return Some(Known::of(Provider::Google, "com", true));
        }
        if on("outlook.com") || on("mx.microsoft") || on("hotmail.com") {
            return Some(Known::Unsupported(Unsupported::Microsoft));
        }
        if on("protonmail.ch") || on("proton.me") {
            return Some(Known::Unsupported(Unsupported::Proton));
        }
        for region in ["com", "in", "eu", "jp", "sa", "com.au", "com.cn"] {
            if on(&format!("zoho.{region}")) {
                return Some(Known::of(Provider::Zoho, region, true));
            }
        }
        let provider = [
            ("yahoodns.net", Provider::Yahoo),
            ("icloud.com", Provider::Icloud),
            ("messagingengine.com", Provider::Fastmail),
            ("hostinger.com", Provider::Hostinger),
            ("titan.email", Provider::Titan),
            ("secureserver.net", Provider::Godaddy),
            ("privateemail.com", Provider::Namecheap),
        ]
        .into_iter()
        .find(|(suffix, _)| on(suffix))?
        .1;
        Some(Known::of(provider, "com", true))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(known: Option<Known>) -> Option<(Provider, String)> {
        match known {
            Some(Known::Provider { provider, imap, .. }) => Some((provider, imap.host)),
            _ => None,
        }
    }

    #[test]
    fn common_domains_are_known_without_asking() {
        for (domain, want, host) in [
            ("gmail.com", Provider::Google, "imap.gmail.com"),
            ("GoogleMail.com", Provider::Google, "imap.gmail.com"),
            ("yahoo.co.in", Provider::Yahoo, "imap.mail.yahoo.com"),
            ("icloud.com", Provider::Icloud, "imap.mail.me.com"),
            ("zohomail.in", Provider::Zoho, "imap.zoho.in"),
        ] {
            assert_eq!(
                provider(known_domain(domain)),
                Some((want, host.into())),
                "{domain}"
            );
        }
        for domain in [
            "example.com",
            "gmail.com.example.net",
            "yahoo.example.com",
            "notgmail.com",
        ] {
            assert_eq!(known_domain(domain), None, "{domain}");
        }
    }

    #[test]
    fn microsoft_addresses_are_recognised_on_their_domains_and_by_where_mail_is_delivered() {
        let microsoft = Some(Known::Unsupported(Unsupported::Microsoft));
        for domain in [
            "outlook.com",
            "hotmail.com",
            "hotmail.co.uk",
            "live.in",
            "outlook.in",
            "msn.com",
            "firm.onmicrosoft.com",
        ] {
            assert_eq!(known_domain(domain), microsoft, "{domain}");
        }
        for host in [
            "example-com.mail.protection.outlook.com.",
            "example-com.a-v1.mx.microsoft",
        ] {
            assert_eq!(known_mail_exchange(&[host.into()]), microsoft, "{host}");
        }
        assert_eq!(known_mail_exchange(&["mail.notoutlook.com".into()]), None);
    }

    #[test]
    fn an_own_domain_is_known_by_where_its_mail_is_delivered() {
        for (host, want, server) in [
            ("aspmx.l.google.com.", Provider::Google, "imap.gmail.com"),
            ("smtp.google.com", Provider::Google, "imap.gmail.com"),
            ("mx.zoho.in", Provider::Zoho, "imappro.zoho.in"),
            (
                "mx1.hostinger.com",
                Provider::Hostinger,
                "imap.hostinger.com",
            ),
        ] {
            assert_eq!(
                provider(known_mail_exchange(&[host.into()])),
                Some((want, server.into())),
                "{host}"
            );
        }
        assert_eq!(known_mail_exchange(&["mx.evilgoogle.com".into()]), None);
    }

    #[test]
    fn a_password_never_shows_in_debug_and_app_password_spaces_are_dropped() {
        let secret = Credential::password("abcd efgh ijkl mnop", Some(Provider::Google)).unwrap();
        assert_eq!(secret, Credential::Password("abcdefghijklmnop".into()));
        assert_eq!(format!("{secret:?}"), "Password([REDACTED])");
        // Another provider's password may have spaces.
        assert_eq!(
            Credential::password("four word pass phrase", None).unwrap(),
            Credential::Password("four word pass phrase".into())
        );
        assert!(Credential::password("a\r\nA2 DELETE INBOX", None).is_err());
        assert!(Credential::password("", None).is_err());
    }

    #[test]
    fn every_known_server_is_a_usable_one() {
        for domain in [
            "gmail.com",
            "yahoo.com",
            "aol.com",
            "icloud.com",
            "zoho.com",
            "fastmail.com",
            "gmx.com",
            "gmx.de",
            "web.de",
        ] {
            let Some(Known::Provider { imap, smtp, .. }) = known_domain(domain) else {
                panic!("{domain} is not known");
            };
            imap.check().unwrap();
            smtp.check().unwrap();
        }
        assert!(Server::tls("imap.example.com/x", 993).check().is_err());
        assert!(Server::tls("imap.example.com", 0).check().is_err());
        assert!(Server::tls("localhost", 993).check().is_err());
    }
}
