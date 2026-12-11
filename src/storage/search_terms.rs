//! Identifier-splitting for FTS. unicode61 indexes `verifyAuthToken`
//! as a single opaque token, so a query for "auth" or "token" misses
//! it. When `index.split_identifiers` is enabled, insert/update writes
//! derive subtokens from the entity title into `entities.search_terms`,
//! which the FTS table indexes as a third column. The setting is
//! recorded per database, so every process writing a repo's DB agrees.

use rusqlite::Connection;

use super::StorageError;

const META_KEY: &str = "split_identifiers";

/// Whether this database derives `search_terms` on write.
pub(crate) fn enabled_for(conn: &Connection) -> bool {
    super::get_meta(conn, META_KEY).as_deref() == Some("1")
}

/// Bring the database in line with `index.split_identifiers`. When the
/// recorded setting differs, rewrites `search_terms` for every entity
/// so the flag also covers rows the content-hash skip never rewrites.
/// Returns the number of rows rewritten.
pub fn apply_split_identifiers(conn: &Connection, enabled: bool) -> Result<usize, StorageError> {
    if enabled_for(conn) == enabled {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction()?;
    let rows: Vec<(i64, Option<String>, String)> = {
        let mut stmt = tx.prepare("SELECT rowid, title, search_terms FROM entities")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?
    };
    let mut rewritten = 0;
    {
        let mut update = tx.prepare("UPDATE entities SET search_terms = ?2 WHERE rowid = ?1")?;
        for (rowid, title, current) in rows {
            let terms = match (enabled, title.as_deref()) {
                (true, Some(t)) => derive_search_terms(t),
                _ => String::new(),
            };
            if terms != current {
                update.execute(rusqlite::params![rowid, terms])?;
                rewritten += 1;
            }
        }
    }
    super::set_meta(&tx, META_KEY, if enabled { "1" } else { "0" })?;
    tx.commit()?;
    Ok(rewritten)
}

/// Derive FTS subtokens from an identifier-bearing title.
/// `verifyAuthToken` → "verify auth token"; `enableHTTP2` →
/// "enable http 2 http2" (letter+digit merges are emitted too, since
/// "http2" is itself a plausible query term). Returns "" when the
/// title yields no internal splits — snake_case and plain words are
/// already handled by the unicode61 tokenizer.
pub(crate) fn derive_search_terms(title: &str) -> String {
    let mut terms: Vec<String> = Vec::new();
    for token in title.split(|c: char| !c.is_alphanumeric()) {
        let parts = split_identifier(token);
        if parts.len() > 1 {
            terms.extend(parts.iter().map(String::as_str).map(str::to_string));
            // Merge letter-run + digit-run adjacents back together so
            // "http2", "utf8", "sha256" stay reachable as single terms.
            for pair in parts.windows(2) {
                if pair[0].chars().all(|c| c.is_alphabetic())
                    && pair[1].chars().all(|c| c.is_ascii_digit())
                {
                    terms.push(format!("{}{}", pair[0], pair[1]));
                }
            }
        }
    }
    terms.join(" ")
}

/// Split one identifier on case and digit boundaries:
/// lower→upper, acronym→word (`HTTPRequest` → `HTTP`, `Request`),
/// and letter↔digit transitions.
fn split_identifier(token: &str) -> Vec<String> {
    let chars: Vec<char> = token.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let (prev, cur) = (chars[i - 1], chars[i]);
        let next = chars.get(i + 1).copied();
        // Acronym→word boundary (HTTPRequest → HTTP|Request) fires
        // only when the uppercase run before it is ≥2 chars — a lone
        // leading capital must not split (`OAuth` stays whole).
        let upper_run = (0..i)
            .rev()
            .take_while(|&j| chars[j].is_uppercase())
            .count();
        let boundary = (prev.is_lowercase() && cur.is_uppercase())
            || (prev.is_uppercase()
                && cur.is_uppercase()
                && next.is_some_and(|n| n.is_lowercase())
                && upper_run >= 2)
            || (prev.is_ascii_digit() != cur.is_ascii_digit());
        if boundary {
            parts.push(chars[start..i].iter().collect());
            start = i;
        }
    }
    parts.push(chars[start..].iter().collect());
    parts.retain(|p: &String| !p.is_empty());
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_identifier_boundaries() {
        for (title, expected) in [
            ("verifyAuthToken", vec!["verify", "Auth", "Token"]),
            ("HTTPRequest", vec!["HTTP", "Request"]),
            ("enableHTTP2", vec!["enable", "HTTP", "2"]),
            ("OAuth2", vec!["OAuth", "2"]),
            ("utf8Decoder", vec!["utf", "8", "Decoder"]),
            ("plainword", vec!["plainword"]),
        ] {
            assert_eq!(split_identifier(title), expected, "{title}");
        }
    }

    #[test]
    fn derived_terms_cover_query_forms() {
        // Snake_case and plain words produce nothing — unicode61
        // already splits them. Internal splits emit subtokens plus
        // letter+digit merges ("http2" must stay a reachable term).
        assert_eq!(derive_search_terms("verify_token"), "");
        assert_eq!(derive_search_terms("send"), "");
        assert_eq!(derive_search_terms("verifyAuthToken"), "verify Auth Token");
        let t = derive_search_terms("enableHTTP2");
        assert!(t.contains("HTTP"), "{t}");
        assert!(t.contains("http2") || t.contains("HTTP2"), "{t}");
    }

    #[test]
    fn applying_the_flag_backfills_existing_rows_and_gates_new_writes() {
        let storage = crate::storage::Storage::open_memory().unwrap();
        let conn = storage.conn();
        let fts_hits = |term: &str| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM entities_fts WHERE entities_fts MATCH ?1",
                [format!("\"{term}\"")],
                |r| r.get(0),
            )
            .unwrap()
        };
        let old = crate::storage::Entity::new("id-1", "function", "verifyAuthToken", "fn a() {}");
        crate::storage::crud::insert_entity(&conn, &old).unwrap();
        assert_eq!(fts_hits("auth"), 0);

        // Enabling rewrites the row that the content-hash skip would
        // never touch again.
        assert_eq!(apply_split_identifiers(&conn, true).unwrap(), 1);
        assert_eq!(fts_hits("auth"), 1);
        assert_eq!(fts_hits("token"), 1);
        assert_eq!(apply_split_identifiers(&conn, true).unwrap(), 0);

        // New writes follow the database's recorded setting.
        let new = crate::storage::Entity::new("id-2", "function", "parseHttpHeader", "fn b() {}");
        crate::storage::crud::insert_entity(&conn, &new).unwrap();
        assert_eq!(fts_hits("header"), 1);

        // Disabling clears every derived term.
        assert_eq!(apply_split_identifiers(&conn, false).unwrap(), 2);
        assert_eq!(fts_hits("auth"), 0);
        assert_eq!(fts_hits("header"), 0);
        crate::storage::crud::update_entity(&conn, &old).unwrap();
        assert_eq!(fts_hits("auth"), 0);
    }
}
