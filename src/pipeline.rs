use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;

use crate::config::{
    AppConfig, Category, Rule, RuleKind, format_categories_toml, format_rules_toml,
    load_categories, load_config, load_for_sort, validate_rule,
};
use crate::decide::{self, Verdict};
use crate::folders::{canonical_existing, is_system_folder, reject_target};
use crate::imap_session::ImapSession;
use crate::mailmsg::{self, MailView, header_values};
use crate::ollama::Ollama;
use crate::rules::CompiledRules;
use crate::state::{
    self, ACTION_MOVED, ACTION_WOULD_MOVE, LogLine, State, action_name, store_verdict,
};

pub fn sort(dir: &Path, apply: bool) -> Result<()> {
    let loaded = load_for_sort(dir)?;
    let rules = CompiledRules::compile(&loaded.rules)?;
    let hash = state::inputs_hash(
        &loaded.config,
        &loaded.categories,
        &loaded.rules,
        &loaded.prompt,
    );
    let state_path = loaded.config.state_path(&loaded.dir);
    let log_path = loaded.config.log_path(&loaded.dir);
    let mut state = State::load(&state_path)?;

    let mut imap = ImapSession::connect(&loaded.config.imap)?;
    let existing_folders = imap.list_selectable()?;
    let uid_validity = imap.open_mailbox(&loaded.config.imap.mailbox, apply)?;
    let account = format!("{}@{}", loaded.config.imap.user, loaded.config.imap.host);
    state.prepare(&account, &loaded.config.imap.mailbox, uid_validity, &hash);

    let mut moved_now = 0usize;
    let mut left_now = 0usize;
    let mut fresh = 0usize;
    let mut errors = 0usize;
    let mut skipped = 0usize;

    let pending_moves: Vec<(u32, crate::state::StoredDecision)> = state
        .decisions
        .iter()
        .filter(|(_, decision)| decision.action == ACTION_WOULD_MOVE)
        .map(|(uid, decision)| (*uid, decision.clone()))
        .collect();
    let ready = pending_moves.len();
    if apply {
        for (uid, decision) in &pending_moves {
            match move_stored(&mut imap, *uid, decision, &existing_folders) {
                Ok(()) => {
                    log_stored(&log_path, *uid, decision, ACTION_MOVED)?;
                    if let Some(stored) = state.decisions.get_mut(uid) {
                        stored.action = ACTION_MOVED.to_string();
                    }
                    state.save(&state_path)?;
                    moved_now += 1;
                    println!(
                        "uid {uid}  verschoben nach {}",
                        decision.folder.as_deref().unwrap_or("?")
                    );
                }
                Err(err) => {
                    errors += 1;
                    eprintln!("uid {uid}  {err:#}");
                }
            }
        }
    }

    let mut uids = imap.uids(loaded.config.sort.unread_only)?;
    uids.sort_unstable();
    let mut todo = Vec::new();
    for uid in uids.into_iter().rev() {
        if state.decisions.contains_key(&uid) {
            skipped += 1;
            continue;
        }
        todo.push(uid);
        if loaded.config.sort.max_per_run > 0 && todo.len() >= loaded.config.sort.max_per_run {
            break;
        }
    }

    let raw = imap.fetch_raw(&todo, loaded.config.ollama.excerpt_chars)?;
    let by_uid: BTreeMap<u32, Vec<u8>> = raw.into_iter().collect();
    let ollama = if loaded.config.sort.rules_only {
        None
    } else {
        Some(Ollama::new(loaded.config.ollama.clone()))
    };

    for uid in todo {
        let bytes = by_uid.get(&uid).map(Vec::as_slice).unwrap_or(b"");
        if bytes.is_empty() {
            errors += 1;
            eprintln!("uid {uid}  keine Nachrichtendaten, Versuch beim nächsten Lauf");
            continue;
        }
        let mail = mailmsg::from_rfc822(uid, bytes, loaded.config.ollama.excerpt_chars);
        let verdict = match classify_mail(&mail, &rules, &loaded, ollama.as_ref()) {
            Ok(verdict) => verdict,
            Err(err) => {
                errors += 1;
                eprintln!("uid {uid}  Modellfehler: {err:#}");
                let line = LogLine {
                    uid,
                    from: &mail.from_raw,
                    subject: &mail.subject,
                    stage: "model",
                    rule_id: None,
                    category: "",
                    confidence: 0.0,
                    reason: &err.to_string(),
                    action: state::ACTION_ERROR,
                    folder: None,
                };
                state::append_log(&log_path, &line)?;
                continue;
            }
        };

        if apply && verdict.should_move {
            let folder = verdict.folder.clone().unwrap_or_default();
            let target = resolve_folder(&existing_folders, &folder);
            if let Err(err) = imap.move_uid(uid, &target) {
                errors += 1;
                eprintln!("uid {uid}  {err:#}");
                continue;
            }
        }

        let action = action_name(&verdict, apply);
        let line = LogLine {
            uid,
            from: &mail.from_raw,
            subject: &mail.subject,
            stage: verdict.stage,
            rule_id: verdict.rule_id.as_deref(),
            category: &verdict.category,
            confidence: verdict.confidence,
            reason: &verdict.reason,
            action,
            folder: verdict.folder.as_deref(),
        };
        state::append_log(&log_path, &line)?;
        println!("{}", human_line(uid, &mail, &verdict, apply));
        state.decisions.insert(
            uid,
            store_verdict(&verdict, &mail.from_raw, &mail.subject, apply),
        );
        state.save(&state_path)?;
        fresh += 1;
        if verdict.should_move {
            moved_now += 1;
        } else {
            left_now += 1;
        }
    }

    let mode = if apply { "Anwenden" } else { "Dry-Run" };
    let verb = if apply {
        "verschoben"
    } else {
        "würden verschoben"
    };
    println!(
        "{mode}: {fresh} neu klassifiziert, {moved_now} {verb}, {left_now} geblieben, {skipped} bereits bekannt, {errors} Fehler."
    );
    if !apply && ready > 0 {
        println!("{ready} frühere Entscheidungen warten auf --apply.");
    }
    if errors > 0 {
        bail!("{errors} Mails konnten nicht verarbeitet werden");
    }
    Ok(())
}

fn classify_mail(
    mail: &MailView,
    rules: &CompiledRules,
    loaded: &crate::config::Loaded,
    ollama: Option<&Ollama>,
) -> Result<Verdict> {
    if let Some(rule) = rules.first_match(mail) {
        return Ok(decide::from_rule(rule, &loaded.categories));
    }
    if loaded.config.sort.rules_only {
        return Ok(decide::no_rule());
    }
    let Some(ollama) = ollama else {
        return Ok(decide::no_rule());
    };
    eprintln!("Modell für UID {} …", mail.uid);
    let prompt = crate::config::render_prompt(
        &loaded.prompt,
        &loaded.categories,
        &mailmsg::render_for_model(mail),
    );
    let answer = ollama.classify(&prompt)?;
    Ok(decide::from_model(
        answer,
        &loaded.categories,
        loaded.config.sort.threshold,
        loaded.config.sort.below_threshold,
        decide::weak_identity(&mail.from_raw, &mail.subject),
    ))
}

fn resolve_folder(existing: &[String], folder: &str) -> String {
    canonical_existing(existing, folder)
        .unwrap_or(folder)
        .to_string()
}

fn move_stored(
    imap: &mut ImapSession,
    uid: u32,
    decision: &crate::state::StoredDecision,
    existing: &[String],
) -> Result<()> {
    let Some(folder) = decision.folder.as_deref() else {
        bail!("gespeicherte Entscheidung ohne Zielordner");
    };
    let target = resolve_folder(existing, folder);
    imap.move_uid(uid, &target)
}

fn log_stored(
    path: &Path,
    uid: u32,
    decision: &crate::state::StoredDecision,
    action: &str,
) -> Result<()> {
    let line = LogLine {
        uid,
        from: &decision.from,
        subject: &decision.subject,
        stage: &decision.stage,
        rule_id: decision.rule_id.as_deref(),
        category: &decision.category,
        confidence: decision.confidence,
        reason: &decision.reason,
        action,
        folder: decision.folder.as_deref(),
    };
    state::append_log(path, &line)
}

fn human_line(uid: u32, mail: &MailView, verdict: &Verdict, apply: bool) -> String {
    let who = if mail.from_raw.is_empty() {
        "(ohne Absender)".to_string()
    } else {
        mail.from_raw.clone()
    };
    let subject = if mail.subject.is_empty() {
        "(ohne Betreff)".to_string()
    } else {
        mail.subject.clone()
    };
    let via = match verdict.rule_id.as_deref() {
        Some(id) => format!("Regel {id}"),
        None if verdict.stage == "model" => "Modell".to_string(),
        None => "keine Regel".to_string(),
    };
    let target = if verdict.should_move {
        let verb = if apply {
            "verschoben nach"
        } else {
            "würde verschieben nach"
        };
        format!("{verb} {}", verdict.folder.as_deref().unwrap_or("?"))
    } else {
        "bleibt im Posteingang".to_string()
    };
    format!(
        "uid {uid}  {who}  {subject}  {via}  {target}  ({:.2})",
        verdict.confidence
    )
}

pub fn init_folders(dir: &Path) -> Result<()> {
    let config = load_config(dir)?;
    let categories = load_categories(&dir.join("categories.toml"))?;
    for category in &categories {
        reject_target(&category.folder, &config.imap.mailbox)?;
    }
    let mut imap = ImapSession::connect(&config.imap)?;
    let mut existing = imap.list_selectable()?;
    let mut created = 0usize;
    let mut present = 0usize;
    for category in &categories {
        if canonical_existing(&existing, &category.folder).is_some() {
            println!("vorhanden: {}", category.folder);
            present += 1;
            continue;
        }
        imap.create_mailbox(&category.folder)?;
        existing.push(category.folder.clone());
        println!("angelegt: {}", category.folder);
        created += 1;
    }
    println!("{created} angelegt, {present} waren schon da.");
    Ok(())
}

pub fn suggest(dir: &Path) -> Result<()> {
    let config = load_config(dir)?;
    let mut imap = ImapSession::connect(&config.imap)?;
    let existing = imap.list_selectable()?;
    let uid_validity = imap.open_mailbox(&config.imap.mailbox, false)?;
    let _ = uid_validity;
    let mut uids = imap.uids(false)?;
    uids.sort_unstable();
    let sample = config.sort.suggest_sample.max(1);
    let chosen: Vec<u32> = uids.into_iter().rev().take(sample).collect();
    let raw = imap.fetch_raw(&chosen, config.ollama.excerpt_chars.min(400))?;
    let mut stats: BTreeMap<String, DomainStat> = BTreeMap::new();
    for (_uid, bytes) in &raw {
        let mail = mailmsg::from_rfc822(*_uid, bytes, 180);
        if mail.from_domain.is_empty() {
            continue;
        }
        let entry = stats.entry(mail.from_domain.clone()).or_default();
        entry.count += 1;
        if is_newsletter(&mail) {
            entry.newsletter += 1;
        }
        if entry.subjects.len() < 3 && !mail.subject.is_empty() {
            entry.subjects.push(mail.subject);
        }
    }
    let prompt = suggest_prompt(&existing, &stats, &config);
    let ollama = Ollama::new(config.ollama.clone());
    eprintln!(
        "Vorschlag aus {} Mails und {} vorhandenen Ordnern …",
        chosen.len(),
        existing.len()
    );
    let response = ollama.suggest(&prompt)?;
    let (categories, rules) = draft_from_model(&response, &existing)?;
    let categories_path = dir.join("categories.suggested.toml");
    let rules_path = dir.join("rules.suggested.toml");
    fs::write(&categories_path, format_categories_toml(&categories)).with_context(|| {
        format!(
            "{} konnte nicht geschrieben werden",
            categories_path.display()
        )
    })?;
    fs::write(&rules_path, format_rules_toml(&rules))
        .with_context(|| format!("{} konnte nicht geschrieben werden", rules_path.display()))?;
    println!("Entwurf: {}", categories_path.display());
    println!("Entwurf: {}", rules_path.display());
    println!(
        "{} Kategorien, {} Regeln. Nichts wurde angelegt oder verschoben.",
        categories.len(),
        rules.len()
    );
    Ok(())
}

#[derive(Default)]
struct DomainStat {
    count: usize,
    newsletter: usize,
    subjects: Vec<String>,
}

fn is_newsletter(mail: &MailView) -> bool {
    header_values(mail, "list-unsubscribe").any(|value| !value.trim().is_empty())
        || header_values(mail, "list-id").any(|value| !value.trim().is_empty())
        || header_values(mail, "precedence").any(|value| {
            let value = value.trim();
            value.eq_ignore_ascii_case("bulk") || value.eq_ignore_ascii_case("list")
        })
}

fn suggest_prompt(
    existing: &[String],
    stats: &BTreeMap<String, DomainStat>,
    config: &AppConfig,
) -> String {
    let mut domains: Vec<_> = stats.iter().collect();
    domains.sort_by(|left, right| right.1.count.cmp(&left.1.count).then(left.0.cmp(right.0)));
    domains.truncate(40);
    let mut listed = String::new();
    if existing.is_empty() {
        listed.push_str("(keine)\n");
    }
    for name in existing {
        listed.push_str("- ");
        listed.push_str(name);
        listed.push('\n');
    }
    let mut senders = String::new();
    for (domain, stat) in domains {
        let subjects = if stat.subjects.is_empty() {
            "-".to_string()
        } else {
            stat.subjects.join(" | ")
        };
        let newsletter = if stat.newsletter > 0 { "ja" } else { "nein" };
        senders.push_str(&format!(
            "- {domain} | Anzahl {} | Newsletter-Header {newsletter} | {subjects}\n",
            stat.count
        ));
    }
    if senders.is_empty() {
        senders.push_str("(keine Absender in der Stichprobe)\n");
    }
    format!(
        "Du schlägst E-Mail-Ordner und Regeln für ein privates Postfach vor.\n\
         Quellordner, den du nicht vorschlägst: {mailbox}\n\
         Vorhandene Ordner, die du wiederverwendest, wenn sie passen:\n\
         {listed}\n\
         Häufige Absender aus der Stichprobe:\n\
         {senders}\n\
         Antworte nur mit JSON dieser Form:\n\
         {{\"categories\":[{{\"id\":\"rechnung\",\"folder\":\"Rechnungen\",\"description\":\"Rechnungen und Belege\"}}],\"rules\":[{{\"id\":\"amazon\",\"category\":\"bestellung\",\"kind\":\"from_domain\",\"value\":\"amazon.de\"}}]}}\n\
         Regeln:\n\
         - Wenige Ordner, deutsche Namen und Beschreibungen.\n\
         - id ist ein kurzes Kennzeichen ohne Leerzeichen. folder ist der echte IMAP-Ordner.\n\
         - Immer eine Kategorie id \"unsicher\" mit folder \"Unsicher\".\n\
         - kind ist genau einer von: from_domain, from_address, header_exists, header_equals, subject_regex.\n\
         - header nur bei header_exists und header_equals. value bei den anderen Arten und bei header_equals.\n\
         - Regeln nur für klare Fälle: Newsletter-Header oder dominante Domains.\n\
         - Keine Systemordner: Papierkorb, Spam, Gesendet, Entwürfe, INBOX, alles unter [Gmail]/.\n\
         - Modellname zur Einordnung, nicht als Ordner: {model}\n",
        mailbox = config.imap.mailbox,
        listed = listed,
        senders = senders,
        model = config.ollama.model,
    )
}

#[derive(Deserialize)]
struct SuggestFile {
    #[serde(default)]
    categories: Vec<SuggestCategory>,
    #[serde(default)]
    rules: Vec<SuggestRule>,
}

#[derive(Deserialize)]
struct SuggestCategory {
    id: String,
    #[serde(default, alias = "ordner", alias = "name")]
    folder: String,
    #[serde(default, alias = "beschreibung")]
    description: String,
}

#[derive(Deserialize)]
struct SuggestRule {
    #[serde(default)]
    id: String,
    category: String,
    kind: String,
    #[serde(default)]
    header: Option<String>,
    #[serde(default)]
    value: Option<String>,
}

pub fn draft_from_model(value: &Value, existing: &[String]) -> Result<(Vec<Category>, Vec<Rule>)> {
    let parsed: SuggestFile = serde_json::from_value(value.clone())
        .context("Vorschlag hat nicht die erwarteten Felder categories und rules")?;
    let mut categories = Vec::new();
    for item in parsed.categories {
        let id = slug(&item.id);
        let mut folder = item.folder.trim().to_string();
        if id.is_empty() || folder.is_empty() {
            eprintln!("Kategorie ohne id oder Ordner übersprungen");
            continue;
        }
        if let Some(found) = canonical_existing(existing, &folder) {
            folder = found.to_string();
        }
        if is_system_folder(&folder) {
            eprintln!("Systemordner {folder} wird nicht vorgeschlagen");
            continue;
        }
        if categories
            .iter()
            .any(|category: &Category| category.id == id)
        {
            continue;
        }
        categories.push(Category {
            id,
            folder,
            description: item.description.trim().to_string(),
            threshold: None,
        });
    }
    if !categories.iter().any(|category| category.id == "unsicher") {
        let folder = canonical_existing(existing, "Unsicher")
            .unwrap_or("Unsicher")
            .to_string();
        categories.push(Category {
            id: "unsicher".into(),
            folder,
            description: "Nicht eindeutig zuordenbar. Lieber hier ablegen als falsch sortieren."
                .into(),
            threshold: None,
        });
    }
    if categories.iter().all(|category| category.id == "unsicher") {
        bail!("das Modell hat keine brauchbaren Ordner vorgeschlagen");
    }

    let mut rules = Vec::new();
    for (index, item) in parsed.rules.into_iter().enumerate() {
        let kind = match parse_kind(&item.kind) {
            Some(kind) => kind,
            None => {
                eprintln!("Regel mit unbekanntem kind {} übersprungen", item.kind);
                continue;
            }
        };
        if !categories
            .iter()
            .any(|category| category.id == item.category)
        {
            eprintln!(
                "Regel für unbekannte Kategorie {} übersprungen",
                item.category
            );
            continue;
        }
        let id = if item.id.trim().is_empty() {
            format!("vorschlag-{index}")
        } else {
            slug(&item.id)
        };
        let rule = Rule {
            id,
            category: item.category,
            kind,
            header: item.header.filter(|header| !header.trim().is_empty()),
            value: item.value.filter(|value| !value.trim().is_empty()),
        };
        if let Err(err) = validate_rule(&rule) {
            eprintln!("Regel {} übersprungen: {err:#}", rule.id);
            continue;
        }
        if rules.iter().any(|existing: &Rule| existing.id == rule.id) {
            continue;
        }
        rules.push(rule);
    }
    ensure_newsletter_header(&categories, &mut rules);
    Ok((categories, rules))
}

fn ensure_newsletter_header(categories: &[Category], rules: &mut Vec<Rule>) {
    let Some(newsletter) = categories.iter().find(|category| {
        category.id.contains("newsletter") || category.folder.to_lowercase().contains("newsletter")
    }) else {
        return;
    };
    let exists = rules.iter().any(|rule| {
        rule.kind == RuleKind::HeaderExists
            && rule
                .header
                .as_deref()
                .is_some_and(|header| header.eq_ignore_ascii_case("List-Unsubscribe"))
    });
    if exists {
        return;
    }
    rules.insert(
        0,
        Rule {
            id: "newsletter-header".into(),
            category: newsletter.id.clone(),
            kind: RuleKind::HeaderExists,
            header: Some("List-Unsubscribe".into()),
            value: None,
        },
    );
}

fn parse_kind(kind: &str) -> Option<RuleKind> {
    serde_json::from_value(Value::String(kind.trim().to_string())).ok()
}

fn slug(value: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in value.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn draft_reuses_folders_and_adds_unsicher() {
        let value = json!({
            "categories": [
                {"id": "Rechnung", "folder": "rechnungen", "description": "Belege"},
                {"id": "Spam", "folder": "[Gmail]/Spam", "description": "weg"}
            ],
            "rules": [
                {"id": "shop", "category": "rechnung", "kind": "from_domain", "value": "shop.example"},
                {"id": "bad", "category": "fehlt", "kind": "from_domain", "value": "x.de"}
            ]
        });
        let (categories, rules) =
            draft_from_model(&value, &["Rechnungen".into(), "INBOX".into()]).unwrap();
        assert_eq!(categories[0].folder, "Rechnungen");
        assert!(categories.iter().any(|category| category.id == "unsicher"));
        assert!(
            categories
                .iter()
                .all(|category| category.folder != "[Gmail]/Spam")
        );
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].category, "rechnung");
        assert_eq!(crate::config::rule_kind_name(rules[0].kind), "from_domain");
    }
}
