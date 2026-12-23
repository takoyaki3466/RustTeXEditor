//! 行の折り返し。等幅の字の幅（半角1・全角2）だけで決めるので、描く前に行数がわかる。

/// 字の幅。
pub fn cells(c: char) -> usize {
    match c {
        '\u{ff61}'..='\u{ff9f}' => 1,
        '\u{0300}'..='\u{036f}' | '\u{200b}'..='\u{200f}' => 0,
        c if (c as u32) < 0x250 => 1,
        _ => 2,
    }
}

/// 2行目からの始まり（バイト数）を `breaks` に入れる。
pub fn wrap(text: &str, columns: usize, breaks: &mut Vec<usize>) {
    breaks.clear();
    // 多くの行は、1字ずつ数えなくても収まるとわかる。
    if text.len() <= columns {
        return;
    }
    let mut used = 0;
    let mut start = 0;
    let mut word = 0;
    for (at, c) in text.char_indices() {
        let width = cells(c);
        if used + width > columns && at > start {
            // 英単語の途中なら、その前で折る。1段に収まらない語だけを途中で切る。
            // 字下げの後ろで折ると、空の行が見えるだけになる。
            let blank = text[start..word.max(start)].trim().is_empty();
            let to = if c.is_ascii_graphic() && !blank { word } else { at };
            breaks.push(to);
            used = text[to..at].chars().map(cells).sum();
            start = to;
            word = to;
        }
        if !c.is_ascii_graphic() || matches!(c, '\\' | '{' | '&') {
            word = if c.is_ascii_graphic() { at } else { at + c.len_utf8() };
        }
        used += width;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str, columns: usize) -> Vec<&str> {
        let mut breaks = Vec::new();
        wrap(text, columns, &mut breaks);
        let mut from = 0;
        let mut rows = Vec::new();
        for to in breaks.into_iter().chain([text.len()]) {
            rows.push(&text[from..to]);
            from = to;
        }
        rows
    }

    #[test]
    fn japanese_breaks_anywhere_and_words_stay_whole() {
        assert_eq!(rows("目的を書く", 4), ["目的", "を書", "く"]);
        assert_eq!(rows("目的を書", 5), ["目的", "を書"]);
        assert_eq!(rows("the quick brown", 10), ["the quick ", "brown"]);
        assert_eq!(rows("abcdefghijkl", 5), ["abcde", "fghij", "kl"]);
        assert_eq!(rows("  abcdefgh", 6), ["  abcd", "efgh"]);
        assert_eq!(rows("", 5), [""]);
        assert_eq!(rows("図は\\fref{a}", 8), ["図は", "\\fref{a}"]);
    }

    #[test]
    fn no_row_is_wider_than_the_limit() {
        let text = "本文 with words と\\command{引数}、ｶﾅ。".repeat(5);
        for columns in 2..40 {
            let rows = rows(&text, columns);
            assert_eq!(rows.concat(), text);
            assert!(rows.iter().all(|row| row.chars().map(cells).sum::<usize>() <= columns));
        }
    }
}
