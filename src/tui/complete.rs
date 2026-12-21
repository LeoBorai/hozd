//! Path suggestions for the schema file input.

use std::path::{Path, PathBuf};

/// File extensions a schema can have; other files are not suggested.
const SCHEMA_EXTENSIONS: [&str; 4] = ["proto", "bin", "pb", "desc"];

/// Most suggestions kept for one input.
const LIMIT: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Suggestion {
    /// The whole input once accepted: the typed directory part plus the entry, with a
    /// trailing `/` for directories.
    pub text: String,
    pub dir: bool,
    /// Shown beside the item (variables: where it comes from and its value).
    pub detail: String,
    /// Character positions of `text` that matched what was typed.
    pub matched: Vec<usize>,
}

/// Matches `typed` as a case-insensitive subsequence of `name`: the rank (prefix matches
/// first, then tighter, then earlier) and the matched character positions.
pub fn fuzzy(typed: &str, name: &str) -> Option<((bool, usize, usize), Vec<usize>)> {
    let wanted: Vec<char> = typed.chars().flat_map(char::to_lowercase).collect();
    if wanted.is_empty() {
        return Some(((false, 0, 0), Vec::new()));
    }
    let mut matched = Vec::with_capacity(wanted.len());
    let mut next = 0;
    for (i, c) in name.chars().enumerate() {
        if next < wanted.len() && c.to_lowercase().next() == Some(wanted[next]) {
            matched.push(i);
            next += 1;
        }
    }
    if next < wanted.len() {
        return None;
    }
    let (first, last) = (matched[0], matched[matched.len() - 1]);
    Some(((first != 0, last - first, first), matched))
}

/// The directories and schema files that continue `typed`, directories first. `~/` is
/// understood; the suggestions keep the form the user typed.
pub fn complete(typed: &str) -> Vec<Suggestion> {
    complete_matching(typed, |name| {
        Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| SCHEMA_EXTENSIONS.contains(&ext))
    })
}

/// Like [`complete`] but suggests every file, for the `@file` inputs of a request body.
pub fn complete_files(typed: &str) -> Vec<Suggestion> {
    complete_matching(typed, |_| true)
}

fn complete_matching(typed: &str, wanted: impl Fn(&str) -> bool) -> Vec<Suggestion> {
    let (dir_part, prefix) = match typed.rfind('/') {
        Some(i) => typed.split_at(i + 1),
        None => ("", typed),
    };
    let Ok(entries) = std::fs::read_dir(expand(dir_part)) else {
        return Vec::new();
    };
    let show_hidden = prefix.starts_with('.');
    let mut found: Vec<Suggestion> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with(prefix) || (name.starts_with('.') && !show_hidden) {
                return None;
            }
            // `is_dir` follows symlinks, so a link to a directory is one too
            if entry.path().is_dir() {
                return Some(Suggestion {
                    text: format!("{dir_part}{name}/"),
                    dir: true,
                    ..Suggestion::default()
                });
            }
            wanted(&name).then(|| Suggestion {
                text: format!("{dir_part}{name}"),
                dir: false,
                ..Suggestion::default()
            })
        })
        .collect();
    found.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.text.cmp(&b.text)));
    found.truncate(LIMIT);
    found
}

fn expand(dir_part: &str) -> PathBuf {
    if dir_part.is_empty() {
        return PathBuf::from(".");
    }
    expand_home(dir_part)
}

pub use crate::client::expand_home;

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(found: &[Suggestion]) -> Vec<&str> {
        found.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn fuzzy_matches_subsequences_and_ranks_prefixes_first() {
        let (prefix_rank, m) = fuzzy("us", "user_id").unwrap();
        assert_eq!(m, [0, 1]);
        let (inner_rank, m) = fuzzy("id", "user_id").unwrap();
        assert_eq!(m, [5, 6]);
        assert!(prefix_rank < inner_rank);
        assert!(fuzzy("xyz", "user_id").is_none());
        assert_eq!(fuzzy("", "a").unwrap().1, Vec::<usize>::new());
    }

    #[test]
    fn every_file_is_suggested_by_complete_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        for file in ["a.png", "b.txt"] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        assert_eq!(
            texts(&complete_files(&format!("{root}/"))),
            [format!("{root}/a.png"), format!("{root}/b.txt")]
        );
    }

    #[test]
    fn a_leading_tilde_is_the_home_directory() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home("~/a/b.proto"), home.join("a/b.proto"));
        assert_eq!(expand_home("~x/a"), PathBuf::from("~x/a"));
        assert_eq!(expand_home("a/~/b"), PathBuf::from("a/~/b"));
    }

    #[test]
    fn suggests_directories_first_then_schema_files_matching_the_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        for file in ["demo.proto", "data.bin", "notes.txt", ".hidden.proto"] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        std::fs::create_dir(dir.path().join("deps")).unwrap();

        let all = complete(&format!("{root}/"));
        assert_eq!(
            texts(&all),
            [
                format!("{root}/deps/"),
                format!("{root}/data.bin"),
                format!("{root}/demo.proto"),
            ]
        );
        assert!(all[0].dir && !all[1].dir);

        let de = complete(&format!("{root}/de"));
        assert_eq!(
            texts(&de),
            [format!("{root}/deps/"), format!("{root}/demo.proto")]
        );
        assert_eq!(
            texts(&complete(&format!("{root}/."))),
            [format!("{root}/.hidden.proto")]
        );
        assert!(complete(&format!("{root}/zzz")).is_empty());
        assert!(complete("/definitely/not/here/x").is_empty());
    }
}
