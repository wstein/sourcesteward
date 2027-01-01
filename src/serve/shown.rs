//! The one way an answer becomes text for the page: no control or direction character goes out, each shows as the
//! same sign as in the present viewer. Git's names, messages and file contents may hold any of them.
use serde_json::Value;

/// These fields hold several lines or the content of a file: a tab stays, in a message also the line break.
const WITH_TABS: [&str; 4] = ["body", "message", "description", "text"];

pub(super) fn json<T: serde::Serialize>(found: &T) -> serde_json::Result<String> {
    let mut value = serde_json::to_value(found)?;
    clean(&mut value, "");
    serde_json::to_string(&value)
}

/// What a copy button puts on the clipboard keeps the real name, so that it still works. With a control character
/// in it nothing is offered: pasted into a terminal it could do something else.
pub(super) fn copyable(text: &str) -> Option<String> {
    (!text.chars().any(char::is_control)).then(|| text.to_owned())
}

/// Sent as they are, for the clipboard only; the page shows the cleaned field beside them.
const AS_THEY_ARE: [&str; 2] = ["checkout_copy", "command_copy"];

fn clean(value: &mut Value, field: &str) {
    match value {
        Value::String(text) if !AS_THEY_ARE.contains(&field) && text.chars().any(hidden) => {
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
pub(super) fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_clipboard_gets_the_real_name_and_never_a_control_character() {
        let name = "di\u{202e}r";
        let copy = super::copyable(name);
        assert_eq!(copy.as_deref(), Some(name));
        assert_eq!(super::copyable("be\u{7}ll"), None);
        let text =
            super::json(&serde_json::json!({"checkout": name, "checkout_copy": copy})).unwrap();
        let found: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(found["checkout"], "di\u{fffd}r");
        assert_eq!(found["checkout_copy"], name);
    }
}
