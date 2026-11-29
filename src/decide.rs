use crate::config::{BelowThreshold, Category, Rule, category_by_id, threshold_for};

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub stage: &'static str,
    pub rule_id: Option<String>,
    pub category: String,
    pub confidence: f64,
    pub reason: String,
    pub folder: Option<String>,
    pub should_move: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelAnswer {
    pub category: String,
    pub confidence: f64,
    pub reason: String,
}

pub fn from_rule(rule: &Rule, categories: &[Category]) -> Verdict {
    let folder = category_by_id(categories, &rule.category).map(|category| category.folder.clone());
    Verdict {
        stage: "rule",
        rule_id: Some(rule.id.clone()),
        category: rule.category.clone(),
        confidence: 1.0,
        reason: format!("Regel {}", rule.id),
        should_move: folder.is_some(),
        folder,
    }
}

pub fn no_rule() -> Verdict {
    Verdict {
        stage: "rule",
        rule_id: None,
        category: String::new(),
        confidence: 1.0,
        reason: "keine passende Regel".into(),
        folder: None,
        should_move: false,
    }
}

/// Max. Confidence, wenn From oder Subject fehlen (Modell sonst oft zu sicher).
pub const WEAK_IDENTITY_CONFIDENCE_CAP: f64 = 0.5;

pub fn weak_identity(from_raw: &str, subject: &str) -> bool {
    from_raw.trim().is_empty() || subject.trim().is_empty()
}

pub fn from_model(
    answer: ModelAnswer,
    categories: &[Category],
    global_threshold: f64,
    below: BelowThreshold,
    weak_identity: bool,
) -> Verdict {
    let mut confidence = normalize_confidence(answer.confidence);
    if weak_identity {
        confidence = confidence.min(WEAK_IDENTITY_CONFIDENCE_CAP);
    }
    let known = category_by_id(categories, &answer.category);
    let Some(category) = known else {
        return below_threshold(
            categories,
            below,
            confidence,
            format!("unbekannte Kategorie {}", answer.category),
        );
    };
    let needed = threshold_for(category, global_threshold);
    if confidence + f64::EPSILON < needed {
        return below_threshold(
            categories,
            below,
            confidence,
            format!("{} (Schwelle {needed:.2} nicht erreicht)", answer.reason),
        );
    }
    Verdict {
        stage: "model",
        rule_id: None,
        category: category.id.clone(),
        confidence,
        reason: answer.reason,
        folder: Some(category.folder.clone()),
        should_move: true,
    }
}

fn below_threshold(
    categories: &[Category],
    below: BelowThreshold,
    confidence: f64,
    reason: String,
) -> Verdict {
    if below == BelowThreshold::Unsicher
        && let Some(category) = category_by_id(categories, "unsicher")
    {
        return Verdict {
            stage: "model",
            rule_id: None,
            category: category.id.clone(),
            confidence,
            reason,
            folder: Some(category.folder.clone()),
            should_move: true,
        };
    }
    Verdict {
        stage: "model",
        rule_id: None,
        category: String::new(),
        confidence,
        reason,
        folder: None,
        should_move: false,
    }
}

pub fn normalize_confidence(value: f64) -> f64 {
    if !value.is_finite() || value > 100.0 {
        return 0.0;
    }
    if value > 1.0 {
        return value / 100.0;
    }
    value.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn categories() -> Vec<Category> {
        vec![
            Category {
                id: "rechnung".into(),
                folder: "Rechnungen".into(),
                description: "Rechnungen".into(),
                threshold: None,
            },
            Category {
                id: "unsicher".into(),
                folder: "Unsicher".into(),
                description: "unklar".into(),
                threshold: None,
            },
        ]
    }

    #[test]
    fn low_confidence_stays_or_moves_to_unsicher() {
        let answer = ModelAnswer {
            category: "rechnung".into(),
            confidence: 0.4,
            reason: "vielleicht".into(),
        };
        let left = from_model(answer.clone(), &categories(), 0.8, BelowThreshold::Leave, false);
        assert!(!left.should_move);
        let unsure = from_model(answer, &categories(), 0.8, BelowThreshold::Unsicher, false);
        assert_eq!(unsure.folder.as_deref(), Some("Unsicher"));
    }

    #[test]
    fn unknown_category_ignores_high_confidence() {
        let answer = ModelAnswer {
            category: "erfunden".into(),
            confidence: 0.99,
            reason: "sicher".into(),
        };
        let verdict = from_model(answer, &categories(), 0.8, BelowThreshold::Leave, false);
        assert!(!verdict.should_move);
        assert!(verdict.reason.contains("unbekannte Kategorie"));
    }

    #[test]
    fn percent_confidence_is_scaled() {
        assert!((normalize_confidence(80.0) - 0.8).abs() < f64::EPSILON);
        let answer = ModelAnswer {
            category: "rechnung".into(),
            confidence: 90.0,
            reason: "klar".into(),
        };
        let verdict = from_model(answer, &categories(), 0.8, BelowThreshold::Leave, false);
        assert!(verdict.should_move);
        assert_eq!(verdict.folder.as_deref(), Some("Rechnungen"));
    }

    #[test]
    fn weak_identity_caps_confidence_and_leaves() {
        assert!(weak_identity("", "Betreff"));
        assert!(weak_identity("a@b.de", ""));
        assert!(!weak_identity("a@b.de", "Betreff"));
        let answer = ModelAnswer {
            category: "rechnung".into(),
            confidence: 0.95,
            reason: "geraten".into(),
        };
        let verdict = from_model(answer, &categories(), 0.85, BelowThreshold::Leave, true);
        assert!(!verdict.should_move);
        assert!((verdict.confidence - WEAK_IDENTITY_CONFIDENCE_CAP).abs() < f64::EPSILON);
    }
}
