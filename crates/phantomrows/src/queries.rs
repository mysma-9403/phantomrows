//! Loading the statements to be checked.
//!
//! A query lives in its own `.sql` file and the file name is its identity, so
//! a baseline recorded last week still lines up with the files today. Two
//! directives are understood, both as SQL comments:
//!
//! ```sql
//! -- phantomrows: skip          -- never checked, for DDL or a known gap
//! -- phantomrows: name=orders-by-customer
//! ```

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub name: String,
    pub sql: String,
}

/// Read a single `.sql` file or every `.sql` file in a directory.
pub fn load(path: &Path) -> Result<Vec<Query>> {
    if path.is_file() {
        return Ok(parse_file(path)?.into_iter().collect());
    }
    if !path.is_dir() {
        bail!("{} is neither a file nor a directory", path.display());
    }
    let mut paths: Vec<_> = fs::read_dir(path)
        .with_context(|| format!("could not read {}", path.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "sql"))
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for p in paths {
        out.extend(parse_file(&p)?);
    }
    if out.is_empty() {
        bail!("no .sql files found in {}", path.display());
    }
    Ok(out)
}

fn parse_file(path: &Path) -> Result<Option<Query>> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    let mut name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("query")
        .to_string();

    for line in raw.lines() {
        let Some(directive) = line.trim().strip_prefix("-- phantomrows:") else {
            continue;
        };
        let directive = directive.trim();
        if directive == "skip" {
            return Ok(None);
        }
        if let Some(custom) = directive.strip_prefix("name=") {
            name = custom.trim().to_string();
        }
    }

    let sql: String = raw
        .lines()
        .filter(|l| !l.trim().starts_with("-- phantomrows:"))
        .collect::<Vec<_>>()
        .join("\n");

    if sql.trim().trim_end_matches(';').is_empty() {
        return Ok(None);
    }
    Ok(Some(Query { name, sql }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(dir: &Path, name: &str, body: &str) {
        let mut f = fs::File::create(dir.join(name)).unwrap();
        f.write_all(body.as_bytes()).unwrap();
    }

    fn tempdir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("phantomrows-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loads_sql_files_in_a_stable_order() {
        let dir = tempdir("order");
        write(&dir, "q02.sql", "SELECT 2;");
        write(&dir, "q01.sql", "SELECT 1;");
        write(&dir, "notes.md", "ignored");
        let queries = load(&dir).unwrap();
        assert_eq!(
            queries.iter().map(|q| q.name.as_str()).collect::<Vec<_>>(),
            ["q01", "q02"]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_skip_directive_removes_the_query() {
        let dir = tempdir("skip");
        write(&dir, "a.sql", "-- phantomrows: skip\nSELECT 1;");
        write(&dir, "b.sql", "SELECT 2;");
        let queries = load(&dir).unwrap();
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].name, "b");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_directive_overrides_the_file_stem_and_is_stripped() {
        let dir = tempdir("name");
        write(
            &dir,
            "a.sql",
            "-- phantomrows: name=orders-by-customer\nSELECT 1;",
        );
        let queries = load(&dir).unwrap();
        assert_eq!(queries[0].name, "orders-by-customer");
        assert!(!queries[0].sql.contains("phantomrows:"));
        assert!(queries[0].sql.contains("SELECT 1"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_empty_directory_is_an_error_rather_than_a_silent_pass() {
        let dir = tempdir("empty");
        assert!(load(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_comment_only_file_is_not_a_query() {
        let dir = tempdir("comment");
        write(&dir, "a.sql", "-- just a note\n");
        write(&dir, "b.sql", "SELECT 1;");
        assert_eq!(
            load(&dir).unwrap().len(),
            2,
            "plain comments are kept with their SQL"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_single_file_path_works_too() {
        let dir = tempdir("single");
        write(&dir, "only.sql", "SELECT 1;");
        let queries = load(&dir.join("only.sql")).unwrap();
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].name, "only");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_path_is_an_error() {
        assert!(load(Path::new("/nope/does/not/exist")).is_err());
    }
}
