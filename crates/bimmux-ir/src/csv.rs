//! Single RFC-4180 CSV row parser shared by `bimcraft` and `family_map`.

pub fn parse_csv_row(line: &str) -> Vec<String> {
    parse_csv_row_impl(line, false)
}

/// Variant supporting both comma `,` and semicolon `;` delimiters (e.g. localized Excel CSV exports)
/// and trimming surrounding whitespace on unquoted columns.
pub fn parse_csv_row_flexible(line: &str) -> Vec<String> {
    parse_csv_row_impl(line, true)
}

fn parse_csv_row_impl(line: &str, allow_semicolon_and_trim: bool) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' || (allow_semicolon_and_trim && c == ';') {
            let val = std::mem::take(&mut cur);
            fields.push(if allow_semicolon_and_trim {
                val.trim().to_string()
            } else {
                val
            });
        } else {
            cur.push(c);
        }
    }
    fields.push(if allow_semicolon_and_trim {
        cur.trim().to_string()
    } else {
        cur
    });
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_commas_semicolons_and_escaped_quotes() {
        let row = parse_csv_row(r#"DR-01,"Door, ""Single""",2026"#);
        assert_eq!(row, vec!["DR-01", r#"Door, "Single""#, "2026"]);
        let semi = parse_csv_row_flexible("DR-01 ; \"Door; A\" ; 2026");
        assert_eq!(semi, vec!["DR-01", "Door; A", "2026"]);
    }
}
