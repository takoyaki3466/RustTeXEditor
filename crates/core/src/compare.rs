//! 2つの PDF の見た目の比較。ページの絵を比べるだけで、正しいかどうかは判断しない。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::diagnostics::Diagnostic;
use crate::project::{DATA, write_whole};

/// 比べる元。1つずつだけ残す。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// 変更を加える前の PDF。
    Before,
    /// 最後に出力した PDF。
    Output,
}

impl Base {
    pub const ALL: [(Self, &'static str); 2] =
        [(Self::Before, "変更の前"), (Self::Output, "最後の出力")];

    fn path(self, folder: &Path) -> PathBuf {
        let name = match self {
            Self::Before => "before.pdf",
            Self::Output => "output.pdf",
        };
        folder.join(DATA).join("compare").join(name)
    }
}

/// 組んだときに見つかった数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// はみ出し。
    pub overfull: usize,
    /// 見つからない参照と文献。
    pub missing: usize,
}

impl Counts {
    pub fn of(problems: &[Diagnostic]) -> Self {
        let count = |rules: &[&str]| {
            problems.iter().filter(|problem| rules.contains(&problem.rule.as_str())).count()
        };
        Self {
            overfull: count(&["overfull", "overfull-table", "long-table", "long-code"]),
            missing: count(&["tex-reference", "tex-citation"]),
        }
    }
}

/// 比べる元として残す。前のものは置き換える。
pub fn keep(folder: &Path, base: Base, pdf: &[u8], counts: Counts) -> io::Result<()> {
    let path = base.path(folder);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    write_whole(&path, pdf)?;
    let counts = toml::to_string(&counts).map_err(io::Error::other)?;
    write_whole(&path.with_extension("toml"), counts.as_bytes())
}

/// 残してあれば、その PDF と数。数を読めなくても、PDF は比べられる。
pub fn kept(folder: &Path, base: Base) -> Option<(Vec<u8>, Option<Counts>)> {
    let path = base.path(folder);
    let pdf = fs::read(&path).ok()?;
    let counts = fs::read_to_string(path.with_extension("toml")).ok();
    Some((pdf, counts.and_then(|text| toml::from_str(&text).ok())))
}

pub fn is_kept(folder: &Path, base: Base) -> bool {
    base.path(folder).is_file()
}

/// 白黒の絵。0 が白、255 が黒。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub width: usize,
    pub ink: Vec<u8>,
}

impl Page {
    /// 4つずつ並んだ色から作る。
    pub fn from_colors(width: usize, colors: &[u8]) -> Self {
        let ink = colors.as_chunks::<4>().0.iter();
        let ink = ink
            .map(|c| 255 - ((u16::from(c[0]) + u16::from(c[1]) * 2 + u16::from(c[2])) / 4) as u8);
        Self { width: width.max(1), ink: ink.collect() }
    }

    fn height(&self) -> usize {
        self.ink.len() / self.width
    }

    /// 違いの大きさ。0 は同じ、1 は重なる所がない。
    fn distance(&self, other: &Self) -> f32 {
        if (self.width, self.ink.len()) != (other.width, other.ink.len()) {
            return 1.;
        }
        let (mut apart, mut all) = (0_u64, 0_u64);
        for (a, b) in self.ink.iter().zip(&other.ink) {
            apart += u64::from(a.abs_diff(*b));
            all += u64::from(*a) + u64::from(*b);
        }
        if all == 0 { 0. } else { apart as f32 / all as f32 }
    }
}

/// 前のページと後のページの組。増えたページと減ったページは、片方だけになる。
pub type Pair = (Option<usize>, Option<usize>);

/// 絵の近さで、ページを順に対応づける。
pub fn align(old: &[Page], new: &[Page]) -> Vec<Pair> {
    /// 片方だけのページの重さ。違うページの組（最大 1）より、2つ分で重くする。
    const ALONE: f32 = 0.55;
    let (rows, columns) = (old.len() + 1, new.len() + 1);
    let mut costs = vec![0_f32; rows * columns];
    let mut steps = vec![0_u8; rows * columns];
    for i in 0..rows {
        for j in 0..columns {
            let mut best = (if i + j == 0 { 0. } else { f32::INFINITY }, 0);
            if i > 0 && j > 0 {
                let cost = costs[(i - 1) * columns + j - 1] + old[i - 1].distance(&new[j - 1]);
                best = (cost, 1);
            }
            if i > 0 && costs[(i - 1) * columns + j] + ALONE < best.0 {
                best = (costs[(i - 1) * columns + j] + ALONE, 2);
            }
            if j > 0 && costs[i * columns + j - 1] + ALONE < best.0 {
                best = (costs[i * columns + j - 1] + ALONE, 3);
            }
            (costs[i * columns + j], steps[i * columns + j]) = best;
        }
    }
    let (mut i, mut j) = (old.len(), new.len());
    let mut pairs = Vec::new();
    while i + j > 0 {
        match steps[i * columns + j] {
            1 => {
                (i, j) = (i - 1, j - 1);
                pairs.push((Some(i), Some(j)));
            }
            2 => {
                i -= 1;
                pairs.push((Some(i), None));
            }
            _ => {
                j -= 1;
                pairs.push((None, Some(j)));
            }
        }
    }
    pairs.reverse();
    pairs
}

/// 違う所。ページの幅と高さを 1 とした、左、上、幅、高さ。
pub type Mark = [f32; 4];

/// 2つの絵の違う所を、近いものをまとめた四角にする。
pub fn marks(old: &Page, new: &Page) -> Vec<Mark> {
    /// 絵の作り方による、わずかな色の差は数えない。
    const FAINT: u8 = 40;
    if (old.width, old.ink.len()) != (new.width, new.ink.len()) {
        return vec![[0., 0., 1., 1.]];
    }
    let (width, height) = (old.width, old.height());
    let cell = (width / 60).max(1);
    let (columns, rows) = (width.div_ceil(cell), height.div_ceil(cell));
    let mut on = vec![false; columns * rows];
    for (at, (a, b)) in old.ink.iter().zip(&new.ink).enumerate() {
        if a.abs_diff(*b) > FAINT {
            on[at / width / cell * columns + at % width / cell] = true;
        }
    }
    // となりと、1つおいた隣までを、つながったものとする。
    let mut found = Vec::new();
    for start in 0..on.len() {
        if !std::mem::take(&mut on[start]) {
            continue;
        }
        let (mut left, mut top) = (start % columns, start / columns);
        let (mut right, mut bottom) = (left, top);
        let mut stack = vec![(left, top)];
        while let Some((x, y)) = stack.pop() {
            (left, right) = (left.min(x), right.max(x));
            (top, bottom) = (top.min(y), bottom.max(y));
            for y in y.saturating_sub(1)..(y + 2).min(rows) {
                for x in x.saturating_sub(2)..(x + 3).min(columns) {
                    if std::mem::take(&mut on[y * columns + x]) {
                        stack.push((x, y));
                    }
                }
            }
        }
        let part = |at: usize, whole: usize| ((at * cell) as f32 / whole as f32).min(1.);
        let (x, y) = (part(left, width), part(top, height));
        found.push([x, y, part(right + 1, width) - x, part(bottom + 1, height) - y]);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::Folder;

    /// `seed` ごとに違う模様のページ。
    fn page(seed: usize) -> Page {
        let ink = (0..120 * 160).map(|at| if (at / 7 * (seed + 3)) % 11 < 3 { 200 } else { 0 });
        Page { width: 120, ink: ink.collect() }
    }

    #[test]
    fn pages_are_paired_by_their_look() {
        let old: Vec<_> = (0..4).map(page).collect();
        assert!(align(&old, &old).iter().all(|(a, b)| a == b));
        let mut new = old.clone();
        new.insert(1, page(9));
        assert_eq!(
            align(&old, &new),
            [
                (Some(0), Some(0)),
                (None, Some(1)),
                (Some(1), Some(2)),
                (Some(2), Some(3)),
                (Some(3), Some(4))
            ]
        );
        assert_eq!(align(&new, &old)[1], (Some(1), None));
        // 1ページの中身がすべて変わっても、増減とはしない。
        assert_eq!(align(&old[..1], &new[1..2]), [(Some(0), Some(0))]);
        assert_eq!(align(&[], &old[..1]), [(None, Some(0))]);
        assert_eq!(align(&[], &[]), []);
    }

    #[test]
    fn only_the_changed_part_is_marked() {
        let old = page(0);
        assert_eq!(marks(&old, &old), Vec::<Mark>::new());
        let mut new = old.clone();
        for y in 80..90 {
            for x in 30..60 {
                new.ink[y * 120 + x] ^= 255;
            }
        }
        let found = marks(&old, &new);
        assert_eq!(found.len(), 1, "{found:?}");
        let [x, y, width, height] = found[0];
        assert!((x - 0.25).abs() < 0.02 && (y - 0.5).abs() < 0.02, "{found:?}");
        assert!((width - 0.25).abs() < 0.03 && (height - 0.0625).abs() < 0.03, "{found:?}");
        // かすかな差は、違いとしない。
        let mut faint = old.clone();
        faint.ink.iter_mut().for_each(|ink| *ink = ink.saturating_add(20));
        assert_eq!(marks(&old, &faint), Vec::<Mark>::new());
    }

    #[test]
    fn one_file_is_kept_for_each_base() {
        let folder = Folder::new(&[("main.tex", b"")]);
        assert!(!is_kept(&folder.0, Base::Before));
        let counts = Counts { overfull: 1, missing: 2 };
        keep(&folder.0, Base::Before, b"one", Counts::default()).unwrap();
        keep(&folder.0, Base::Before, b"two", counts).unwrap();
        assert_eq!(kept(&folder.0, Base::Before), Some((b"two".to_vec(), Some(counts))));
        assert_eq!(kept(&folder.0, Base::Output), None);
        let files = fs::read_dir(folder.0.join(DATA).join("compare")).unwrap().count();
        assert_eq!(files, 2);
    }
}
