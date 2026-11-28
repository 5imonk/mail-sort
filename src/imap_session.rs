use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use imap::types::NameAttribute;
use imap::{Client, Session};
use native_tls::{TlsConnector, TlsStream};

use crate::config::ImapConfig;
use crate::mailmsg::fetch_byte_limit;
use crate::utf7;

enum Transport {
    Tls(Session<TlsStream<TcpStream>>),
    Plain(Session<TcpStream>),
}

pub struct ImapSession {
    inner: Transport,
    utf8: bool,
}

impl ImapSession {
    pub fn connect(config: &ImapConfig) -> Result<Self> {
        let password = std::env::var("MAIL_PASSWORD").context("MAIL_PASSWORD ist nicht gesetzt")?;
        if password.is_empty() {
            bail!("MAIL_PASSWORD ist leer");
        }
        let mut session = if config.tls {
            connect_tls(config, &password)?
        } else {
            connect_plain(config, &password)?
        };
        let utf8 = enable_utf8(&mut session)?;
        Ok(Self {
            inner: session,
            utf8,
        })
    }

    pub fn list_selectable(&mut self) -> Result<Vec<String>> {
        let listed = match &mut self.inner {
            Transport::Tls(session) => session.list(Some(""), Some("*")),
            Transport::Plain(session) => session.list(Some(""), Some("*")),
        }
        .map_err(|err| anyhow!("IMAP LIST fehlgeschlagen: {err}"))?;
        let mut names = Vec::new();
        for name in listed.iter() {
            let noselect = name
                .attributes()
                .iter()
                .any(|attribute| matches!(attribute, NameAttribute::NoSelect));
            if noselect {
                continue;
            }
            names.push(utf7::decode(name.name()));
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    pub fn open_mailbox(&mut self, mailbox: &str, writable: bool) -> Result<u32> {
        let encoded = self.encode_mailbox(mailbox);
        let opened = if writable {
            match &mut self.inner {
                Transport::Tls(session) => session.select(&encoded),
                Transport::Plain(session) => session.select(&encoded),
            }
        } else {
            match &mut self.inner {
                Transport::Tls(session) => session.examine(&encoded),
                Transport::Plain(session) => session.examine(&encoded),
            }
        }
        .map_err(|err| anyhow!("Ordner {mailbox} konnte nicht geöffnet werden: {err}"))?;
        opened
            .uid_validity
            .ok_or_else(|| anyhow!("Server liefert keine UIDVALIDITY für {mailbox}"))
    }

    pub fn uids(&mut self) -> Result<Vec<u32>> {
        let mut uids = match &mut self.inner {
            Transport::Tls(session) => session.uid_search("ALL"),
            Transport::Plain(session) => session.uid_search("ALL"),
        }
        .map_err(|err| anyhow!("IMAP UID SEARCH fehlgeschlagen: {err}"))?;
        let mut list: Vec<u32> = uids.drain().collect();
        list.sort_unstable();
        Ok(list)
    }

    pub fn fetch_raw(&mut self, uids: &[u32], excerpt_chars: usize) -> Result<Vec<(u32, Vec<u8>)>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let limit = fetch_byte_limit(excerpt_chars);
        let query = format!("(UID BODY.PEEK[]<0.{limit}>)");
        let mut out = Vec::with_capacity(uids.len());
        for chunk in uids.chunks(25) {
            let set = chunk
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let fetches = match &mut self.inner {
                Transport::Tls(session) => session.uid_fetch(&set, &query),
                Transport::Plain(session) => session.uid_fetch(&set, &query),
            }
            .map_err(|err| anyhow!("IMAP UID FETCH fehlgeschlagen: {err}"))?;
            for fetch in fetches.iter() {
                let Some(uid) = fetch.uid else { continue };
                let bytes = fetch.body().unwrap_or(b"").to_vec();
                out.push((uid, bytes));
            }
        }
        Ok(out)
    }

    pub fn create_mailbox(&mut self, mailbox: &str) -> Result<()> {
        let encoded = self.encode_mailbox(mailbox);
        match &mut self.inner {
            Transport::Tls(session) => session.create(&encoded),
            Transport::Plain(session) => session.create(&encoded),
        }
        .map_err(|err| anyhow!("Ordner {mailbox} konnte nicht angelegt werden: {err}"))?;
        Ok(())
    }

    pub fn move_uid(&mut self, uid: u32, mailbox: &str) -> Result<()> {
        let encoded = self.encode_mailbox(mailbox);
        match &mut self.inner {
            Transport::Tls(session) => session.uid_mv(uid.to_string(), &encoded),
            Transport::Plain(session) => session.uid_mv(uid.to_string(), &encoded),
        }
        .map_err(|err| anyhow!("UID {uid} konnte nicht nach {mailbox} verschoben werden: {err}"))?;
        Ok(())
    }

    fn encode_mailbox(&self, mailbox: &str) -> String {
        if self.utf8 {
            mailbox.to_string()
        } else {
            utf7::encode(mailbox)
        }
    }
}

impl Drop for ImapSession {
    fn drop(&mut self) {
        let _ = match &mut self.inner {
            Transport::Tls(session) => session.logout(),
            Transport::Plain(session) => session.logout(),
        };
    }
}

fn enable_utf8(session: &mut Transport) -> Result<bool> {
    let caps = match session {
        Transport::Tls(session) => session.capabilities(),
        Transport::Plain(session) => session.capabilities(),
    }
    .map_err(|err| anyhow!("IMAP CAPABILITY fehlgeschlagen: {err}"))?;
    let supported = caps.has_str("UTF8=ACCEPT");
    drop(caps);
    if !supported {
        return Ok(false);
    }
    let enabled = match session {
        Transport::Tls(session) => session.run_command_and_check_ok("ENABLE UTF8=ACCEPT"),
        Transport::Plain(session) => session.run_command_and_check_ok("ENABLE UTF8=ACCEPT"),
    };
    Ok(enabled.is_ok())
}

fn connect_tls(config: &ImapConfig, password: &str) -> Result<Transport> {
    let tls = TlsConnector::builder()
        .build()
        .context("TLS-Verbindung konnte nicht vorbereitet werden")?;
    let timeout = Duration::from_secs(30);
    let mut last_error = None;
    for addr in (config.host.as_str(), config.port)
        .to_socket_addrs()
        .with_context(|| format!("Host {} konnte nicht aufgelöst werden", config.host))?
    {
        let tcp = match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => stream,
            Err(err) => {
                last_error = Some(err.to_string());
                continue;
            }
        };
        tcp.set_read_timeout(Some(Duration::from_secs(60)))?;
        tcp.set_write_timeout(Some(Duration::from_secs(30)))?;
        let tls_stream = match tls.connect(&config.host, tcp) {
            Ok(stream) => stream,
            Err(err) => {
                last_error = Some(err.to_string());
                continue;
            }
        };
        let mut client = Client::new(tls_stream);
        client.read_greeting().context("IMAP-Begrüßung fehlte")?;
        let session = client
            .login(&config.user, password)
            .map_err(|(err, _)| anyhow!("IMAP-Anmeldung fehlgeschlagen: {err}"))?;
        return Ok(Transport::Tls(session));
    }
    bail!(
        "IMAP {}:{} nicht erreichbar{}",
        config.host,
        config.port,
        last_error.map(|err| format!(": {err}")).unwrap_or_default()
    )
}

fn connect_plain(config: &ImapConfig, password: &str) -> Result<Transport> {
    let timeout = Duration::from_secs(30);
    let mut last_error = None;
    for addr in (config.host.as_str(), config.port)
        .to_socket_addrs()
        .with_context(|| format!("Host {} konnte nicht aufgelöst werden", config.host))?
    {
        let tcp = match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => stream,
            Err(err) => {
                last_error = Some(err.to_string());
                continue;
            }
        };
        tcp.set_read_timeout(Some(Duration::from_secs(60)))?;
        tcp.set_write_timeout(Some(Duration::from_secs(30)))?;
        let mut client = Client::new(tcp);
        if let Err(err) = client.read_greeting() {
            last_error = Some(err.to_string());
            continue;
        }
        let session = client
            .login(&config.user, password)
            .map_err(|(err, _)| anyhow!("IMAP-Anmeldung fehlgeschlagen: {err}"))?;
        return Ok(Transport::Plain(session));
    }
    bail!(
        "IMAP {}:{} nicht erreichbar{}",
        config.host,
        config.port,
        last_error.map(|err| format!(": {err}")).unwrap_or_default()
    )
}
