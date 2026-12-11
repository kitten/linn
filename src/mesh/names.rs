//! Optional display metadata; endpoint keys remain authoritative.
//! @ref LLP 0008#peer-names
use std::collections::BTreeMap;

pub type Names = BTreeMap<String, String>;
const MAX_BYTES: usize = 128;

pub fn valid(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= MAX_BYTES
        && !name.chars().any(|c| {
            use unicode_general_category::{GeneralCategory, get_general_category};
            c.is_control()
                || matches!(
                    get_general_category(c),
                    GeneralCategory::Format
                        | GeneralCategory::LineSeparator
                        | GeneralCategory::ParagraphSeparator
                )
        })
}
