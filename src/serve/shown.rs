//! The one way an answer becomes text for the page: no control or direction character goes out, each shows as the
//! same sign as in the present viewer. Git's names, messages and file contents may hold any of them.
use serde_json::Value;

/// These fields hold several lines or the content of a file: a tab stays, in a message also the line break.
const WITH_TABS: [&str; 3] = ["message", "description", "text"];

pub(super) fn json<T: serde::Serialize>(found: &T) -> serde_json::Result<String> {
    let mut value = serde_json::to_value(found)?;
    clean(&mut value, "");
    serde_json::to_string(&value)
}

fn clean(value: &mut Value, field: &str) {
    match value {
        Value::String(text) if text.chars().any(hidden) => {
            let tabs = WITH_TABS.contains(&field);
            let lines = tabs && field != "text";
            *text = text
                .replace("\r\n", "\n")
                .chars()
                .map(|c| match c {
                    '\t' if tabs => c,
                    '\n' if lines => c,
                    c if hidden(c) => '\u{fffd}',
                    c => c,
                })
                .collect();
        }
        Value::Array(list) => list.iter_mut().for_each(|one| clean(one, field)),
        Value::Object(map) => map.iter_mut().for_each(|(key, one)| clean(one, key)),
        _ => {}
    }
}

/// C0 and C1 controls, line and paragraph separators, and the characters that turn the direction of text.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}
