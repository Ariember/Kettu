//! Count hits in SQLite so a search page does not copy the full text of
//! every matching entry from the index into JavaScript.
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use rusqlite::{Connection, Error, Result, functions::FunctionFlags};

pub fn register(db: &Connection) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_DIRECTONLY;
    db.create_scalar_function(c"kettu_match_count", 3, flags, |ctx| {
        let text = ctx.get_raw(0).as_str()?;
        // The words are constant for a statement, even across thousands of rows.
        let words = ctx.get_or_create_aux(1, |value| -> Result<Vec<String>> {
            let mut words: Vec<String> = serde_json::from_slice(value.as_bytes()?)
                .map_err(|_| Error::UserFunctionError("Invalid search terms".into()))?;
            words.retain(|word| !word.is_empty());
            words.sort_unstable();
            words.dedup();
            Ok(words)
        })?;
        // The JS caller binds Numbers as REAL. SQL literals may be INTEGER.
        let limit = ctx.get::<f64>(2)?;
        if !(0.0..=u32::MAX as f64).contains(&limit) || limit.fract() != 0.0 {
            return Err(Error::UserFunctionError("Invalid search limit".into()));
        }
        Ok(count_hits(text, &words, limit as usize) as i64)
    })
}

// Same spans as @shared/search-fold. Matches of one word never overlap.
// Merge overlapping matches of different words, but count adjacent hits.
fn count_hits(text: &str, words: &[String], limit: usize) -> usize {
    if let [word] = words {
        return text.matches(word.as_str()).take(limit).count();
    }
    let mut matches: Vec<_> = words
        .iter()
        .map(|word| text.match_indices(word.as_str()))
        .collect();
    let mut next = BinaryHeap::new();
    for (i, stream) in matches.iter_mut().enumerate() {
        if let Some((pos, _)) = stream.next() {
            next.push(Reverse((pos, i)));
        }
    }
    let mut count = 0;
    let mut end = 0;
    while let Some(Reverse((pos, i))) = next.pop() {
        if pos >= end {
            count += 1;
            if count >= limit {
                return limit;
            }
        }
        end = end.max(pos + words[i].len());
        if let Some((pos, _)) = matches[i].next() {
            next.push(Reverse((pos, i)));
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_hits_per_row_and_honors_the_display_limit() -> Result<()> {
        let db = Connection::open_in_memory()?;
        register(&db)?;
        let mut statement = db.prepare("SELECT kettu_match_count(?1, ?2, ?3)")?;
        for (text, words, limit, count) in [
            ("ababa", r#"["aba","ba",""]"#, 10, 2),
            ("aaaaa", r#"["aa","aa"]"#, 10, 2),
            ("one two three", r#"["one","three"]"#, 1, 1),
            ("中文🦊中文", r#"["中文","文🦊"]"#, 10, 2),
            ("absent", "[]", 10, 0),
        ] {
            let hits: i64 = statement.query_row((text, words, limit), |row| row.get(0))?;
            assert_eq!(hits, count);
        }
        let real_limit: i64 =
            statement.query_row(("中文中文", r#"["中文"]"#, 2.0), |row| row.get(0))?;
        assert_eq!(real_limit, 2);
        Ok(())
    }
}
