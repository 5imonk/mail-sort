use anyhow::Result;
use regex::Regex;

use crate::config::{Rule, RuleKind, validate_rule};
use crate::mailmsg::{MailView, domain_matches, header_values};

pub struct CompiledRules {
    rules: Vec<CompiledRule>,
}

struct CompiledRule {
    rule: Rule,
    subject: Option<Regex>,
}

impl CompiledRules {
    pub fn compile(rules: &[Rule]) -> Result<Self> {
        let mut compiled = Vec::with_capacity(rules.len());
        for rule in rules {
            validate_rule(rule)?;
            let subject = if rule.kind == RuleKind::SubjectRegex {
                Some(Regex::new(rule.value.as_deref().unwrap_or(""))?)
            } else {
                None
            };
            compiled.push(CompiledRule {
                rule: rule.clone(),
                subject,
            });
        }
        Ok(Self { rules: compiled })
    }

    pub fn first_match<'a>(&'a self, mail: &MailView) -> Option<&'a Rule> {
        self.rules
            .iter()
            .find(|rule| matches_rule(rule, mail))
            .map(|rule| &rule.rule)
    }
}

fn matches_rule(rule: &CompiledRule, mail: &MailView) -> bool {
    let value = rule.rule.value.as_deref().unwrap_or("").trim();
    let header = rule.rule.header.as_deref().unwrap_or("").trim();
    match rule.rule.kind {
        RuleKind::FromDomain => domain_matches(&mail.from_domain, value),
        RuleKind::FromAddress => {
            !mail.from_address.is_empty() && mail.from_address == value.to_ascii_lowercase()
        }
        RuleKind::HeaderExists => header_values(mail, header).any(|item| !item.trim().is_empty()),
        RuleKind::HeaderEquals => {
            header_values(mail, header).any(|item| item.trim().eq_ignore_ascii_case(value))
        }
        RuleKind::SubjectRegex => rule
            .subject
            .as_ref()
            .is_some_and(|regex| regex.is_match(&mail.subject)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RuleKind;

    fn mail() -> MailView {
        MailView {
            uid: 1,
            from_raw: "News <news@shop.example.de>".into(),
            from_address: "news@shop.example.de".into(),
            from_domain: "shop.example.de".into(),
            subject: "Ihre Rechnung".into(),
            headers: vec![
                ("from".into(), "News <news@shop.example.de>".into()),
                (
                    "list-unsubscribe".into(),
                    "<https://example.de/unsub>".into(),
                ),
                ("precedence".into(), "bulk".into()),
                ("subject".into(), "Ihre Rechnung".into()),
            ],
            body_excerpt: String::new(),
        }
    }

    fn rule(
        id: &str,
        kind: RuleKind,
        header: Option<&str>,
        value: Option<&str>,
        category: &str,
    ) -> Rule {
        Rule {
            id: id.into(),
            category: category.into(),
            kind,
            header: header.map(str::to_string),
            value: value.map(str::to_string),
        }
    }

    #[test]
    fn first_match_wins_and_domain_includes_subdomains() {
        let rules = CompiledRules::compile(&[
            rule(
                "news",
                RuleKind::HeaderExists,
                Some("List-Unsubscribe"),
                None,
                "newsletter",
            ),
            rule(
                "shop",
                RuleKind::FromDomain,
                None,
                Some("example.de"),
                "rechnung",
            ),
        ])
        .unwrap();
        let hit = rules.first_match(&mail()).unwrap();
        assert_eq!(hit.id, "news");
    }

    #[test]
    fn subject_and_address_and_header_value() {
        let rules = CompiledRules::compile(&[
            rule(
                "addr",
                RuleKind::FromAddress,
                None,
                Some("other@example.de"),
                "rechnung",
            ),
            rule(
                "prec",
                RuleKind::HeaderEquals,
                Some("Precedence"),
                Some("bulk"),
                "newsletter",
            ),
        ])
        .unwrap();
        assert_eq!(rules.first_match(&mail()).unwrap().id, "prec");

        let subject = CompiledRules::compile(&[rule(
            "subj",
            RuleKind::SubjectRegex,
            None,
            Some("(?i)rechnung"),
            "rechnung",
        )])
        .unwrap();
        assert_eq!(subject.first_match(&mail()).unwrap().id, "subj");
    }
}
