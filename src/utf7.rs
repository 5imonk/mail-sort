//! Modified UTF-7, wie IMAP Mailbox-Namen kodiert (RFC 3501).

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

pub fn encode(input: &str) -> String {
    let mut out = String::new();
    let mut pending: Vec<u8> = Vec::new();

    let flush = |pending: &mut Vec<u8>, out: &mut String| {
        if pending.is_empty() {
            return;
        }
        let encoded = STANDARD.encode(&*pending);
        let encoded = encoded.trim_end_matches('=').replace('/', ",");
        out.push('&');
        out.push_str(&encoded);
        out.push('-');
        pending.clear();
    };

    for ch in input.chars() {
        if ch == '&' {
            flush(&mut pending, &mut out);
            out.push_str("&-");
        } else if ('\u{20}'..'\u{7f}').contains(&ch) {
            flush(&mut pending, &mut out);
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                pending.extend_from_slice(&unit.to_be_bytes());
            }
        }
    }
    flush(&mut pending, &mut out);
    out
}

/// Dekodiert modified UTF-7. Zeichen außerhalb einer `&...-`-Sequenz bleiben stehen,
/// damit UTF-8-Namen von Servern mit `UTF8=ACCEPT` unverändert durchlaufen.
pub fn decode(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '&' {
            out.push(ch);
            continue;
        }
        if chars.peek() == Some(&'-') {
            chars.next();
            out.push('&');
            continue;
        }
        let mut encoded = String::new();
        let mut closed = false;
        for next in chars.by_ref() {
            if next == '-' {
                closed = true;
                break;
            }
            encoded.push(next);
        }
        if !closed {
            out.push('&');
            out.push_str(&encoded);
            continue;
        }
        match decode_run(&encoded) {
            Some(text) => out.push_str(&text),
            None => {
                out.push('&');
                out.push_str(&encoded);
                out.push('-');
            }
        }
    }
    out
}

fn decode_run(encoded: &str) -> Option<String> {
    let mut padded = encoded.replace(',', "/");
    while !padded.len().is_multiple_of(4) {
        padded.push('=');
    }
    let bytes = STANDARD.decode(padded).ok()?;
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_and_ampersand_roundtrip() {
        assert_eq!(encode("Rechnungen"), "Rechnungen");
        assert_eq!(encode("A & B"), "A &- B");
        assert_eq!(decode("A &- B"), "A & B");
        assert_eq!(decode("Rechnungen"), "Rechnungen");
    }

    #[test]
    fn non_ascii_roundtrip() {
        assert_eq!(encode("ü"), "&APw-");
        assert_eq!(decode("&APw-"), "ü");
        assert_eq!(decode(&encode("Behörde")), "Behörde");
    }

    #[test]
    fn plain_utf8_passes_through() {
        assert_eq!(decode("Behörde"), "Behörde");
    }
}
