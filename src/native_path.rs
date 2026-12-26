//! Lossless local path transport; UTF-8 paths retain the lifecycle wire format.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(untagged)]
enum Encoded {
    Text(String),
    Native(OsString),
}
impl Encoded {
    fn path(self) -> PathBuf {
        match self {
            Self::Text(path) => path.into(),
            Self::Native(path) => path.into(),
        }
    }
}
struct Borrowed<'a>(&'a Path);
impl Serialize for Borrowed<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.to_str() {
            Some(text) => text.serialize(serializer),
            None => self.0.as_os_str().serialize(serializer),
        }
    }
}
pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    Borrowed(path).serialize(serializer)
}
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
    Ok(Encoded::deserialize(deserializer)?.path())
}
pub mod optional {
    use super::*;
    pub fn serialize<S: Serializer>(
        path: &Option<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        path.as_deref().map(Borrowed).serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<PathBuf>, D::Error> {
        Ok(Option::<Encoded>::deserialize(deserializer)?.map(Encoded::path))
    }
}

// Only Git-derived text uses slash separators. Keep the native path for
// filesystem access, IPC, and checking membership in the active worktree.
pub(crate) fn git_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(unix)]
    {
        text.into_owned()
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut s = text.replace('\\', "/");
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            match prefix.kind() {
                Prefix::VerbatimDisk(_) => s.replace_range(..4, ""),
                Prefix::VerbatimUNC(..) => s.replace_range(..8, "//"),
                _ => {}
            }
        }
        s
    }
}

pub(crate) fn source_text(path: &Path, repository: Option<&Path>) -> String {
    match repository.and_then(|root| path.strip_prefix(root).ok()) {
        Some(relative) => git_path(relative),
        None => path.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn git_metadata_uses_git_spelling_only_inside_the_checkout() {
        let root = Path::new(r"\\?\C:\repo 雪");
        let doc = root.join(r"nested\file.md");
        assert_eq!(git_path(root), "C:/repo 雪");
        assert_eq!(
            git_path(Path::new(r"\\?\UNC\host\share\repo")),
            "//host/share/repo"
        );
        assert_eq!(source_text(&doc, Some(root)), "nested/file.md");
        assert_eq!(source_text(&doc, None), doc.to_string_lossy());
    }

    #[test]
    #[cfg(unix)]
    fn literal_backslashes_in_unix_names_survive() {
        assert_eq!(
            git_path(Path::new(r"nested/file\name.md")),
            r"nested/file\name.md"
        );
    }
}
