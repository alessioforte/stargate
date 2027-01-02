//! Queries name the columns they read; `docs/development_rules.md` says why.

use std::{fs, path::Path};

const STAR: char = '*';

/// The places in `source` that select every column of a table.
fn star_projections(source: &str) -> Vec<String> {
    // A backslash only continues a string literal on the next line.
    let source = source.replace("\\\n", " ");
    let source = source.split_whitespace().collect::<Vec<_>>().join(" ");
    source
        .match_indices(STAR)
        .filter(|(at, _)| is_projection(&source[..*at], &source[at + 1..]))
        .map(|(at, _)| {
            let start = source[..at].trim_end().rfind(' ').map_or(0, |at| at + 1);
            let end = source[at..].find(' ').map_or(source.len(), |len| at + len);
            source[start..end].to_string()
        })
        .collect()
}

/// Whether the star between `before` and `after` stands for columns: it is
/// qualified with a table alias, follows `SELECT` or `RETURNING`, or is an
/// item of a column list. Such a list can be a string literal of its own, which
/// a query builder appends. A multiplication has an operand after the star.
fn is_projection(before: &str, after: &str) -> bool {
    let qualified = before.strip_suffix('.').is_some_and(|alias| {
        // `{alias}.` is the same projection built by `format!`.
        alias.ends_with(|last: char| last.is_ascii_alphanumeric() || "_}".contains(last))
    });
    let before = before.trim_end();
    let word = before.rsplit(' ').next().unwrap_or(before);
    let word = word.to_ascii_uppercase();
    let starts_item = before.ends_with(['"', ',']);
    let ends_item = after.trim_start().starts_with(['"', ','])
        || after
            .get(..5)
            .is_some_and(|next| next.eq_ignore_ascii_case(" FROM"));
    qualified
        || word.ends_with("SELECT")
        || word.ends_with("RETURNING")
        || (starts_item && ends_item)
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
        "SELECT id, @ FROM users",
        "query.push(\"@\")",
        "query.push(\"@, \")",
        "query.push(\n    \" @ FROM users\",\n)",
        "query.push(\"id, @\")",
    ] {
        let query = query.replace('@', &STAR.to_string());
        assert_eq!(star_projections(&query).len(), 1, "{query}");
    }
    for other in [
        "SELECT COUNT(@) FROM users",
        "SELECT price @ 2 FROM orders",
        "let total = @count;",
        "query.push(\"COUNT(@)\")",
        "query.push(\"COUNT(\").push(\"@)\")",
        "query.push(\"price @ 2\")",
        "query.push(\" @ 2\")",
        "add(\"total\", @from, @count)",
    ] {
        let other = other.replace('@', &STAR.to_string());
        assert!(star_projections(&other).is_empty(), "{other}");
    }
}
