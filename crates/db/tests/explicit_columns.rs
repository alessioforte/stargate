//! Queries name the columns they read; `docs/development_rules.md` says why.

use std::{fs, path::Path};

/// The places in `source` that select every column of a table: a bare star
/// after `SELECT` or `RETURNING`, or a star qualified with a table alias.
fn star_projections(source: &str) -> Vec<String> {
    let words: Vec<&str> = source
        .split_whitespace()
        // A backslash only continues a string literal on the next line.
        .filter(|word| *word != "\\")
        .collect();
    let bare = words.windows(2).filter(|pair| {
        let keyword = pair[0].to_ascii_uppercase();
        pair[1].starts_with('*') && (keyword.ends_with("SELECT") || keyword.ends_with("RETURNING"))
    });
    let qualified = words.iter().filter(|word| {
        word.split_once(".*").is_some_and(|(alias, _)| {
            // `{alias}.` is the same projection built by `format!`.
            alias.ends_with(|last: char| last.is_ascii_alphanumeric() || "_}".contains(last))
        })
    });
    bare.map(|pair| pair.join(" "))
        .chain(qualified.map(|word| word.to_string()))
        .collect()
}

fn check_directory(directory: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_directory(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let source = fs::read_to_string(&path).unwrap();
            found.extend(
                star_projections(&source)
                    .into_iter()
                    .map(|projection| format!("{}: {projection}", path.display())),
            );
        }
    }
}

#[test]
fn queries_list_their_columns() {
    let mut found = Vec::new();
    for directory in ["src", "tests"] {
        check_directory(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join(directory),
            &mut found,
        );
    }
    assert!(
        found.is_empty(),
        "select the entity's COLUMNS instead of a star:\n{}",
        found.join("\n")
    );
}

#[test]
fn every_form_of_star_projection_is_found() {
    // `@` stands for the star, so this file passes its own check.
    for query in [
        "SELECT @ FROM users",
        "select\n    @\n    from users",
        "\"SELECT \\\n    @ FROM users\"",
        "WHERE id IN (SELECT @ FROM users)",
        "DELETE FROM users RETURNING @",
        "SELECT u.@ FROM users u",
        "SELECT u.id, org.@, o.name FROM users u",
        "SELECT {alias}.@ FROM users {alias}",
    ] {
        let query = query.replace('@', "*");
        assert_eq!(star_projections(&query).len(), 1, "{query}");
    }
    for other in [
        "SELECT COUNT(@) FROM users",
        "SELECT price @ 2 FROM orders",
        "let total = @count;",
    ] {
        let other = other.replace('@', "*");
        assert!(star_projections(&other).is_empty(), "{other}");
    }
}
