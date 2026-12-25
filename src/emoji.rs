//! `/emoji`: find an emoji by its name or GitHub shortcode ("tada", "joy").

const COMMON: &str = "😂 ❤️ 😭 🔥 👍 🙏 😍 ✨ 🎉 💀 😅 🥺 😊 🤔 👀 💯 🤝 😎 🚀 ✅ ❌ ⚠️ 💡 👏 🙌 😴 🤯 🫡 💪 😢";

/// (emoji, name, shortcode), best first. An empty `q` lists common ones.
pub fn search(q: &str, limit: usize) -> Vec<(&'static str, &'static str, &'static str)> {
    let q = q.trim().trim_matches(':').to_lowercase().replace('_', " ");
    let mut hits: Vec<(u8, &emojis::Emoji)> = if q.is_empty() {
        COMMON.split(' ').filter_map(emojis::get).map(|e| (0, e)).collect()
    } else {
        emojis::iter().filter_map(|e| rank(e, &q).map(|r| (r, e))).collect()
    };
    hits.sort_by_key(|h| h.0);
    hits.into_iter().take(limit).map(|(_, e)| (e.as_str(), e.name(), e.shortcode().unwrap_or(""))).collect()
}

fn rank(e: &emojis::Emoji, q: &str) -> Option<u8> {
    let names: Vec<String> = std::iter::once(e.name().to_lowercase()).chain(e.shortcodes().map(|s| s.replace('_', " "))).collect();
    if names.iter().any(|n| n == q) {
        return Some(0);
    }
    let words = || names.iter().flat_map(|n| n.split(|c: char| !c.is_alphanumeric()));
    if q.split(' ').all(|t| words().any(|w| w == t)) {
        return Some(1);
    }
    q.split(' ').all(|t| words().any(|w| w.starts_with(t))).then_some(2)
}

#[cfg(test)]
#[test]
fn finds_emoji() {
    assert_eq!(search("tada", 5)[0].0, "🎉");
    assert_eq!(search(":joy:", 5)[0].0, "😂");
    assert_eq!(search("fire", 5)[0].0, "🔥");
    assert!(search("red hea", 5).iter().any(|e| e.0 == "❤️"));
    assert_eq!(search("", 99).len(), COMMON.split(' ').count(), "every common one is known");
    assert!(search("zzzz", 5).is_empty());
}
