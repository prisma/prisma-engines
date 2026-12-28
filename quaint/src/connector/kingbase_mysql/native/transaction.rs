//! Transaction commands in simple-query batches, excluding quoted SQL and comments.

pub(super) fn transitions(mut sql: &str) -> Vec<bool> {
    fn finish(words: &mut Vec<String>, transitions: &mut Vec<bool>) {
        let words: Vec<_> = words.drain(..).collect();
        let words: Vec<_> = words.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["BEGIN", ..] | ["START", "TRANSACTION", ..] => transitions.push(true),
            ["COMMIT" | "END" | "ROLLBACK" | "ABORT", rest @ ..] => {
                // ROLLBACK [WORK | TRANSACTION] TO only restores a savepoint.
                if rest.contains(&"TO") {
                    return;
                }
                let chain = rest.windows(2).any(|pair| pair == ["AND", "CHAIN"]);
                transitions.push(chain);
            }
            _ => (),
        }
    }

    let mut words = Vec::new();
    let mut result = Vec::new();
    while !sql.is_empty() {
        if sql.starts_with("--") || sql.starts_with('#') {
            sql = sql.find('\n').map_or("", |end| &sql[end + 1..]);
        } else if let Some(rest) = sql.strip_prefix("/*") {
            sql = rest;
            let mut depth = 1;
            while !sql.is_empty() && depth > 0 {
                if let Some(rest) = sql.strip_prefix("/*") {
                    depth += 1;
                    sql = rest;
                } else if let Some(rest) = sql.strip_prefix("*/") {
                    depth -= 1;
                    sql = rest;
                } else {
                    sql = &sql[sql.chars().next().unwrap().len_utf8()..];
                }
            }
        } else if matches!(sql.as_bytes()[0], b'\'' | b'"' | b'`') || sql.starts_with("E'") || sql.starts_with("e'") {
            let escapes = sql.starts_with("E'") || sql.starts_with("e'");
            if escapes {
                sql = &sql[1..];
            }
            let quote = sql.as_bytes()[0] as char;
            sql = &sql[1..];
            // A quoted first token cannot be a transaction keyword.
            if words.is_empty() {
                words.push(String::new());
            }
            while !sql.is_empty() {
                let ch = sql.chars().next().unwrap();
                sql = &sql[ch.len_utf8()..];
                if escapes && ch == '\\' {
                    if let Some(next) = sql.chars().next() {
                        sql = &sql[next.len_utf8()..];
                    }
                } else if ch == quote {
                    if sql.starts_with(quote) {
                        sql = &sql[1..];
                    } else {
                        break;
                    }
                }
            }
        } else if sql.starts_with('$')
            && let Some(end) = sql[1..].find('$').map(|end| end + 1)
            && sql[1..end].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            let marker = &sql[..=end];
            if words.is_empty() {
                words.push(String::new());
            }
            sql = sql[end + 1..]
                .find(marker)
                .map_or("", |close| &sql[end + 1 + close + marker.len()..]);
        } else if let Some(rest) = sql.strip_prefix(';') {
            finish(&mut words, &mut result);
            sql = rest;
        } else {
            let ch = sql.chars().next().unwrap();
            if ch.is_alphabetic() || ch == '_' {
                let end = sql
                    .char_indices()
                    .find(|(_, ch)| !ch.is_alphanumeric() && !matches!(ch, '_' | '$'))
                    .map_or(sql.len(), |(offset, _)| offset);
                if words.len() < 8 {
                    words.push(sql[..end].to_ascii_uppercase());
                }
                sql = &sql[end..];
            } else {
                sql = &sql[ch.len_utf8()..];
            }
        }
    }
    finish(&mut words, &mut result);
    result
}

#[cfg(test)]
mod tests {
    use super::transitions;

    #[test]
    fn recognizes_transaction_variants_and_batches() {
        for sql in [
            "START TRANSACTION",
            "BEGIN ISOLATION LEVEL READ COMMITTED",
            " /* outer /* inner */ */ -- line\n begin;",
        ] {
            assert_eq!(transitions(sql), vec![true], "{sql}");
        }
        for sql in [
            "COMMIT WORK",
            "ROLLBACK TRANSACTION",
            "END",
            "ABORT",
            "COMMIT AND NO CHAIN",
        ] {
            assert_eq!(transitions(sql), vec![false], "{sql}");
        }
        for sql in [
            "ROLLBACK TO SAVEPOINT s",
            "ROLLBACK WORK TO s",
            "ROLLBACK TRANSACTION TO s",
        ] {
            assert!(transitions(sql).is_empty(), "{sql}");
        }
        assert_eq!(transitions("BEGIN; SELECT 1; COMMIT;"), vec![true, false]);
        assert_eq!(transitions("COMMIT AND CHAIN; ROLLBACK AND CHAIN"), vec![true, true]);
        assert!(transitions(r#"SELECT 'x; BEGIN'; SELECT $body$; COMMIT;$body$; SELECT "ROLLBACK"; SELECT `BEGIN`; SELECT E'x\';BEGIN'; -- BEGIN
            /* COMMIT */ SELECT 1;"#).is_empty());
    }
}
