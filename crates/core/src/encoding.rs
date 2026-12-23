//! 文字コードと改行。読んだときの形をそのまま保存に使う。

use encoding_rs as rs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    ShiftJis,
    EucJp,
    Iso2022Jp,
}

impl Encoding {
    pub const ALL: [Self; 5] =
        [Self::Utf8, Self::Utf8Bom, Self::ShiftJis, Self::EucJp, Self::Iso2022Jp];

    pub fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8（BOM 付き）",
            Self::ShiftJis => "Shift_JIS",
            Self::EucJp => "EUC-JP",
            Self::Iso2022Jp => "ISO-2022-JP",
        }
    }

    fn table(self) -> &'static rs::Encoding {
        match self {
            Self::Utf8 | Self::Utf8Bom => rs::UTF_8,
            Self::ShiftJis => rs::SHIFT_JIS,
            Self::EucJp => rs::EUC_JP,
            Self::Iso2022Jp => rs::ISO_2022_JP,
        }
    }

    /// この文字コードとして読む。読めない並びがあれば `None`。
    pub fn decode(self, bytes: &[u8]) -> Option<String> {
        let bytes = match self {
            Self::Utf8Bom => bytes.strip_prefix(BOM)?,
            _ => bytes,
        };
        self.table()
            .decode_without_bom_handling_and_without_replacement(bytes)
            .map(|text| text.into_owned())
    }

    /// 書けない文字があれば、その文字を返す。
    pub fn encode(self, text: &str) -> Result<Vec<u8>, char> {
        match self {
            Self::Utf8 => Ok(text.as_bytes().to_vec()),
            Self::Utf8Bom => Ok([BOM, text.as_bytes()].concat()),
            _ => {
                let (bytes, _, failed) = self.table().encode(text);
                if !failed {
                    return Ok(bytes.into_owned());
                }
                let bad = text.chars().find(|c| {
                    let mut buffer = [0; 4];
                    self.table().encode(c.encode_utf8(&mut buffer)).2
                });
                Err(bad.unwrap_or('\u{fffd}'))
            }
        }
    }
}

const BOM: &[u8] = b"\xef\xbb\xbf";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detected {
    Certain(Encoding),
    /// 決められない。利用者に尋ねる。並びは、ありそうな順。
    Ambiguous(Vec<Encoding>),
    /// 文字として読めない。
    Unknown,
}

/// 読んで同じバイト列に書き戻せる文字コードだけを候補にする。
pub fn detect(bytes: &[u8]) -> Detected {
    if bytes.starts_with(BOM) {
        return match Encoding::Utf8Bom.decode(bytes) {
            Some(_) => Detected::Certain(Encoding::Utf8Bom),
            None => Detected::Unknown,
        };
    }
    if bytes.contains(&0) {
        return Detected::Unknown;
    }
    let round_trips = |encoding: Encoding| {
        encoding.decode(bytes).filter(|text| encoding.encode(text).as_deref() == Ok(bytes))
    };
    if bytes.windows(2).any(|pair| pair == b"\x1b$" || pair == b"\x1b(")
        && round_trips(Encoding::Iso2022Jp).is_some()
    {
        return Detected::Certain(Encoding::Iso2022Jp);
    }
    if std::str::from_utf8(bytes).is_ok() {
        return Detected::Certain(Encoding::Utf8);
    }
    let mut found: Vec<(Encoding, usize)> = [Encoding::ShiftJis, Encoding::EucJp]
        .into_iter()
        .filter_map(|encoding| Some((encoding, oddness(&round_trips(encoding)?))))
        .collect();
    found.sort_by_key(|(_, odd)| *odd);
    match found[..] {
        [] => Detected::Unknown,
        [(only, _)] => Detected::Certain(only),
        // かなや漢字として自然な方が、はっきり分かれるときだけ決める。
        [(first, a), (_, b), ..] if a * 4 < b => Detected::Certain(first),
        _ => Detected::Ambiguous(found.into_iter().map(|(encoding, _)| encoding).collect()),
    }
}

/// 日本語の文章に現れにくい文字の数。読み違えると、半角カナや珍しい記号が増える。
fn oddness(text: &str) -> usize {
    text.chars()
        .filter(|c| !c.is_ascii())
        .filter(|c| {
            !matches!(*c, '\u{3000}'..='\u{30ff}' | '\u{4e00}'..='\u{9fff}' | '\u{ff01}'..='\u{ff5e}'
                | '\u{2010}'..='\u{2193}' | '\u{0391}'..='\u{03c9}' | '×' | '÷' | '°' | '±')
        })
        .count()
}

/// 新しく入れる改行。文書で多い方に合わせる。
pub fn newline_of(text: &str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    if crlf > lf { "\r\n" } else { "\n" }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\\section{目的}\r\nここに実験の目的を書く．カタカナ，漢字。\r\n";

    #[test]
    fn detects_and_round_trips_every_encoding() {
        for encoding in Encoding::ALL {
            let bytes = encoding.encode(SAMPLE).unwrap();
            assert_eq!(detect(&bytes), Detected::Certain(encoding), "{}", encoding.name());
            let text = encoding.decode(&bytes).unwrap();
            assert_eq!(text, SAMPLE);
            assert_eq!(encoding.encode(&text).unwrap(), bytes);
        }
    }

    #[test]
    fn ascii_is_utf8_and_binary_is_unknown() {
        assert_eq!(detect(b"\\section{a}\n"), Detected::Certain(Encoding::Utf8));
        assert_eq!(detect(b"\x89PNG\r\n\x1a\n\0\0"), Detected::Unknown);
    }

    #[test]
    fn short_ambiguous_text_is_not_guessed() {
        // Shift_JIS としても EUC-JP としても、漢字2文字に読める。
        let bytes = [0xe0, 0xa1, 0xe0, 0xa2];
        assert!(matches!(detect(&bytes), Detected::Ambiguous(found) if found.len() == 2));
    }

    #[test]
    fn unencodable_character_is_reported() {
        assert_eq!(Encoding::ShiftJis.encode("a😀b"), Err('😀'));
    }

    #[test]
    fn newline_follows_the_majority() {
        assert_eq!(newline_of("a\r\nb\r\nc\n"), "\r\n");
        assert_eq!(newline_of("a\nb"), "\n");
        assert_eq!(newline_of(""), "\n");
    }
}
