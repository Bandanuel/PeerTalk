//! The language is selected before the database and network are opened.
#![allow(dead_code)]
use std::sync::atomic::{AtomicBool, Ordering};
static RU: AtomicBool = AtomicBool::new(true);
pub fn set(ru: bool) {
    RU.store(ru, Ordering::Relaxed);
}
pub fn ru() -> bool {
    RU.load(Ordering::Relaxed)
}
pub fn choose(saved: Option<&str>, system: &str) -> bool {
    match saved {
        Some("ru") => true,
        Some("en") => false,
        _ => system
            .split(['-', '_'])
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case("ru")),
    }
}
include!("catalog.inc");
pub fn t(key: &'static str) -> &'static str {
    match pair(key) {
        Some((en, russian)) => {
            if ru() {
                russian
            } else {
                en
            }
        }
        None => key,
    }
}
pub fn placeholder(name: &str) -> bool {
    matches!(name, "My profile" | "Мой профиль")
}
// Never forward OS errors or paths to notifications.
pub fn safe_error(text: &str) -> bool {
    if text.is_empty() || text.len() > 480 || text.contains(['\n', '\\', '/']) {
        return false;
    }
    include_str!("../locales/messages.tsv").lines().any(|line| {
        line.split('\t').skip(1).any(|s| {
            s == text
                || s.split_once('{').is_some_and(|(prefix, _)| {
                    prefix.len() > 10
                        && text.starts_with(prefix)
                        && (s.contains("{pos}") || s.contains("56 "))
                })
        })
    })
}
