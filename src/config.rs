use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::folders::reject_target;

#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    pub imap: ImapConfig,
    pub ollama: OllamaConfig,
    pub sort: SortConfig,
    #[serde(default = "default_state_path")]
    pub state_path: PathBuf,
    #[serde(default = "default_log_path")]
    pub log_path: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImapConfig {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    #[serde(default = "default_mailbox")]
    pub mailbox: String,
    #[serde(default = "default_true")]
    pub tls: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OllamaConfig {
    #[serde(default = "default_ollama_url")]
    pub url: String,
    pub model: String,
    #[serde(default = "default_num_ctx")]
    pub num_ctx: u32,
    #[serde(default)]
    pub temperature: f32,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "default_keep_alive")]
    pub keep_alive: String,
    #[serde(default = "default_num_predict")]
    pub num_predict: u32,
    #[serde(default = "default_excerpt")]
    pub excerpt_chars: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SortConfig {
    #[serde(default = "default_threshold")]
    pub threshold: f64,
    #[serde(default)]
    pub rules_only: bool,
    #[serde(default)]
    pub below_threshold: BelowThreshold,
    #[serde(default = "default_sample")]
    pub suggest_sample: usize,
    /// 0 heißt: alle noch nicht entschiedenen Mails in diesem Lauf.
    #[serde(default)]
    pub max_per_run: usize,
    /// Nur ungelesene Mails (IMAP UNSEEN) neu klassifizieren.
    #[serde(default)]
    pub unread_only: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum BelowThreshold {
    #[default]
    Leave,
    Unsicher,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Category {
    pub id: String,
    pub folder: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CategoriesFile {
    #[serde(default)]
    pub category: Vec<Category>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    FromDomain,
    FromAddress,
    HeaderExists,
    HeaderEquals,
    SubjectRegex,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Rule {
    pub id: String,
    pub category: String,
    pub kind: RuleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct RulesFile {
    #[serde(default)]
    pub rule: Vec<Rule>,
}

#[derive(Debug)]
pub struct Loaded {
    pub config: AppConfig,
    pub categories: Vec<Category>,
    pub rules: Vec<Rule>,
    pub prompt: String,
    pub dir: PathBuf,
}

impl AppConfig {
    pub fn state_path(&self, dir: &Path) -> PathBuf {
        resolve(dir, &self.state_path)
    }

    pub fn log_path(&self, dir: &Path) -> PathBuf {
        resolve(dir, &self.log_path)
    }
}

pub fn load_config(dir: &Path) -> Result<AppConfig> {
    let path = dir.join("config.toml");
    let text = fs::read_to_string(&path)
        .with_context(|| format!("config.toml fehlt in {}", dir.display()))?;
    toml::from_str(&text).with_context(|| format!("config.toml ist ungültig ({})", path.display()))
}

pub fn load_for_sort(dir: &Path) -> Result<Loaded> {
    let config = load_config(dir)?;
    let categories = load_categories(&dir.join("categories.toml"))?;
    let rules = load_rules(&dir.join("rules.toml"))?;
    validate_setup(&categories, &rules, &config.imap.mailbox)?;
    let prompt = if config.sort.rules_only {
        String::new()
    } else {
        fs::read_to_string(dir.join("prompt.md"))
            .context("prompt.md fehlt. Das Modell braucht diese Vorlage.")?
    };
    if !config.sort.rules_only
        && (!prompt.contains("{{categories}}") || !prompt.contains("{{mail}}"))
    {
        bail!("prompt.md muss die Platzhalter {{{{categories}}}} und {{{{mail}}}} enthalten");
    }
    Ok(Loaded {
        config,
        categories,
        rules,
        prompt,
        dir: dir.to_path_buf(),
    })
}

pub fn load_categories(path: &Path) -> Result<Vec<Category>> {
    let text = fs::read_to_string(path).with_context(|| format!("{} fehlt", path.display()))?;
    let file: CategoriesFile =
        toml::from_str(&text).with_context(|| format!("{} ist ungültig", path.display()))?;
    if file.category.is_empty() {
        bail!("{} enthält keine Kategorie", path.display());
    }
    let mut ids = Vec::new();
    for category in &file.category {
        if category.id.trim().is_empty() || category.folder.trim().is_empty() {
            bail!("jede Kategorie braucht id und folder");
        }
        if ids.iter().any(|id: &String| id == &category.id) {
            bail!("Kategorie-Id {} ist doppelt", category.id);
        }
        ids.push(category.id.clone());
    }
    Ok(file.category)
}

pub fn load_rules(path: &Path) -> Result<Vec<Rule>> {
    let text = fs::read_to_string(path).with_context(|| format!("{} fehlt", path.display()))?;
    let file: RulesFile =
        toml::from_str(&text).with_context(|| format!("{} ist ungültig", path.display()))?;
    for rule in &file.rule {
        validate_rule(rule)?;
    }
    Ok(file.rule)
}

pub fn validate_rule(rule: &Rule) -> Result<()> {
    if rule.id.trim().is_empty() {
        bail!("eine Regel hat keine id");
    }
    if rule.category.trim().is_empty() {
        bail!("Regel {} hat keine Kategorie", rule.id);
    }
    let value = rule.value.as_deref().unwrap_or("").trim();
    let header = rule.header.as_deref().unwrap_or("").trim();
    match rule.kind {
        RuleKind::FromDomain | RuleKind::FromAddress | RuleKind::SubjectRegex => {
            if value.is_empty() {
                bail!("Regel {} braucht value", rule.id);
            }
        }
        RuleKind::HeaderExists => {
            if header.is_empty() {
                bail!("Regel {} braucht header", rule.id);
            }
        }
        RuleKind::HeaderEquals => {
            if header.is_empty() || value.is_empty() {
                bail!("Regel {} braucht header und value", rule.id);
            }
        }
    }
    if rule.kind == RuleKind::SubjectRegex {
        regex::Regex::new(value)
            .with_context(|| format!("Regel {} hat ein ungültiges subject_regex", rule.id))?;
    }
    Ok(())
}

pub fn validate_setup(categories: &[Category], rules: &[Rule], source_mailbox: &str) -> Result<()> {
    for category in categories {
        reject_target(&category.folder, source_mailbox)?;
    }
    for rule in rules {
        if !categories
            .iter()
            .any(|category| category.id == rule.category)
        {
            bail!(
                "Regel {} zeigt auf die unbekannte Kategorie {}",
                rule.id,
                rule.category
            );
        }
        validate_rule(rule)?;
    }
    Ok(())
}

pub fn category_by_id<'a>(categories: &'a [Category], id: &str) -> Option<&'a Category> {
    categories.iter().find(|category| category.id == id)
}

pub fn threshold_for(category: &Category, global: f64) -> f64 {
    category.threshold.unwrap_or(global)
}

pub fn render_prompt(template: &str, categories: &[Category], mail_text: &str) -> String {
    let mut listed = String::new();
    for category in categories {
        listed.push_str("- ");
        listed.push_str(&category.id);
        listed.push_str(": ");
        listed.push_str(&category.description);
        listed.push_str(" (Ordner ");
        listed.push_str(&category.folder);
        listed.push_str(")\n");
    }
    template
        .replace("{{categories}}", listed.trim_end())
        .replace("{{mail}}", mail_text)
}

pub fn format_categories_toml(categories: &[Category]) -> String {
    let mut out = String::from(
        "# Entwurf von mail-sort suggest. Nach dem Prüfen als categories.toml übernehmen.\n\n",
    );
    for category in categories {
        out.push_str("[[category]]\n");
        out.push_str(&format!("id = {}\n", toml_string(&category.id)));
        out.push_str(&format!("folder = {}\n", toml_string(&category.folder)));
        out.push_str(&format!(
            "description = {}\n",
            toml_string(&category.description)
        ));
        if let Some(threshold) = category.threshold {
            out.push_str(&format!("threshold = {threshold}\n"));
        }
        out.push('\n');
    }
    out
}

pub fn format_rules_toml(rules: &[Rule]) -> String {
    let mut out = String::from(
        "# Entwurf von mail-sort suggest. Nach dem Prüfen als rules.toml übernehmen.\n\n",
    );
    for rule in rules {
        out.push_str("[[rule]]\n");
        out.push_str(&format!("id = {}\n", toml_string(&rule.id)));
        out.push_str(&format!("category = {}\n", toml_string(&rule.category)));
        out.push_str(&format!("kind = \"{}\"\n", rule_kind_name(rule.kind)));
        if let Some(header) = &rule.header {
            out.push_str(&format!("header = {}\n", toml_string(header)));
        }
        if let Some(value) = &rule.value {
            out.push_str(&format!("value = {}\n", toml_string(value)));
        }
        out.push('\n');
    }
    out
}

pub fn rule_kind_name(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::FromDomain => "from_domain",
        RuleKind::FromAddress => "from_address",
        RuleKind::HeaderExists => "header_exists",
        RuleKind::HeaderEquals => "header_equals",
        RuleKind::SubjectRegex => "subject_regex",
    }
}

fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_string()).to_string()
}

fn resolve(dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        dir.join(path)
    }
}

fn default_state_path() -> PathBuf {
    PathBuf::from("state.json")
}

fn default_log_path() -> PathBuf {
    PathBuf::from("decisions.jsonl")
}

fn default_port() -> u16 {
    993
}

fn default_mailbox() -> String {
    "INBOX".to_string()
}

fn default_true() -> bool {
    true
}

fn default_ollama_url() -> String {
    "http://localhost:11434".to_string()
}

fn default_num_ctx() -> u32 {
    8192
}

fn default_timeout() -> u64 {
    120
}

fn default_keep_alive() -> String {
    "30m".to_string()
}

fn default_num_predict() -> u32 {
    128
}

fn default_excerpt() -> usize {
    2000
}

fn default_threshold() -> f64 {
    0.8
}

fn default_sample() -> usize {
    200
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn examples_and_prompt_parse() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let config: AppConfig =
            toml::from_str(&fs::read_to_string(root.join("config.example.toml")).unwrap()).unwrap();
        assert_eq!(config.imap.port, 993);
        assert_eq!(config.sort.suggest_sample, 200);
        let categories = load_categories(&root.join("categories.example.toml")).unwrap();
        let rules = load_rules(&root.join("rules.example.toml")).unwrap();
        validate_setup(&categories, &rules, &config.imap.mailbox).unwrap();
        let prompt = fs::read_to_string(root.join("prompt.md")).unwrap();
        let rendered = render_prompt(&prompt, &categories, "From: a@b.de");
        assert!(rendered.contains("finanzen_belege"));
        assert!(rendered.contains("From: a@b.de"));
        assert!(!rendered.contains("{{mail}}"));
    }

    #[test]
    fn suggested_toml_roundtrip() {
        let categories = vec![Category {
            id: "unsicher".into(),
            folder: "Unsicher".into(),
            description: "unklar".into(),
            threshold: None,
        }];
        let rules = vec![Rule {
            id: "news".into(),
            category: "unsicher".into(),
            kind: RuleKind::HeaderExists,
            header: Some("List-Unsubscribe".into()),
            value: None,
        }];
        let dir = std::env::temp_dir().join(format!("mail-sort-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let categories_path = dir.join("categories.toml");
        let rules_path = dir.join("rules.toml");
        fs::write(&categories_path, format_categories_toml(&categories)).unwrap();
        fs::write(&rules_path, format_rules_toml(&rules)).unwrap();
        assert_eq!(load_categories(&categories_path).unwrap(), categories);
        assert_eq!(load_rules(&rules_path).unwrap(), rules);
        let _ = fs::remove_dir_all(&dir);
    }
}
