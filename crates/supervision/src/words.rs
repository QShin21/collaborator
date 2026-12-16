//! Telling whether two short texts say the same thing in different words.
//!
//! Chinese, Japanese and Korean text is compared by pairs of neighbouring characters, other text
//! by words. Character pairs alone would not do: any two English sentences share most of theirs.

use collab_core::text::{normalize, one_line, truncate_chars};
use std::collections::BTreeSet;

/// Two sentences that share this much of the shorter one's wording say the same thing. Two
/// different steps on one subject share about a quarter, the same step reworded about half.
const SAME_FROM: f64 = 0.4;
/// Sentences with fewer tokens than this are only the same when they are equal.
const MIN_TOKENS: usize = 3;

const COMMON_WORDS: [&str; 32] = [
    "the", "and", "for", "that", "this", "with", "you", "not", "are", "was", "but", "have", "from", "will", "can", "all", "any", "its", "should", "would",
    "could", "then", "than", "into", "when", "what", "which", "there", "their", "them", "does", "has",
];

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}' | '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}')
}

pub(crate) fn tokens(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut word = String::new();
    let mut previous: Option<char> = None;
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() && !is_cjk(c) {
            word.extend(c.to_lowercase());
            previous = None;
            continue;
        }
        if word.chars().count() >= 3 && !COMMON_WORDS.contains(&word.as_str()) {
            out.insert(std::mem::take(&mut word));
        }
        word.clear();
        if is_cjk(c) {
            if let Some(before) = previous {
                out.insert([before, c].iter().collect());
            }
            previous = Some(c);
        } else {
            previous = None;
        }
    }
    out
}

/// How much of the shorter text's wording is found in the other one, from 0 to 1. Texts with
/// fewer than `min_tokens` tokens resemble nothing.
pub(crate) fn overlap(a: &BTreeSet<String>, b: &BTreeSet<String>, min_tokens: usize) -> f64 {
    let smaller = a.len().min(b.len());
    if smaller < min_tokens.max(1) {
        return 0.0;
    }
    a.intersection(b).count() as f64 / smaller as f64
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    normalize(a) == normalize(b) || overlap(&tokens(a), &tokens(b), MIN_TOKENS) >= SAME_FROM
}

/// The first of every group of items that say the same thing, at most `max` of them.
pub(crate) fn distinct(items: impl IntoIterator<Item = String>, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !item.is_empty() && !out.iter().any(|kept| same(kept, &item)) {
            out.push(item);
        }
    }
    out.truncate(max);
    out
}

/// One line of at most `max` characters, for model output that is stored and shown.
pub(crate) fn clean(text: &str, max: usize) -> String {
    truncate_chars(&one_line(text), max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_step_in_other_words_is_recognised_in_both_scripts() {
        assert!(same("先跑一遍重复导入的测试，确认没有重复行", "运行重复导入测试，确认不产生重复行"));
        assert!(!same("先跑一遍重复导入的测试，确认没有重复行", "把游标表的迁移脚本补上，并说明怎么回滚"));
        assert!(!same("先跑一遍重复导入的测试，确认没有重复行", "给重复导入加一个唯一索引，防止重复行"), "the same subject is not the same step");
        assert!(same(
            "Run the duplicate import test and confirm no duplicate rows appear",
            "Confirm that the duplicate import test produces no duplicate rows"
        ));
        assert!(!same(
            "Run the duplicate import test and confirm no duplicate rows appear",
            "Write the migration script for the cursor table and explain the rollback"
        ));
        // Short texts are only the same when they are equal, whatever the punctuation.
        assert!(same("继续。", "继续") && !same("继续", "好的"));
        assert_eq!(tokens("重试 retry_count，the limit"), BTreeSet::from(["重试".to_string(), "retry".into(), "count".into(), "limit".into()]));
    }

    #[test]
    fn distinct_keeps_the_first_wording_and_clean_keeps_one_line() {
        let items = ["补上重复导入的测试".to_string(), String::new(), "把重复导入的测试补上".into(), "更新文档".into(), "写迁移脚本".into()];
        assert_eq!(distinct(items, 2), ["补上重复导入的测试", "更新文档"]);
        assert_eq!(clean("第一行\n  第二行很长很长", 6), "第一行 第…");
    }
}
