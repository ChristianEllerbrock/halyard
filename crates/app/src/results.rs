//! What a research project has found so far: its topics, each a folder at the top of the
//! project with the files that `orch_runtime`'s research rules name.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Report,
    Data,
    Sources,
    /// What is researched, and where.
    Question,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultFile {
    pub kind: Kind,
    pub label: String,
    /// Relative to the project, with `/` separators.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    /// The folder's name.
    pub name: String,
    pub files: Vec<ResultFile>,
}

/// The topics in the project folder `root`, by name. Reads the disk.
pub fn topics(root: &Path) -> Vec<Topic> {
    let mut topics: Vec<Topic> = names(root, true)
        .into_iter()
        .filter_map(|name| topic(root, name))
        .collect();
    topics.sort_by_key(|t| t.name.to_lowercase());
    topics
}

/// The folders (or files) in `dir`, without hidden ones.
fn names(dir: &Path, folders: bool) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_type()
                .is_ok_and(|t| if folders { t.is_dir() } else { t.is_file() })
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect()
}

/// A folder with a `topic.md` or `report.md` is a topic.
fn topic(root: &Path, name: String) -> Option<Topic> {
    let dir = root.join(&name);
    let file = |kind, label: &str, file: &str| {
        dir.join(file).is_file().then(|| ResultFile {
            kind,
            label: label.to_string(),
            path: format!("{name}/{file}"),
        })
    };
    let report = file(Kind::Report, "Report", "report.md");
    let question = file(Kind::Question, "Question", "topic.md");
    if report.is_none() && question.is_none() {
        return None;
    }
    let mut data: Vec<String> = names(&dir.join("data"), false)
        .into_iter()
        .filter(|n| crate::table_data::may_be_table(n))
        .collect();
    data.sort_by_key(|n| n.to_lowercase());
    let files = report
        .into_iter()
        .chain(data.into_iter().map(|n| ResultFile {
            kind: Kind::Data,
            path: format!("{name}/data/{n}"),
            label: n,
        }))
        .chain(file(Kind::Sources, "Sources", "sources.csv"))
        .chain(question)
        .collect();
    Some(Topic { name, files })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_are_folders_with_a_question_or_report() {
        let root = std::env::temp_dir().join(format!("halyard-results-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for f in [
            "town/topic.md",
            "town/report.md",
            "town/sources.csv",
            "town/data/taxes.json",
            "town/data/Debt.json",
            "town/data/page.html",
            "Alpha/topic.md",
            "src/main.rs",
            ".halyard/topic.md",
            "topic.md",
        ] {
            let path = root.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let found = topics(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let names: Vec<&str> = found.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "town"]);
        let files: Vec<(&str, &str)> = found[1]
            .files
            .iter()
            .map(|f| (f.label.as_str(), f.path.as_str()))
            .collect();
        assert_eq!(
            files,
            [
                ("Report", "town/report.md"),
                ("Debt.json", "town/data/Debt.json"),
                ("taxes.json", "town/data/taxes.json"),
                ("Sources", "town/sources.csv"),
                ("Question", "town/topic.md"),
            ]
        );
        assert_eq!(topics(&root), []);
    }
}
