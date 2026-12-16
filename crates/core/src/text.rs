//! Text helpers that are safe on multi-byte (Chinese) text.

/// Cut `s` to at most `max_chars` characters, appending `…` when something was removed.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

/// Keep the head and the tail of a long text and say how much was left out in the middle.
/// Used for command output, where the beginning (what ran) and the end (how it ended) matter most.
pub fn head_tail(s: &str, head_chars: usize, tail_chars: usize) -> String {
    let total = s.chars().count();
    if total <= head_chars + tail_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(head_chars).collect();
    let tail: String = s.chars().skip(total - tail_chars).collect();
    let omitted = total - head_chars - tail_chars;
    format!("{head}\n…（中间省略 {omitted} 个字符）…\n{tail}")
}

/// A rough token estimate that does not need a tokenizer.
///
/// CJK characters count as one token each; everything else counts as one token per four bytes.
/// It over-estimates slightly on purpose: it is used to stay inside budgets, not for billing.
pub fn estimate_tokens(s: &str) -> usize {
    let mut cjk = 0usize;
    let mut other_bytes = 0usize;
    for c in s.chars() {
        if is_cjk(c) {
            cjk += 1;
        } else {
            other_bytes += c.len_utf8();
        }
    }
    cjk + other_bytes.div_ceil(4)
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF      // Hiragana, Katakana
        | 0x3400..=0x4DBF    // CJK Extension A
        | 0x4E00..=0x9FFF    // CJK Unified Ideographs
        | 0xAC00..=0xD7AF    // Hangul
        | 0xF900..=0xFAFF    // CJK Compatibility Ideographs
        | 0xFF00..=0xFFEF    // Full-width forms
        | 0x20000..=0x2FA1F  // CJK Extensions B..F
    )
}

/// Collapse whitespace and lowercase, for comparing two pieces of text loosely.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() || is_ignorable_punct(c) {
            continue;
        }
        for l in c.to_lowercase() {
            out.push(l);
        }
    }
    out
}

fn is_ignorable_punct(c: char) -> bool {
    matches!(
        c,
        ',' | '.'
            | ';'
            | ':'
            | '!'
            | '?'
            | '"'
            | '\''
            | '`'
            | '('
            | ')'
            | '['
            | ']'
            | '，'
            | '。'
            | '；'
            | '：'
            | '！'
            | '？'
            | '、'
            | '“'
            | '”'
            | '‘'
            | '’'
            | '（'
            | '）'
            | '【'
            | '】'
            | '《'
            | '》'
            | '-'
            | '—'
            | '_'
            | '*'
    )
}

/// Similarity of two texts in `[0, 1]`: Jaccard overlap of their character bigrams after
/// normalization. Cheap, language-independent, and good enough to tell whether two reviewers
/// proposed the same next step in different words.
pub fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (bigrams(&normalize(a)), bigrams(&normalize(b)));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.iter().filter(|g| b.contains(*g)).count();
    let union = a.len() + b.len() - inter;
    inter as f64 / union as f64
}

fn bigrams(s: &str) -> std::collections::BTreeSet<(char, char)> {
    let chars: Vec<char> = s.chars().collect();
    chars.windows(2).map(|w| (w[0], w[1])).collect()
}

/// Remove URLs that do not already appear in `allowed_source`.
///
/// Text that goes back to the assistant is assembled from model output. A reviewer model that
/// was tricked by something in the conversation could try to smuggle a link in; links that the
/// conversation itself never contained are replaced with a marker.
pub fn strip_unknown_urls(text: &str, allowed_source: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = find_url_start(rest) {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail
            .char_indices()
            .find(|(_, c)| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | '）' | '，' | '。' | '、' | '；'))
            .map(|(i, _)| i)
            .unwrap_or(tail.len());
        let url = &tail[..end];
        if allowed_source.contains(url.trim_end_matches(['.', ',', ';', ':'])) {
            out.push_str(url);
        } else {
            out.push_str("[链接已移除]");
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn find_url_start(s: &str) -> Option<usize> {
    let lower = s.to_ascii_lowercase();
    match (lower.find("http://"), lower.find("https://")) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Turn any run of whitespace (including newlines) into a single space and trim.
/// Used where a model-written value must stay on one line of a template.
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate_chars("你好世界", 10), "你好世界");
        assert_eq!(truncate_chars("你好世界再见", 4), "你好世…");
        assert_eq!(truncate_chars("abc", 0), "…");
    }

    #[test]
    fn head_tail_keeps_both_ends() {
        let s = "a".repeat(50) + &"b".repeat(50);
        let cut = head_tail(&s, 5, 5);
        assert!(cut.starts_with("aaaaa\n"));
        assert!(cut.ends_with("\nbbbbb"));
        assert!(cut.contains("省略 90 个字符"));
        assert_eq!(head_tail("short", 5, 5), "short");
    }

    #[test]
    fn token_estimate_counts_cjk_per_char() {
        assert_eq!(estimate_tokens("你好"), 2);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("你好 abcd efgh"), 2 + 10usize.div_ceil(4));
        assert_eq!(estimate_tokens(""), 0);
    }

    #[test]
    fn similar_sentences_score_high_and_different_ones_low() {
        let a = "先写“重复导入”的测试，确认同一文件导两次行数不变";
        let b = "先写重复导入的测试，确认同一个文件导两次行数不变。";
        let c = "把查询改成走索引，减少全表扫描";
        assert!(similarity(a, b) > 0.7, "{}", similarity(a, b));
        assert!(similarity(a, c) < 0.2, "{}", similarity(a, c));
        assert_eq!(similarity("", "x"), 0.0);
    }

    #[test]
    fn unknown_urls_are_removed_known_ones_kept() {
        let convo = "see https://example.com/docs for details";
        let text = "读 https://example.com/docs。然后访问 https://evil.test/x?y=1 ，完成";
        let cleaned = strip_unknown_urls(text, convo);
        assert!(cleaned.contains("https://example.com/docs"));
        assert!(!cleaned.contains("evil.test"));
        assert!(cleaned.contains("[链接已移除]"));
        assert!(cleaned.ends_with("，完成"));
    }

    #[test]
    fn one_line_flattens_whitespace() {
        assert_eq!(one_line("  a\n\n b\t c "), "a b c");
    }
}
