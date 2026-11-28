use anyhow::{Result, bail};

const SYSTEM_LEAVES: &[&str] = &[
    "inbox",
    "posteingang",
    "sent",
    "sent mail",
    "sent messages",
    "sent items",
    "gesendet",
    "gesendete",
    "gesendete elemente",
    "drafts",
    "draft",
    "entwürfe",
    "entwuerfe",
    "trash",
    "bin",
    "deleted",
    "deleted messages",
    "deleted items",
    "papierkorb",
    "gelöscht",
    "geloescht",
    "spam",
    "junk",
    "junk-e-mail",
    "junk email",
    "bulk mail",
    "all mail",
];

pub fn is_system_folder(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains(['\r', '\n']) {
        return true;
    }
    let lower = trimmed.to_lowercase();
    if lower == "[gmail]" || lower.starts_with("[gmail]/") {
        return true;
    }
    let leaf = lower.rsplit('/').next().unwrap_or(&lower).trim();
    SYSTEM_LEAVES.contains(&leaf)
}

pub fn same_mailbox(folder: &str, source: &str) -> bool {
    folder.trim().eq_ignore_ascii_case(source.trim())
}

pub fn reject_target(folder: &str, source_mailbox: &str) -> Result<()> {
    if is_system_folder(folder) {
        bail!("„{folder}“ ist ein Systemordner und kein Sortierziel");
    }
    if same_mailbox(folder, source_mailbox) {
        bail!("„{folder}“ ist der Quellordner und kein Sortierziel");
    }
    Ok(())
}

pub fn canonical_existing<'a>(existing: &'a [String], wanted: &str) -> Option<&'a str> {
    existing
        .iter()
        .find(|name| {
            name.eq_ignore_ascii_case(wanted) || name.to_lowercase() == wanted.to_lowercase()
        })
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_gmail_system_and_allows_user_labels() {
        assert!(is_system_folder("[Gmail]/Spam"));
        assert!(is_system_folder("[gmail]/Trash"));
        assert!(is_system_folder("INBOX"));
        assert!(is_system_folder("Papierkorb"));
        assert!(is_system_folder("Gesendete Elemente"));
        assert!(!is_system_folder("Rechnungen"));
        assert!(!is_system_folder("Wichtig"));
    }

    #[test]
    fn source_mailbox_is_not_a_target() {
        assert!(reject_target("INBOX", "INBOX").is_err());
        assert!(reject_target("inbox", "INBOX").is_err());
        assert!(reject_target("Rechnungen", "INBOX").is_ok());
    }
}
