use mailparse::ParsedMail;

#[derive(Debug, Clone)]
pub struct MailView {
    pub uid: u32,
    pub from_raw: String,
    pub from_address: String,
    pub from_domain: String,
    pub subject: String,
    pub headers: Vec<(String, String)>,
    pub body_excerpt: String,
}

pub fn from_rfc822(uid: u32, raw: &[u8], excerpt_chars: usize) -> MailView {
    match mailparse::parse_mail(raw) {
        Ok(parsed) => from_parsed(uid, &parsed, excerpt_chars),
        Err(_) => MailView {
            uid,
            from_raw: String::new(),
            from_address: String::new(),
            from_domain: String::new(),
            subject: String::new(),
            headers: Vec::new(),
            body_excerpt: collapse_ws(&String::from_utf8_lossy(raw), excerpt_chars),
        },
    }
}

fn from_parsed(uid: u32, mail: &ParsedMail<'_>, excerpt_chars: usize) -> MailView {
    let headers = mail
        .headers
        .iter()
        .map(|header| (header.get_key().to_lowercase(), header.get_value()))
        .collect::<Vec<_>>();
    let from_raw = header_joined(&headers, "from");
    let (from_address, from_domain) = split_address(&from_raw);
    let subject = header_joined(&headers, "subject");
    let body = extract_text(mail);
    let body_excerpt = if body.trim().is_empty() {
        String::new()
    } else if looks_like_html(&body) {
        collapse_ws(&strip_html(&body), excerpt_chars)
    } else {
        collapse_ws(&body, excerpt_chars)
    };
    MailView {
        uid,
        from_raw,
        from_address,
        from_domain,
        subject,
        headers,
        body_excerpt,
    }
}

pub fn header_values<'a>(mail: &'a MailView, name: &str) -> impl Iterator<Item = &'a str> {
    let name = name.to_ascii_lowercase();
    mail.headers
        .iter()
        .filter(move |(key, _)| key == &name)
        .map(|(_, value)| value.as_str())
}

fn header_joined(headers: &[(String, String)], name: &str) -> String {
    headers
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn split_address(from: &str) -> (String, String) {
    let email = if let Some(start) = from.rfind('<') {
        let after = &from[start + 1..];
        match after.find('>') {
            Some(end) => after[..end].trim().to_string(),
            None => from.trim().to_string(),
        }
    } else {
        from.split_whitespace()
            .find(|part| part.contains('@'))
            .unwrap_or("")
            .trim_matches(|c: char| matches!(c, ',' | ';' | '"' | '\''))
            .to_string()
    };
    let email = email.trim().trim_matches('"').to_ascii_lowercase();
    let domain = email
        .rsplit_once('@')
        .map(|(_, domain)| domain.trim().to_string())
        .unwrap_or_default();
    (email, domain)
}

pub fn domain_matches(host: &str, rule: &str) -> bool {
    let host = host
        .trim()
        .trim_start_matches('@')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let rule = rule
        .trim()
        .trim_start_matches('@')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if rule.is_empty() || host.is_empty() {
        return false;
    }
    host == rule || host.ends_with(&format!(".{rule}"))
}

pub fn render_for_model(mail: &MailView) -> String {
    let mut out = String::new();
    push_line(&mut out, "From", &mail.from_raw);
    push_header(&mut out, mail, "to", "To");
    push_header(&mut out, mail, "cc", "Cc");
    push_line(&mut out, "Subject", &mail.subject);
    push_header(&mut out, mail, "date", "Date");
    push_header(&mut out, mail, "list-unsubscribe", "List-Unsubscribe");
    push_header(&mut out, mail, "list-id", "List-Id");
    push_header(&mut out, mail, "precedence", "Precedence");
    push_header(&mut out, mail, "reply-to", "Reply-To");
    if !mail.body_excerpt.is_empty() {
        out.push('\n');
        out.push_str(&mail.body_excerpt);
    }
    out
}

fn push_line(out: &mut String, name: &str, value: &str) {
    if !value.is_empty() {
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push('\n');
    }
}

fn push_header(out: &mut String, mail: &MailView, key: &str, label: &str) {
    let value = header_values(mail, key).collect::<Vec<_>>().join(", ");
    push_line(out, label, &value);
}

fn extract_text(mail: &ParsedMail<'_>) -> String {
    if mail.subparts.is_empty() {
        return text_part(mail);
    }
    for part in &mail.subparts {
        if part.ctype.mimetype.eq_ignore_ascii_case("text/plain")
            && let Some(text) = part.get_body().ok().filter(|text| !text.trim().is_empty())
        {
            return text;
        }
    }
    for part in &mail.subparts {
        let text = extract_text(part);
        if !text.trim().is_empty() {
            return text;
        }
    }
    String::new()
}

fn text_part(mail: &ParsedMail<'_>) -> String {
    let mime = mail.ctype.mimetype.to_ascii_lowercase();
    if mime.starts_with("text/") || mime.is_empty() {
        mail.get_body().unwrap_or_default()
    } else {
        String::new()
    }
}

fn looks_like_html(body: &str) -> bool {
    let trimmed = body.trim_start();
    trimmed.starts_with('<')
}

fn strip_html(input: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
}

fn collapse_ws(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    let mut count = 0usize;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if count > 0 {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
        count += 1;
        if count >= max_chars {
            break;
        }
    }
    out
}

pub fn fetch_byte_limit(excerpt_chars: usize) -> usize {
    excerpt_chars.saturating_mul(4).clamp(8_192, 65_536)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_address_and_domain_suffix() {
        let (addr, domain) = split_address("Ada <Ada@Example.com>");
        assert_eq!(addr, "ada@example.com");
        assert_eq!(domain, "example.com");
        assert!(domain_matches("news.amazon.de", "amazon.de"));
        assert!(!domain_matches("notamazon.de", "amazon.de"));
        assert!(!domain_matches("amazon.de.evil.com", "amazon.de"));
    }

    #[test]
    fn excerpt_prefers_plain_text() {
        let raw = b"From: a@b.de\r\nSubject: Hallo\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nRechnung 12\r\n--x\r\nContent-Type: text/html\r\n\r\n<p>HTML</p>\r\n--x--\r\n";
        let mail = from_rfc822(1, raw, 200);
        assert_eq!(mail.subject, "Hallo");
        assert_eq!(mail.body_excerpt, "Rechnung 12");
        assert_eq!(mail.from_domain, "b.de");
    }
}
