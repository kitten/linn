//! Optional display metadata; endpoint keys remain authoritative.
//! @ref LLP 0008#peer-names
use serde::{Deserialize, Deserializer};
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

pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) if valid(&s) => Some(s),
        _ => None,
    })
}

pub(crate) fn deserialize_map<'de, D: Deserializer<'de>>(d: D) -> Result<Names, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    let Some(values) = value
        .as_object()
        .filter(|values| values.len() <= super::membership::MAX_MEMBERS)
    else {
        return Ok(Names::new());
    };
    Ok(values
        .iter()
        .filter_map(|(id, value)| {
            let name = value.as_str()?;
            (super::membership::unhex::<32>(id).is_ok() && valid(name))
                .then(|| (id.clone(), name.to_owned()))
        })
        .collect())
}

#[cfg(windows)]
pub(crate) fn local() -> Option<String> {
    use windows_sys::Win32::System::WindowsProgramming::{GetComputerNameW, GetUserNameW};
    let mut user = [0; 257];
    let mut host = [0; 256];
    let mut u = user.len() as u32;
    let mut h = host.len() as u32;
    if unsafe {
        GetUserNameW(user.as_mut_ptr(), &mut u) == 0
            || GetComputerNameW(host.as_mut_ptr(), &mut h) == 0
    } || u <= 1
        || h == 0
    {
        return None;
    }
    let name = format!(
        "{}@{}",
        String::from_utf16(&user[..u as usize - 1]).ok()?,
        String::from_utf16(&host[..h as usize]).ok()?
    );
    valid(&name).then_some(name)
}
#[cfg(unix)]
pub(crate) fn local() -> Option<String> {
    // Use the effective account, including under sudo and headless daemons.
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = vec![0u8; 16384];
    let mut host = [0 as libc::c_char; 256];
    unsafe {
        if libc::getpwuid_r(
            libc::geteuid(),
            entry.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        ) != 0
            || result.is_null()
            || libc::gethostname(host.as_mut_ptr(), host.len()) != 0
            || !host.contains(&0)
        {
            return None;
        }
        let user = std::ffi::CStr::from_ptr((*result).pw_name).to_str().ok()?;
        let hostname = std::ffi::CStr::from_ptr(host.as_ptr())
            .to_str()
            .ok()?
            .split('.')
            .next()?;
        if user.is_empty() || hostname.is_empty() {
            return None;
        }
        let name = format!("{user}@{hostname}");
        valid(&name).then_some(name)
    }
}

/// Collision groups use the whole known membership, independent of output filters.
pub fn label(peer: &str, names: &Names) -> Option<String> {
    let name = names.get(peer).filter(|s| valid(s))?;
    let others: Vec<_> = names
        .iter()
        .filter(|(id, n)| id.as_str() != peer && *n == name)
        .map(|(id, _)| id)
        .collect();
    if others.is_empty() {
        return Some(name.clone());
    }
    let prefix = |id: &str, width| id.chars().take(width).collect::<String>();
    let length = peer.chars().count();
    let mut width = 4.min(length);
    while width < length
        && others
            .iter()
            .any(|id| prefix(id, width) == prefix(peer, width))
    {
        width += 1;
    }
    Some(format!(
        "{name} ({})",
        prefix(peer, width).to_ascii_uppercase()
    ))
}

pub fn reference(peer: &str, names: &Names) -> String {
    label(peer, names).map_or_else(|| peer.to_owned(), |name| format!("{name} ({peer})"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collisions_extend_and_invalid_names_are_not_rendered() {
        let mut names = Names::from([
            ("a3f90a".into(), "agent@macbook".into()),
            ("a3f91b".into(), "agent@macbook".into()),
        ]);
        assert_eq!(
            label("a3f90a", &names).as_deref(),
            Some("agent@macbook (A3F90)")
        );
        names.remove("a3f91b");
        assert_eq!(label("a3f90a", &names).as_deref(), Some("agent@macbook"));
        for name in ["", "a\n", "a\u{1b}[31m", "a\u{202e}b"] {
            assert!(!valid(name));
        }
        assert!(!valid(&"a".repeat(129)));
        assert_eq!(label("missing", &names), None);
    }
}
