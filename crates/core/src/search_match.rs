use ib_pinyin::{
    matcher::PinyinMatcher,
    pinyin::{PinyinData, PinyinNotation},
};
use std::sync::OnceLock;

/// Shared lazily-initialized pinyin dictionary (loaded once per process).
fn pinyin_data() -> &'static PinyinData {
    static DATA: OnceLock<PinyinData> = OnceLock::new();
    DATA.get_or_init(|| PinyinData::new(PinyinNotation::Ascii | PinyinNotation::AsciiFirstLetter))
}

/// Reusable query matcher built once per filter pass.
pub struct QueryMatcher<'a> {
    raw_lower: &'a str,
    pinyin: Option<PinyinMatcher<'a>>,
}

impl<'a> QueryMatcher<'a> {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.raw_lower.is_empty()
    }

    #[inline]
    pub fn is_match(&self, haystack: &str) -> bool {
        if self.raw_lower.is_empty() {
            return true;
        }
        // Fast path: case-insensitive plain substring match (exact Hanzi / ASCII / English).
        if haystack.to_lowercase().contains(self.raw_lower) {
            return true;
        }
        // Fallback: pure-Rust pinyin match (full pinyin, initials, heteronyms, mixed Hanzi+pinyin).
        match &self.pinyin {
            Some(matcher) => matcher.is_match(haystack),
            None => false,
        }
    }
}

/// Build a reusable `QueryMatcher` on the stack for a single query string so filtering
/// hundreds of items only compiles the pinyin matcher once.
pub fn with_query_matcher<R>(query: &str, f: impl FnOnce(&QueryMatcher<'_>) -> R) -> R {
    let raw_lower = query.trim().to_lowercase();
    let pinyin = if !raw_lower.is_empty() && raw_lower.bytes().any(|b| b.is_ascii_alphabetic()) {
        Some(
            PinyinMatcher::builder(raw_lower.as_str())
                .pinyin_notations(PinyinNotation::Ascii | PinyinNotation::AsciiFirstLetter)
                .pinyin_data(pinyin_data())
                .build(),
        )
    } else {
        None
    };
    let matcher = QueryMatcher {
        raw_lower: &raw_lower,
        pinyin,
    };
    f(&matcher)
}

/// Convenience one-shot matcher:
/// - Empty query -> `true`
/// - Case-insensitive plain substring match fast path
/// - Pure-Rust `ib-pinyin` full pinyin / initials / heteronym / mixed Hanzi+pinyin match
pub fn matches_query(haystack: &str, query: &str) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    with_query_matcher(query, |m| m.is_match(haystack))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_matches_everything() {
        assert!(matches_query("晴天", ""));
        assert!(matches_query("晴天", "   "));
        assert!(matches_query("", ""));
    }

    #[test]
    fn exact_hanzi_and_case_insensitive_ascii() {
        assert!(matches_query("晴天", "晴"));
        assert!(matches_query("晴天", "晴天"));
        assert!(matches_query("Bohemian Rhapsody", "bohemian"));
        assert!(matches_query("Bohemian Rhapsody", "RHAPSODY"));
        assert!(!matches_query("晴天", "雨天"));
        assert!(!matches_query("Bohemian Rhapsody", "nirvana"));
    }

    #[test]
    fn full_pinyin_initials_mixed_and_heteronyms() {
        // Full pinyin
        assert!(matches_query("晴天", "qingtian"));
        assert!(matches_query("晴天", "qing"));
        assert!(matches_query("周杰伦", "zhoujielun"));
        assert!(matches_query("晴天", "QINGTIAN"));
        // Initials
        assert!(matches_query("晴天", "qt"));
        assert!(matches_query("陈奕迅", "cyx"));
        assert!(matches_query("陈奕迅", "CYX"));
        // Mixed Hanzi + pinyin
        assert!(matches_query("晴天", "晴t"));
        assert!(matches_query("稻香", "dao香"));
        // Heteronym / polyphone (重庆: chongqing / cq; 音乐: yinyue / yy; 银行: yinhang / yh)
        assert!(matches_query("重庆", "chongqing"));
        assert!(matches_query("重庆", "cq"));
        assert!(matches_query("音乐", "yinyue"));
        assert!(matches_query("音乐", "yy"));
        // Non-match
        assert!(!matches_query("晴天", "yutian"));
        assert!(!matches_query("陈奕迅", "zjl"));
    }
}
