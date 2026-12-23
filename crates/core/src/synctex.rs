//! SyncTeX の対応表。ソースの行と、PDF の位置を結び付ける。長さは PDF の単位（1/72 インチ）。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

/// 展開した後の大きさの上限。
const LIMIT: u64 = 512 * 1024 * 1024;
const POINT: f64 = 65_781.76;

#[derive(Clone, Copy, Debug)]
struct Node {
    is_box: bool,
    tag: u32,
    line: u32,
    h: f64,
    v: f64,
    width: f64,
    height: f64,
    depth: f64,
    parent: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// 0 から数えたページ。
    pub page: usize,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Default)]
pub struct Sync {
    inputs: BTreeMap<u32, String>,
    pages: Vec<Vec<Node>>,
}

fn normal(path: &str) -> String {
    let path = path.replace('\\', "/").replace("/./", "/").to_lowercase();
    path.trim_start_matches("./").to_owned()
}

impl Sync {
    pub fn load(path: &Path) -> io::Result<Self> {
        let reader = flate2::read::GzDecoder::new(File::open(path)?);
        Self::parse(BufReader::new(reader.take(LIMIT)))
    }

    fn parse(mut reader: impl BufRead) -> io::Result<Self> {
        let mut sync = Self::default();
        let mut unit = 1.;
        let mut magnification = 1000.;
        let mut offset = (0., 0.);
        let mut open: Vec<usize> = Vec::new();
        let mut last_v = 0.;
        let mut inside = false;
        let mut bytes = Vec::new();
        while reader.read_until(b'\n', &mut bytes)? > 0 {
            let line = String::from_utf8_lossy(&bytes).trim_end().to_owned();
            bytes.clear();
            if let Some(rest) = line.strip_prefix("Input:") {
                if let Some((tag, path)) = rest.split_once(':')
                    && let Ok(tag) = tag.parse()
                {
                    sync.inputs.insert(tag, normal(path));
                }
                continue;
            }
            let value = |name: &str| line.strip_prefix(name)?.trim().parse::<f64>().ok();
            if let Some(found) = value("Magnification:") {
                magnification = found;
            } else if let Some(found) = value("Unit:") {
                unit = found;
            } else if let Some(found) = value("X Offset:") {
                offset.0 = found;
            } else if let Some(found) = value("Y Offset:") {
                offset.1 = found;
            }
            if line.starts_with('{') {
                sync.pages.push(Vec::new());
                open.clear();
                inside = true;
                continue;
            }
            if line.starts_with('}') {
                inside = false;
                continue;
            }
            let (true, Some(page)) = (inside, sync.pages.last_mut()) else { continue };
            let Some(kind) = line.chars().next() else { continue };
            match kind {
                ']' | ')' => {
                    open.pop();
                    continue;
                }
                '[' | '(' | 'h' | 'v' | 'x' | 'k' | 'g' | '$' | 'r' => {}
                _ => continue,
            }
            let scale = unit * magnification / 1000. / POINT;
            let mut parts = line[1..].split(':');
            let mut link = parts.next().unwrap_or("").split(',');
            let mut number = || link.next()?.parse::<u32>().ok();
            let (tag, at) = (number(), number());
            let mut position = parts.next().unwrap_or("").split(',');
            let h = position.next().and_then(|h| h.parse::<f64>().ok());
            let v = match position.next() {
                // 「=」は、すぐ前と同じ高さ。
                Some("=") => Some(last_v),
                other => other.and_then(|v| v.parse::<f64>().ok()),
            };
            let opens = matches!(kind, '[' | '(');
            let node = match (tag, at, h, v) {
                (Some(tag), Some(at), Some(h), Some(v)) => {
                    last_v = v;
                    let mut size = parts
                        .next()
                        .unwrap_or("")
                        .split(',')
                        .map(|n| n.parse::<f64>().unwrap_or(0.));
                    let mut next = || size.next().unwrap_or(0.) * scale;
                    Node {
                        is_box: matches!(kind, '(' | 'h'),
                        tag,
                        line: at,
                        h: (h + offset.0) * scale,
                        v: (v + offset.1) * scale,
                        width: next(),
                        height: next(),
                        depth: next(),
                        parent: open.last().copied(),
                    }
                }
                _ if opens => Node {
                    is_box: false,
                    tag: 0,
                    line: 0,
                    h: 0.,
                    v: 0.,
                    width: 0.,
                    height: 0.,
                    depth: 0.,
                    parent: open.last().copied(),
                },
                _ => continue,
            };
            page.push(node);
            if opens {
                open.push(page.len() - 1);
            }
        }
        Ok(sync)
    }

    fn tags(&self, file: &str) -> Vec<u32> {
        let file = normal(file);
        self.inputs.iter().filter(|(_, path)| **path == file).map(|(tag, _)| *tag).collect()
    }

    /// ソースの行（0 から）に当たる PDF の場所。
    pub fn forward(&self, file: &str, line: usize) -> Option<Place> {
        let tags = self.tags(file);
        let line = u32::try_from(line + 1).ok()?;
        // 大きすぎる箱や幅のない箱は、行の場所として役に立たないので後に回す。
        let mut best: Option<((u32, bool), usize, &Node)> = None;
        for (number, page) in self.pages.iter().enumerate() {
            for node in page.iter().filter(|node| tags.contains(&node.tag) && node.line > 0) {
                // 出力のない行は、次の行を優先して近い所を使う。
                let distance = if node.line >= line {
                    (node.line - line) * 2
                } else {
                    (line - node.line) * 2 + 1
                };
                if distance > 40 || best.is_some_and(|((known, _), ..)| known < distance) {
                    continue;
                }
                let mut target = node;
                while !target.is_box
                    && let Some(parent) = target.parent
                {
                    target = &page[parent];
                }
                let target = if target.is_box { target } else { node };
                let poor = target.width.abs() < 10.
                    || target.height + target.depth > 60.
                    || target.v - target.height < 0.;
                if best.is_none_or(|(known, ..)| (distance, poor) < known) {
                    best = Some(((distance, poor), number, target));
                }
            }
        }
        let (_, page, target) = best?;
        let (x, width) = if target.width < 0. {
            (target.h + target.width, -target.width)
        } else {
            (target.h, target.width)
        };
        Some(Place {
            page,
            x,
            y: target.v - target.height,
            width,
            height: (target.height + target.depth).max(1.),
        })
    }

    /// PDF の場所に当たるソース。`(ファイル, 0 からの行)`
    pub fn inverse(&self, page: usize, x: f64, y: f64) -> Option<(&str, usize)> {
        let nodes = self.pages.get(page)?;
        // 点からの距離が同じなら、小さい箱を選ぶ。
        let gap = |low: f64, high: f64, at: f64| (low - at).max(at - high).max(0.);
        let (number, target) = nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.is_box && node.width > 0. && node.tag > 0)
            .map(|(number, node)| {
                let away = gap(node.h, node.h + node.width, x).hypot(gap(
                    node.v - node.height,
                    node.v + node.depth,
                    y,
                ));
                (number, node, away, node.width * (node.height + node.depth))
            })
            .filter(|(.., away, _)| *away < 24.)
            .min_by(|a, b| a.2.total_cmp(&b.2).then(a.3.total_cmp(&b.3)))
            .map(|(number, node, ..)| (number, node))?;
        let near = nodes
            .iter()
            .filter(|node| node.parent == Some(number) && node.tag > 0)
            .min_by(|a, b| (a.h - x).abs().total_cmp(&(b.h - x).abs()))
            .unwrap_or(target);
        let file = self.inputs.get(&near.tag)?;
        Some((file, (near.line as usize).saturating_sub(1)))
    }
}

/// 比べるための、ファイルの表し方。
pub fn key(path: &Path) -> String {
    normal(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = "SyncTeX Version:1\nInput:1:C:/a/./main.tex\nOutput:pdf\nMagnification:1000\nUnit:1\nX Offset:0\nY Offset:0\nContent:\n!10\n{1\n[1,9:0,0:0,0,0\n(1,5:657817,1315635:6578176,657817,0\nx1,5:657817,1315635\nx1,6:3289088,=\n)\n]\n}1\n";

    #[test]
    fn finds_both_directions() {
        let sync = Sync::parse(DATA.as_bytes()).unwrap();
        let place = sync.forward("C:\\A\\main.tex", 5).unwrap();
        assert_eq!(place.page, 0);
        assert!((place.x - 10.).abs() < 0.1 && (place.y - 10.).abs() < 0.1);
        assert!((place.width - 100.).abs() < 0.1);
        assert_eq!(sync.inverse(0, 52., 15.), Some(("c:/a/main.tex", 5)));
        assert_eq!(sync.inverse(0, 12., 15.), Some(("c:/a/main.tex", 4)));
        assert_eq!(sync.inverse(0, 500., 700.), None);
        assert_eq!(sync.inverse(3, 1., 1.), None);
        assert_eq!(sync.forward("other.tex", 5), None);
    }

    #[test]
    fn broken_data_does_not_panic() {
        for text in ["", "{1\n(\n(1\n)\n)\n)\nx,,:\n", "{1\n(1,2:3\nx1,2:=,=\n", "あ\n{1\nあ\n"] {
            let sync = Sync::parse(text.as_bytes()).unwrap();
            sync.inverse(0, 1., 1.);
            sync.forward("x", 1);
        }
    }
}
