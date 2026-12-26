//! Mesaj metnindeki bağlantı ve etiket aralıkları.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpanKind {
    Link,
    Mention,
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.'
}

fn link_spans(text: &str, out: &mut Vec<(Range<usize>, SpanKind)>) {
    let mut start = 0;
    for word in text.split_inclusive(char::is_whitespace) {
        let at = start;
        start += word.len();
        let word = word.trim_end();
        let lower = word.to_ascii_lowercase();
        let Some(offset) = lower.find("https://").or_else(|| lower.find("http://")) else {
            continue;
        };
        // Cümle sonundaki noktalama bağlantıya katılmaz.
        let link = word[offset..]
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '"', '\'', '>']);
        if crate::app::is_web_link(link) && !link.ends_with("//") {
            out.push((at + offset..at + offset + link.len(), SpanKind::Link));
        }
    }
}

/// Web'deki `splitMentions` kuralı: bilinen üye adı; e-posta içindeki `@` sayılmaz.
fn mention_spans(text: &str, known: &[&str], out: &mut Vec<(Range<usize>, SpanKind)>) {
    for (at, _) in text.match_indices('@') {
        let before = text[..at].chars().next_back();
        if before.is_some_and(|c| name_char(c) || c == '@') {
            continue;
        }
        let rest = &text[at + 1..];
        let end = rest.find(|c| !name_char(c)).unwrap_or(rest.len());
        let mut name = rest[..end].to_ascii_lowercase();
        while name.len() >= 3 {
            if known.contains(&name.as_str()) {
                out.push((at..at + 1 + name.len(), SpanKind::Mention));
                break;
            }
            if name.pop() != Some('.') {
                break;
            }
        }
    }
}

/// Sıralı ve çakışmayan aralıklar.
pub fn spans(text: &str, known: &[&str]) -> Vec<(Range<usize>, SpanKind)> {
    let mut out = Vec::new();
    link_spans(text, &mut out);
    let mut mentions = Vec::new();
    mention_spans(text, known, &mut mentions);
    mentions.retain(|(m, _)| {
        out.iter()
            .all(|(l, _)| m.end <= l.start || m.start >= l.end)
    });
    out.extend(mentions);
    out.sort_by_key(|(r, _)| r.start);
    out
}

pub fn mentions(text: &str, username: &str) -> bool {
    let mut out = Vec::new();
    mention_spans(text, &[username], &mut out);
    !out.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_web_only_and_drop_trailing_punctuation() {
        let text =
            "bak: https://example.com/a?b=1. ve file:///etc javascript:alert(1) (http://x.io)";
        let found: Vec<&str> = spans(text, &[])
            .iter()
            .map(|(r, _)| &text[r.clone()])
            .collect();
        assert_eq!(found, ["https://example.com/a?b=1", "http://x.io"]);
    }

    #[test]
    fn mentions_ignore_email_addresses_and_unknown_names() {
        assert!(mentions("selam @deniz.", "deniz"));
        assert!(!mentions("a@deniz.example", "deniz"));
        assert!(!mentions("@denizhan", "deniz"));
        assert_eq!(spans("@kimse", &["deniz"]), []);
    }
}
