//! Schema qualification of table references in SQL statements.
//!
//! When a connection is configured with a schema (`ConnectOptions::
//! current_schema` / `Connection::set_schema`), every statement is rewritten
//! so unqualified table references carry an explicit schema prefix:
//!
//! ```text
//! SELECT * FROM t1            →  SELECT * FROM MY_SCHEMA.t1
//! INSERT INTO t1 VALUES (1)   →  INSERT INTO MY_SCHEMA.t1 VALUES (1)
//! ```
//!
//! # How it works
//!
//! A single-pass SQL tokenizer recognises the positions where a table
//! reference may appear (`FROM`, `JOIN`, `UPDATE`, `INSERT INTO`,
//! `MERGE INTO ... USING`, `DELETE FROM`, `TRUNCATE TABLE`, and comma
//! separated table lists) and prefixes those identifiers with the schema.
//! The rewriter is careful to leave alone:
//!
//! * string literals and comments,
//! * identifiers that are already qualified (`other_schema.t`),
//! * table aliases (`FROM t1 a`, `FROM t1 AS a`),
//! * Common Table Expression names (`WITH c AS (...) ... FROM c`),
//! * column lists (`INSERT INTO t (a, b) ...`),
//! * pseudo tables (`DUAL`, `DUMMY`),
//! * DDL targets (`CREATE TABLE`, `ALTER`, `DROP`, ... are not rewritten).
//!
//! # Limitations
//!
//! This is a pragmatic tokenizer, not a full SQL parser.  Exotic constructs
//! (e.g. `GRANT ... ON table`, recursive-CTE edge cases) may not be
//! rewritten.  When in doubt, qualify the name yourself — already qualified
//! references are always passed through unchanged.

use std::borrow::Cow;

/// Pseudo tables that must never be schema-qualified.
const BLOCKLIST: &[&str] = &["DUAL", "DUMMY"];

/// Lookahead helper: is the next non-whitespace character a dot?  Used to
/// detect already-qualified names (`schema.table`) before qualifying the
/// first part.
fn next_nonspace_is_dot(chars: &[char], from: usize) -> bool {
    let mut j = from;
    while j < chars.len() && chars[j].is_whitespace() {
        j += 1;
    }
    j < chars.len() && chars[j] == '.'
}

/// Clause-starting keywords: they end any open table list and can never be
/// consumed as a table alias.
const STOP_KEYWORDS: &[&str] = &[
    "WHERE",
    "GROUP",
    "ORDER",
    "HAVING",
    "ON",
    "SET",
    "VALUES",
    "VALUE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "UNION",
    "MINUS",
    "INTERSECT",
    "EXCEPT",
    "LIMIT",
    "OFFSET",
    "CONNECT",
    "START",
    "WITH",
    "AND",
    "OR",
    "NOT",
    "IN",
    "EXISTS",
    "ALL",
    "DISTINCT",
    "BY",
    "SELECT",
    "INSERT",
    "DELETE",
    "MERGE",
    "CREATE",
    "DROP",
    "ALTER",
    "TRUNCATE",
    "GRANT",
    "REVOKE",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "CASE",
    "FETCH",
    "WINDOW",
    "QUALIFY",
    "PARTITION",
    "INTO",
    "OF",
    "LOCK",
    "WAIT",
];

/// Keywords whose following identifier is a table reference.
#[inline]
fn is_trigger_keyword(upper: &str, prev_word: &str) -> bool {
    matches!(upper, "FROM" | "JOIN" | "UPDATE" | "USING")
        || (upper == "INTO")
        || (upper == "TABLE" && prev_word == "TRUNCATE")
}

#[inline]
fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || (!c.is_ascii() && c.is_alphabetic())
}

#[inline]
fn is_ident_cont(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$' || c == '#' || !c.is_ascii()
}

/// Rewrite `sql`, prefixing unqualified table references with `schema`.
///
/// Returns the input borrowed when nothing needed changing.
pub fn qualify_sql<'a>(schema: &str, sql: &'a str) -> Cow<'a, str> {
    if schema.is_empty() {
        return Cow::Borrowed(sql);
    }

    let mut out = String::with_capacity(sql.len() + 16);
    let mut changed = false;

    // ---- tokenizer state ----
    let mut depth: usize = 0;
    // paren depths opened as "subquery as table source"
    let mut subq_markers: Vec<usize> = Vec::new();
    // a comma-separated table list is open (FROM/JOIN/UPDATE/INTO/USING)
    let mut list_active = false;
    let mut list_depth: usize = 0;
    // the next identifier is a table reference candidate
    let mut expect_table = false;
    // a table reference (or subquery source) just completed
    let mut after_table = false;
    // an implicit/explicit alias was just consumed
    let mut after_alias = false;
    // `AS` was seen after a table; the next identifier is the alias
    let mut expect_alias = false;
    // inside a WITH clause collecting CTE names
    let mut with_active = false;
    let mut with_depth: usize = 0;
    let mut expect_cte = false;
    let mut cte_names: Vec<String> = Vec::new();
    // last significant token: 0 | b'.' | b',' | b'(' | b')' | b';' | b'w'
    let mut prev_sig: u8 = 0;
    // uppercased last word token (for TRUNCATE TABLE detection)
    let mut prev_word: String = String::new();

    let chars: Vec<char> = sql.chars().collect();
    let n = chars.len();
    let mut i = 0usize;

    while i < n {
        let c = chars[i];

        // whitespace
        if c.is_whitespace() {
            out.push(c);
            i += 1;
            continue;
        }

        // line comment
        if c == '-' && i + 1 < n && chars[i + 1] == '-' {
            while i < n && chars[i] != '\n' {
                out.push(chars[i]);
                i += 1;
            }
            prev_sig = 0;
            continue;
        }

        // block comment
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            out.push('/');
            out.push('*');
            i += 2;
            while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                out.push(chars[i]);
                i += 1;
            }
            if i + 1 < n {
                out.push('*');
                out.push('/');
                i += 2;
            }
            prev_sig = 0;
            continue;
        }

        // string literal ('' escapes)
        if c == '\'' {
            out.push('\'');
            i += 1;
            while i < n {
                let ch = chars[i];
                out.push(ch);
                i += 1;
                if ch == '\'' {
                    if i < n && chars[i] == '\'' {
                        out.push('\'');
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            prev_sig = 0;
            continue;
        }

        // quoted identifier
        if c == '"' {
            let mut text = String::from('"');
            i += 1;
            while i < n {
                let ch = chars[i];
                text.push(ch);
                i += 1;
                if ch == '"' {
                    if i < n && chars[i] == '"' {
                        text.push('"');
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            if expect_table && prev_sig != b'.' && !next_nonspace_is_dot(&chars, i) {
                out.push_str(schema);
                out.push('.');
                out.push_str(&text);
                changed = true;
                expect_table = false;
                after_table = true;
                after_alias = false;
                expect_alias = false;
            } else {
                out.push_str(&text);
                if prev_sig == b'.' {
                    after_table = true;
                } else if expect_table {
                    // quoted first part of an already-qualified name
                    expect_table = false;
                }
            }
            prev_sig = b'w';
            prev_word.clear();
            continue;
        }

        // numbers (never table references)
        if c.is_ascii_digit() {
            while i < n && (chars[i].is_ascii_alphanumeric()) {
                out.push(chars[i]);
                i += 1;
            }
            prev_sig = b'w';
            prev_word.clear();
            continue;
        }

        // punctuation
        if !is_ident_start(c) {
            match c {
                '.' => {
                    prev_sig = b'.';
                    out.push('.');
                    i += 1;
                    continue;
                }
                ',' => {
                    let listish = after_table || after_alias || prev_sig == b'.';
                    if with_active && depth == with_depth && (listish || prev_sig == b')') {
                        expect_cte = true;
                    } else if list_active && depth == list_depth && listish {
                        expect_table = true;
                        after_table = false;
                        after_alias = false;
                        expect_alias = false;
                    }
                    prev_sig = b',';
                    out.push(',');
                    i += 1;
                    continue;
                }
                '(' => {
                    if expect_table {
                        // subquery used as a table source: scan inside
                        // normally; after the matching ')' an alias may
                        // follow, so mark it.
                        subq_markers.push(depth);
                        expect_table = false;
                        after_table = false;
                    }
                    depth = depth.saturating_add(1);
                    prev_sig = b'(';
                    out.push('(');
                    i += 1;
                    continue;
                }
                ')' => {
                    depth = depth.saturating_sub(1);
                    if subq_markers.last() == Some(&depth) {
                        subq_markers.pop();
                        after_table = true;
                        after_alias = false;
                        expect_alias = false;
                    }
                    prev_sig = b')';
                    out.push(')');
                    i += 1;
                    continue;
                }
                ';' => {
                    depth = 0;
                    subq_markers.clear();
                    list_active = false;
                    expect_table = false;
                    after_table = false;
                    after_alias = false;
                    expect_alias = false;
                    with_active = false;
                    expect_cte = false;
                    prev_word.clear();
                    prev_sig = b';';
                    out.push(';');
                    i += 1;
                    continue;
                }
                _ => {
                    prev_sig = 0;
                    out.push(c);
                    i += 1;
                    continue;
                }
            }
        }

        // identifiers / keywords
        debug_assert!(is_ident_start(c));
        let start = i;
        while i < n && is_ident_cont(chars[i]) {
            i += 1;
        }
        let word = &chars[start..i];
        // rebuild as String (chars slice → String)
        let word: String = word.iter().collect();
        let upper = word.to_ascii_uppercase();

        let was_after_table = after_table;
        let dotted = prev_sig == b'.';

        if dotted {
            // part of an already qualified name: never qualify
            after_table = true;
            expect_table = false;
            after_alias = false;
            expect_alias = false;
        } else if expect_cte {
            cte_names.push(word.to_lowercase());
            expect_cte = false;
            expect_table = false;
            after_table = false;
            after_alias = false;
            expect_alias = false;
        } else if expect_table {
            if BLOCKLIST.contains(&upper.as_str())
                || cte_names.iter().any(|c| *c == word.to_lowercase())
                || STOP_KEYWORDS.contains(&upper.as_str())
                || next_nonspace_is_dot(&chars, i)
            {
                // consume without qualifying: CTE reference, pseudo table,
                // clause keyword, or the first part of `schema.table`
                expect_table = false;
                if next_nonspace_is_dot(&chars, i) {
                    after_table = false; // the dotted branch completes it
                } else {
                    after_table = true;
                }
            } else {
                out.push_str(schema);
                out.push('.');
                changed = true;
                after_table = true;
                expect_table = false;
            }
            after_alias = false;
            expect_alias = false;
        } else if expect_alias {
            // the alias itself (following AS)
            expect_alias = false;
            after_alias = true;
            after_table = false;
        } else if was_after_table
            && !STOP_KEYWORDS.contains(&upper.as_str())
            && !is_trigger_keyword(&upper, &prev_word)
            && upper != "AS"
        {
            // implicit alias: FROM t1 a
            after_table = false;
            after_alias = true;
        } else {
            // ordinary word
            after_table = false;
            after_alias = false;
            expect_alias = false;
        }

        // WITH clause bookkeeping (independent of the branches above)
        if upper == "WITH" && !dotted {
            with_active = true;
            with_depth = depth;
            expect_cte = true;
            list_active = false;
            expect_table = false;
            after_table = false;
            after_alias = false;
            expect_alias = false;
        } else if with_active
            && depth == with_depth
            && matches!(
                upper.as_str(),
                "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE"
            )
        {
            with_active = false;
            expect_cte = false;
        }

        // stop keywords end any open table list
        if STOP_KEYWORDS.contains(&upper.as_str()) && upper != "INTO" {
            list_active = false;
        }

        // trigger keywords open a table reference position
        if is_trigger_keyword(&upper, &prev_word) {
            expect_table = true;
            list_active = true;
            list_depth = depth;
            after_table = false;
            after_alias = false;
            expect_alias = false;
        } else if upper == "AS" && was_after_table {
            expect_alias = true;
        }

        out.push_str(&word);
        prev_sig = b'w';
        prev_word = upper;
    }

    if changed {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(sql: &str) -> String {
        qualify_sql("MY_SCHEMA", sql).into_owned()
    }

    #[test]
    fn simple_select() {
        assert_eq!(q("SELECT * FROM t1"), "SELECT * FROM MY_SCHEMA.t1");
        assert_eq!(q("select * from t1"), "select * from MY_SCHEMA.t1");
    }

    #[test]
    fn already_qualified_untouched() {
        assert_eq!(q("SELECT * FROM other.t1"), "SELECT * FROM other.t1");
        assert_eq!(q("SELECT * FROM other . t1"), "SELECT * FROM other . t1");
    }

    #[test]
    fn dml_targets() {
        assert_eq!(
            q("INSERT INTO t1 VALUES (1, 'x')"),
            "INSERT INTO MY_SCHEMA.t1 VALUES (1, 'x')"
        );
        assert_eq!(
            q("UPDATE t1 SET a = 1 WHERE b = 2"),
            "UPDATE MY_SCHEMA.t1 SET a = 1 WHERE b = 2"
        );
        assert_eq!(
            q("DELETE FROM t1 WHERE a = 1"),
            "DELETE FROM MY_SCHEMA.t1 WHERE a = 1"
        );
        assert_eq!(q("TRUNCATE TABLE t1"), "TRUNCATE TABLE MY_SCHEMA.t1");
    }

    #[test]
    fn column_lists_not_qualified() {
        assert_eq!(
            q("INSERT INTO t1 (a, b, c) VALUES (1, 2, 3)"),
            "INSERT INTO MY_SCHEMA.t1 (a, b, c) VALUES (1, 2, 3)"
        );
    }

    #[test]
    fn aliases_not_qualified() {
        assert_eq!(q("SELECT * FROM t1 a"), "SELECT * FROM MY_SCHEMA.t1 a");
        assert_eq!(
            q("SELECT * FROM t1 AS a"),
            "SELECT * FROM MY_SCHEMA.t1 AS a"
        );
        assert_eq!(
            q("SELECT * FROM t1 x JOIN t2 y ON x.id = y.id"),
            "SELECT * FROM MY_SCHEMA.t1 x JOIN MY_SCHEMA.t2 y ON x.id = y.id"
        );
    }

    #[test]
    fn table_lists() {
        assert_eq!(
            q("SELECT * FROM a, b"),
            "SELECT * FROM MY_SCHEMA.a, MY_SCHEMA.b"
        );
        assert_eq!(
            q("SELECT * FROM a x, b y"),
            "SELECT * FROM MY_SCHEMA.a x, MY_SCHEMA.b y"
        );
    }

    #[test]
    fn strings_and_comments_untouched() {
        assert_eq!(
            q("SELECT 'FROM t1' FROM t2"),
            "SELECT 'FROM t1' FROM MY_SCHEMA.t2"
        );
        assert_eq!(
            q("SELECT /* FROM t1 */ * FROM t2"),
            "SELECT /* FROM t1 */ * FROM MY_SCHEMA.t2"
        );
        assert_eq!(
            q("SELECT * FROM t2 -- FROM t1\nWHERE 1=1"),
            "SELECT * FROM MY_SCHEMA.t2 -- FROM t1\nWHERE 1=1"
        );
        assert_eq!(
            q("SELECT 'it''s FROM t1' FROM t2"),
            "SELECT 'it''s FROM t1' FROM MY_SCHEMA.t2"
        );
    }

    #[test]
    fn ctes_not_qualified() {
        assert_eq!(
            q("WITH c AS (SELECT 1) SELECT * FROM c"),
            "WITH c AS (SELECT 1) SELECT * FROM c"
        );
        assert_eq!(
            q("WITH c AS (SELECT * FROM real_t) SELECT * FROM c"),
            "WITH c AS (SELECT * FROM MY_SCHEMA.real_t) SELECT * FROM c"
        );
        assert_eq!(
            q("WITH c AS (SELECT 1), d AS (SELECT 2) SELECT * FROM c, d"),
            "WITH c AS (SELECT 1), d AS (SELECT 2) SELECT * FROM c, d"
        );
    }

    #[test]
    fn subqueries() {
        assert_eq!(
            q("SELECT * FROM (SELECT * FROM inner_t) x"),
            "SELECT * FROM (SELECT * FROM MY_SCHEMA.inner_t) x"
        );
        assert_eq!(
            q("SELECT * FROM t1 WHERE id IN (SELECT id FROM t2)"),
            "SELECT * FROM MY_SCHEMA.t1 WHERE id IN (SELECT id FROM MY_SCHEMA.t2)"
        );
    }

    #[test]
    fn quoted_identifiers() {
        assert_eq!(
            q("SELECT * FROM \"My Table\""),
            "SELECT * FROM MY_SCHEMA.\"My Table\""
        );
    }

    #[test]
    fn dual_dummy_untouched() {
        assert_eq!(q("SELECT 1 FROM DUAL"), "SELECT 1 FROM DUAL");
        assert_eq!(q("SELECT 1 FROM DUMMY"), "SELECT 1 FROM DUMMY");
    }

    #[test]
    fn merge_statement() {
        // table targets (INTO/USING) are qualified; correlated column
        // references (tgt.id) are left alone — they are not table positions
        assert_eq!(
            q("MERGE INTO tgt USING src ON (tgt.id = src.id) WHEN MATCHED THEN UPDATE SET tgt.v = src.v"),
            "MERGE INTO MY_SCHEMA.tgt USING MY_SCHEMA.src ON (tgt.id = src.id) WHEN MATCHED THEN UPDATE SET tgt.v = src.v"
        );
    }

    #[test]
    fn schema_prefixed_two_part_names() {
        assert_eq!(
            q("SELECT * FROM other_schema.t1"),
            "SELECT * FROM other_schema.t1"
        );
        assert_eq!(
            q("SELECT * FROM other_schema.t1 x WHERE 1=1"),
            "SELECT * FROM other_schema.t1 x WHERE 1=1"
        );
        assert_eq!(
            q("SELECT * FROM other_schema . t1"),
            "SELECT * FROM other_schema . t1"
        );
        assert_eq!(
            q("SELECT * FROM other_schema.t1, t2"),
            "SELECT * FROM other_schema.t1, MY_SCHEMA.t2"
        );
        assert_eq!(
            q("SELECT * FROM \"other schema\".t1"),
            "SELECT * FROM \"other schema\".t1"
        );
    }

    #[test]
    fn for_update_of_not_qualified() {
        assert_eq!(
            q("SELECT * FROM t1 FOR UPDATE OF t1"),
            "SELECT * FROM MY_SCHEMA.t1 FOR UPDATE OF t1"
        );
    }

    #[test]
    fn ddl_targets_untouched() {
        assert_eq!(q("CREATE TABLE t1 (id INT)"), "CREATE TABLE t1 (id INT)");
        assert_eq!(q("DROP TABLE t1"), "DROP TABLE t1");
        assert_eq!(
            q("CREATE TABLE t2 AS SELECT * FROM t1"),
            "CREATE TABLE t2 AS SELECT * FROM MY_SCHEMA.t1"
        );
    }

    #[test]
    fn numbers_untouched() {
        assert_eq!(
            q("SELECT 1.5, 2 FROM t1 WHERE a = 10.25"),
            "SELECT 1.5, 2 FROM MY_SCHEMA.t1 WHERE a = 10.25"
        );
    }

    #[test]
    fn no_change_borrows() {
        let s = "SELECT 1";
        assert!(matches!(qualify_sql("S", s), Cow::Borrowed(_)));
    }

    #[test]
    fn empty_schema_noop() {
        let s = "SELECT * FROM t1";
        assert!(matches!(qualify_sql("", s), Cow::Borrowed(_)));
    }

    #[test]
    fn group_by_order_by_not_qualified() {
        assert_eq!(
            q("SELECT a, COUNT(*) FROM t1 GROUP BY a ORDER BY a"),
            "SELECT a, COUNT(*) FROM MY_SCHEMA.t1 GROUP BY a ORDER BY a"
        );
    }

    #[test]
    fn placeholders() {
        assert_eq!(
            q("INSERT INTO t1 VALUES (?, ?)"),
            "INSERT INTO MY_SCHEMA.t1 VALUES (?, ?)"
        );
    }
}
