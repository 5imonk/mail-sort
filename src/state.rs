use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{AppConfig, Category, Rule};
use crate::decide::Verdict;

pub const ACTION_WOULD_MOVE: &str = "would-move";
pub const ACTION_MOVED: &str = "moved";
pub const ACTION_LEFT: &str = "left";
pub const ACTION_ERROR: &str = "error";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct State {
    pub account: String,
    pub mailbox: String,
    pub uid_validity: u32,
    pub inputs_hash: String,
    #[serde(default)]
    pub decisions: BTreeMap<u32, StoredDecision>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredDecision {
    pub stage: String,
    pub rule_id: Option<String>,
    pub category: String,
    pub confidence: f64,
    pub reason: String,
    pub action: String,
    pub folder: Option<String>,
    pub from: String,
    pub subject: String,
}

#[derive(Debug, Serialize)]
pub struct LogLine<'a> {
    pub uid: u32,
    pub from: &'a str,
    pub subject: &'a str,
    pub stage: &'a str,
    pub rule_id: Option<&'a str>,
    pub category: &'a str,
    pub confidence: f64,
    pub reason: &'a str,
    pub action: &'a str,
    pub folder: Option<&'a str>,
}

impl State {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("Zustand {} konnte nicht gelesen werden", path.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("Zustand {} ist ungültig", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?).with_context(|| {
            format!("Zustand {} konnte nicht geschrieben werden", tmp.display())
        })?;
        fs::rename(&tmp, path)
            .with_context(|| format!("Zustand {} konnte nicht ersetzt werden", path.display()))?;
        Ok(())
    }

    pub fn prepare(&mut self, account: &str, mailbox: &str, uid_validity: u32, inputs_hash: &str) {
        let same_box = self.account == account && self.mailbox == mailbox;
        if !same_box || self.uid_validity != uid_validity {
            self.decisions.clear();
        } else if self.inputs_hash != inputs_hash {
            self.decisions
                .retain(|_, decision| decision.action == ACTION_MOVED);
        }
        self.account = account.to_string();
        self.mailbox = mailbox.to_string();
        self.uid_validity = uid_validity;
        self.inputs_hash = inputs_hash.to_string();
    }
}

pub fn inputs_hash(
    config: &AppConfig,
    categories: &[Category],
    rules: &[Rule],
    prompt: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(config.ollama.model.as_bytes());
    hasher.update([0xff]);
    hasher.update(config.sort.threshold.to_le_bytes());
    hasher.update([u8::from(config.sort.rules_only)]);
    hasher.update([u8::from(config.sort.unread_only)]);
    let below = match config.sort.below_threshold {
        crate::config::BelowThreshold::Leave => 0u8,
        crate::config::BelowThreshold::Unsicher => 1u8,
    };
    hasher.update([below]);
    hasher.update((config.ollama.excerpt_chars as u64).to_le_bytes());
    let categories_bytes = serde_json::to_vec(categories).unwrap_or_default();
    let rules_bytes = serde_json::to_vec(rules).unwrap_or_default();
    hasher.update(&categories_bytes);
    hasher.update([0xff]);
    hasher.update(&rules_bytes);
    hasher.update([0xff]);
    hasher.update(prompt.as_bytes());
    hex_encode(&hasher.finalize())
}

pub fn action_name(verdict: &Verdict, apply: bool) -> &'static str {
    if verdict.should_move {
        if apply {
            ACTION_MOVED
        } else {
            ACTION_WOULD_MOVE
        }
    } else {
        ACTION_LEFT
    }
}

pub fn store_verdict(verdict: &Verdict, from: &str, subject: &str, apply: bool) -> StoredDecision {
    StoredDecision {
        stage: verdict.stage.to_string(),
        rule_id: verdict.rule_id.clone(),
        category: verdict.category.clone(),
        confidence: verdict.confidence,
        reason: verdict.reason.clone(),
        action: action_name(verdict, apply).to_string(),
        folder: verdict.folder.clone(),
        from: from.to_string(),
        subject: subject.to_string(),
    }
}

pub fn append_log(path: &Path, line: &LogLine<'_>) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("Protokoll {} konnte nicht geöffnet werden", path.display()))?;
    serde_json::to_writer(&mut file, line)?;
    file.write_all(b"\n")?;
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BelowThreshold, ImapConfig, OllamaConfig, SortConfig};

    fn config() -> AppConfig {
        AppConfig {
            imap: ImapConfig {
                host: "imap.example".into(),
                port: 993,
                user: "a@b.de".into(),
                mailbox: "INBOX".into(),
                tls: true,
            },
            ollama: OllamaConfig {
                url: "http://localhost:11434".into(),
                model: "qwen2.5:14b".into(),
                num_ctx: 8192,
                temperature: 0.0,
                timeout_secs: 30,
                keep_alive: "30m".into(),
                num_predict: 64,
                excerpt_chars: 100,
            },
            sort: SortConfig {
                threshold: 0.8,
                rules_only: false,
                below_threshold: BelowThreshold::Leave,
                suggest_sample: 20,
                max_per_run: 10,
                unread_only: false,
            },
            state_path: "state.json".into(),
            log_path: "decisions.jsonl".into(),
        }
    }

    #[test]
    fn hash_change_drops_unmoved_decisions() {
        let mut state = State::default();
        state.prepare("a@imap", "INBOX", 5, "hash-a");
        state.decisions.insert(
            1,
            StoredDecision {
                stage: "rule".into(),
                rule_id: Some("x".into()),
                category: "rechnung".into(),
                confidence: 1.0,
                reason: "Regel x".into(),
                action: ACTION_WOULD_MOVE.into(),
                folder: Some("Rechnungen".into()),
                from: "a@b.de".into(),
                subject: "Rechnung".into(),
            },
        );
        state.decisions.insert(
            2,
            StoredDecision {
                stage: "rule".into(),
                rule_id: None,
                category: String::new(),
                confidence: 1.0,
                reason: "weg".into(),
                action: ACTION_MOVED.into(),
                folder: Some("Newsletter".into()),
                from: String::new(),
                subject: String::new(),
            },
        );
        state.prepare("a@imap", "INBOX", 5, "hash-b");
        assert!(!state.decisions.contains_key(&1));
        assert_eq!(state.decisions[&2].action, ACTION_MOVED);

        state.prepare("a@imap", "INBOX", 9, "hash-b");
        assert!(state.decisions.is_empty());
    }

    #[test]
    fn hash_depends_on_rules() {
        let category = Category {
            id: "rechnung".into(),
            folder: "Rechnungen".into(),
            description: "Rechnungen".into(),
            threshold: None,
        };
        let rule = Rule {
            id: "a".into(),
            category: "rechnung".into(),
            kind: crate::config::RuleKind::FromDomain,
            header: None,
            value: Some("a.de".into()),
        };
        let first = inputs_hash(
            &config(),
            std::slice::from_ref(&category),
            std::slice::from_ref(&rule),
            "prompt",
        );
        let mut changed = rule.clone();
        changed.value = Some("b.de".into());
        let second = inputs_hash(&config(), &[category], &[changed], "prompt");
        assert_ne!(first, second);
    }
}
