//! Input rules shared by every caller, without a repository handle.
pub fn title(input: &str) -> Result<&str, &'static str> {
    if input.chars().any(char::is_control) {
        return Err("control character in Task title");
    }
    let title = input.trim();
    if title.is_empty() {
        return Err("missing Task title");
    }
    Ok(title)
}

pub fn choose<T: Copy + Eq>(
    streams: &[(&str, T)],
    target: Option<&str>,
    default: Option<T>,
) -> Result<T, String> {
    if target.is_none() && default.is_none() && streams.len() == 1 {
        return Ok(streams[0].1);
    }
    let mut matches = streams
        .iter()
        .filter(|(name, id)| target.map_or(Some(*id) == default, |wanted| wanted == *name));
    if let (Some((_, id)), None) = (matches.next(), matches.next()) {
        return Ok(*id);
    }
    let names = streams
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "choose a unique Stream with --into (registered: {names})"
    ))
}
