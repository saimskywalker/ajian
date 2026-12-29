//! What every reader of metadata promises about its answers.

use ajian_formats::{Format, Metadata, Stamp};

/// The format with this extension.
pub fn format(extension: &str) -> &'static dyn Format {
    let mut all = ajian_formats::all().iter();
    *all.find(|f| f.extension() == extension).expect("a known format")
}

pub fn check(meta: &Metadata) {
    for stamp in [meta.taken, meta.created, meta.modified].into_iter().flatten() {
        date(&stamp);
    }
    for text in [&meta.device, &meta.title, &meta.author].into_iter().flatten() {
        assert!(!text.is_empty() && text.len() <= 4096, "{text:?}");
        assert!(!text.chars().any(char::is_control), "{text:?}");
    }
}

fn date(stamp: &Stamp) {
    let [year, month, day, hour, minute, second] = stamp.civil();
    assert!((1990..2038).contains(&year), "{stamp:?}");
    assert!((1..=12).contains(&month) && (1..=31).contains(&day), "{stamp:?}");
    assert!(hour < 24 && minute < 60 && second < 60, "{stamp:?}");
    assert!(stamp.millis.is_none_or(|m| m < 1000), "{stamp:?}");
    assert!(stamp.offset.is_none_or(|o| o.abs() <= 14 * 60), "{stamp:?}");
}
