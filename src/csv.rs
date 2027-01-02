//! CSV field splitting for `--csv` and `--csv-sep`.
//!
//! A CSV record is a byte string.  Fields are separated by one separator
//! byte (a comma unless `--csv-sep` chose another).  A field that *starts*
//! with a double quote is quoted: the quotes are not part of the value,
//! `""` inside it means one quote, and the separator may appear inside it.
//! Spaces are never trimmed.
//!
//! Record *boundaries* are decided separately, in `input.rs`.  That scan
//! simply flips an "inside quotes" flag at every quote, even a quote in
//! the middle of an unquoted field.  Splitting a finished record follows
//! the stricter rules below, which match gawk and onetrue awk.

/// Split `record` into CSV fields using `sep` as the separator.
///
/// An empty record has no fields (NF is 0), matching a blank line.
/// A trailing separator adds a final empty field: `a,b,` has three fields.
/// The returned values are owned, because removing quotes and turning
/// `""` into `"` means a field is not always a slice of the record.
pub fn split_csv(record: &[u8], sep: u8) -> Vec<Vec<u8>> {
    if record.is_empty() {
        return Vec::new();
    }
    let mut fields = Vec::new();
    let mut i = 0;
    let n = record.len();
    loop {
        if i < n && record[i] == b'"' {
            // Quoted field: skip the opening quote, then read until a
            // closing quote that is followed by the separator or the end.
            i += 1;
            let mut field = Vec::new();
            let mut closed = false;
            while i < n {
                if record[i] == b'"' {
                    if i + 1 < n && record[i + 1] == b'"' {
                        // A doubled quote is one quote in the value.
                        field.push(b'"');
                        i += 2;
                        continue;
                    }
                    // A lone quote.  It closes the field only when the
                    // next byte is the separator or there is no next byte.
                    if i + 1 == n || record[i + 1] == sep {
                        i += 1;
                        closed = true;
                        break;
                    }
                    // Malformed: the quote does not close the field.
                    // The opening quote is already gone; keep this quote
                    // and everything after it, including later separators,
                    // up to the end of the record (gawk and onetrue).
                    field.extend_from_slice(&record[i..]);
                    i = n;
                    closed = true;
                    break;
                }
                field.push(record[i]);
                i += 1;
            }
            // An unclosed quote at the end of the record still drops the
            // opening quote and keeps the rest, with no error.
            let _ = closed;
            fields.push(field);
        } else {
            // Unquoted field: quotes and doubled quotes are ordinary bytes.
            let start = i;
            while i < n && record[i] != sep {
                i += 1;
            }
            fields.push(record[start..i].to_vec());
        }
        if i < n && record[i] == sep {
            i += 1;
            if i == n {
                // Trailing separator: one more empty field.
                fields.push(Vec::new());
                break;
            }
            continue;
        }
        break;
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(s: &str) -> Vec<String> {
        split_csv(s.as_bytes(), b',')
            .into_iter()
            .map(|f| String::from_utf8(f).unwrap())
            .collect()
    }

    #[test]
    fn empty_record_has_no_fields() {
        assert!(split_csv(b"", b',').is_empty());
    }

    #[test]
    fn quoted_comma_stays_in_the_field() {
        assert_eq!(
            split("abc,\"quoted, data\",def"),
            ["abc", "quoted, data", "def"]
        );
    }

    #[test]
    fn doubled_quotes_become_one_quote() {
        assert_eq!(
            split("\"She said \"\"Stop!\"\".\",x"),
            ["She said \"Stop!\".", "x"]
        );
    }

    #[test]
    fn empty_fields_and_trailing_separator() {
        assert_eq!(split(",a,,b,"), ["", "a", "", "b", ""]);
        assert_eq!(split("a,b,"), ["a", "b", ""]);
        assert_eq!(split(",,"), ["", "", ""]);
    }

    #[test]
    fn quoted_empty_and_spaces() {
        assert_eq!(split("\"\""), [""]);
        assert_eq!(split(" a , b "), [" a ", " b "]);
        assert_eq!(split("a, \"b,c\""), ["a", " \"b", "c\""]);
    }

    #[test]
    fn malformed_quotes_match_gawk() {
        assert_eq!(split("ab\"cd,e\"f"), ["ab\"cd", "e\"f"]);
        assert_eq!(split("\"ab\"cd,e"), ["ab\"cd,e"]);
        assert_eq!(split("\"ab\",\"cd\"ef"), ["ab", "cd\"ef"]);
        assert_eq!(split("a\"\"b,c"), ["a\"\"b", "c"]);
        assert_eq!(split("c,\"d"), ["c", "d"]);
    }

    #[test]
    fn semicolon_separator() {
        let got = split_csv(b"a;\"b;c\";d", b';');
        assert_eq!(got, [b"a".to_vec(), b"b;c".to_vec(), b"d".to_vec()]);
    }
}
