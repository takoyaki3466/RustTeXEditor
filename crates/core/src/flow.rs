//! フローチャート。手順から位置を決め、TikZ に書き出し、読み直す。長さの単位は mm。

use std::collections::{BTreeMap, BTreeSet};

use crate::index::Span;

/// 図の先頭に置く印。
pub(crate) const MARK: &str = "% RustTexEditor flow";
/// 文字の大きさ（pt）と、1行の高さ。
pub const FONT: f32 = 10.;
const LINE: f32 = 4.6;
const EM: f32 = 3.52;
/// 箱と判断の幅、列の間隔。
const WIDTH: f32 = 40.;
const DIAMOND: f32 = 44.;
const PITCH: f32 = 58.;
/// 判断と入出力の、文字を置く幅。ほかの箱は `WIDTH` から 4 を引いたもの。
const INNER: f32 = 24.;
const DATA: f32 = 30.;
/// 縦に通す線の、列の中心からの距離と、線どうしの間隔。
const LANE: f32 = 25.;
const APART: f32 = 2.5;
pub const GAP: f32 = 8.;
pub const SMALLEST_GAP: f32 = 4.;
pub const COLUMNS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Terminal,
    Process,
    Decision,
    Data,
    Routine,
    /// 分けた図の、つなぎの印。
    Connector,
}

impl Shape {
    pub const CHOICES: [(Self, &'static str); 5] = [
        (Self::Terminal, "端子"),
        (Self::Process, "処理"),
        (Self::Decision, "判断"),
        (Self::Data, "入出力"),
        (Self::Routine, "定義済み処理"),
    ];

    fn style(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Process => "process",
            Self::Decision => "decision",
            Self::Data => "data",
            Self::Routine => "routine",
            Self::Connector => "connector",
        }
    }

    fn of(style: &str) -> Option<Self> {
        let all = Self::CHOICES.iter().map(|(shape, _)| *shape).chain([Self::Connector]);
        all.into_iter().find(|shape| shape.style() == style)
    }
}

/// 矢印の行き先。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// 上から順の、次の手順。
    Follow,
    To(usize),
    /// まだ決めていない。
    Unset,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// 並べ替えても変わらない番号。
    pub id: usize,
    pub shape: Shape,
    pub text: String,
    /// 字下げ。
    pub column: usize,
    pub next: Next,
    /// 判断の「いいえ」の行き先。
    pub other: Next,
    /// 判断の、2つの矢印に付ける文字。
    pub labels: [String; 2],
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Flow {
    pub steps: Vec<Step>,
}

/// 並べ方。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub gap: f32,
    /// 折り返した列の数。
    pub fold: usize,
    pub scale: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self { gap: GAP, fold: 1, scale: 1. }
    }
}

/// 手順についての注意。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// 「いいえ」の行き先が未定。決めるまで加えられない。
    Unset,
    Unreached,
    NoNext,
    Endless,
}

impl Trouble {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unset => "行き先を選んでください",
            Self::Unreached => "どこからも来ません",
            Self::NoNext => "行き先がありません",
            Self::Endless => "終わりに着きません",
        }
    }
}

/// 矢印。`branch` は、判断の何番目の行き先か。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrow {
    pub from: usize,
    pub to: usize,
    pub branch: Option<usize>,
}

impl Flow {
    /// 新しい図に、最初から入っている手順。
    pub fn new() -> Self {
        let mut flow = Self::default();
        let first =
            [(Shape::Terminal, "開始"), (Shape::Process, "処理"), (Shape::Terminal, "終了")];
        for (shape, text) in first {
            let at = flow.steps.len();
            flow.insert(at, shape);
            flow.steps[at].text = text.into();
        }
        flow
    }

    pub fn insert(&mut self, at: usize, shape: Shape) -> usize {
        let id = self.steps.iter().map(|step| step.id + 1).max().unwrap_or(0);
        let column = at.checked_sub(1).map_or(0, |before| self.steps[before].column);
        self.steps.insert(
            at,
            Step {
                id,
                shape,
                text: String::new(),
                column,
                next: Next::Follow,
                other: Next::Unset,
                labels: ["はい".into(), "いいえ".into()],
            },
        );
        id
    }

    /// 消した手順へ向かう矢印は、その手順の次へ向ける。
    pub fn remove(&mut self, at: usize) {
        let after = self.target(at, 0).filter(|after| *after != at).map(|at| self.steps[at].id);
        let id = self.steps.remove(at).id;
        for step in &mut self.steps {
            for next in [&mut step.next, &mut step.other] {
                if *next == Next::To(id) {
                    *next = after.filter(|after| *after != step.id).map_or(Next::Unset, Next::To);
                }
            }
            if step.next == Next::Unset {
                step.next = Next::Follow;
            }
        }
        self.tidy();
    }

    /// 上か下の手順と入れ替える。入れ替えた後の場所を返す。
    pub fn shift(&mut self, at: usize, down: bool) -> Option<usize> {
        let other = if down { at + 1 } else { at.checked_sub(1)? };
        if other >= self.steps.len() {
            return None;
        }
        self.steps.swap(at, other);
        self.tidy();
        Some(other)
    }

    /// 字下げを変える。まだ行き先のない「いいえ」があれば、字下げした手順へ向ける。
    pub fn indent(&mut self, at: usize, more: bool) -> bool {
        let old = self.steps[at].column;
        self.steps[at].column = if more { old + 1 } else { old.saturating_sub(1) };
        self.tidy();
        let (new, id) = (self.steps[at].column, self.steps[at].id);
        if new > old
            && let Some(before) = self.steps[..at].iter_mut().rev().find(|step| step.column < new)
            && before.shape == Shape::Decision
            && before.other == Next::Unset
        {
            before.other = Next::To(id);
        }
        new != old
    }

    /// 字下げは、1つ前の手順より1つ深いところまで。
    fn tidy(&mut self) {
        let mut deepest = 0;
        for step in &mut self.steps {
            step.column = step.column.min(deepest).min(COLUMNS - 1);
            deepest = step.column + 1;
        }
    }

    fn is_end(&self, at: usize) -> bool {
        at > 0 && matches!(self.steps[at].shape, Shape::Terminal | Shape::Connector)
    }

    /// 上から順の、次の手順。字下げした手順は飛ばす。
    pub fn follow(&self, at: usize) -> Option<usize> {
        let column = self.steps[at].column;
        (at + 1..self.steps.len()).find(|next| self.steps[*next].column <= column)
    }

    /// 行き先の場所。`branch` は、判断の「いいえ」なら 1。
    pub fn target(&self, at: usize, branch: usize) -> Option<usize> {
        let step = &self.steps[at];
        if self.is_end(at) || branch > 0 && step.shape != Shape::Decision {
            return None;
        }
        match if branch == 0 { step.next } else { step.other } {
            Next::Follow => self.follow(at),
            Next::To(id) => self.steps.iter().position(|step| step.id == id),
            Next::Unset => None,
        }
    }

    pub fn arrows(&self) -> Vec<Arrow> {
        let mut found = Vec::new();
        for (from, step) in self.steps.iter().enumerate() {
            let two = step.shape == Shape::Decision;
            for branch in 0..=usize::from(two) {
                if let Some(to) = self.target(from, branch) {
                    found.push(Arrow { from, to, branch: two.then_some(branch) });
                }
            }
        }
        found
    }

    /// 手順ごとの、いちばん大事な注意。
    pub fn troubles(&self) -> BTreeMap<usize, Trouble> {
        let arrows = self.arrows();
        let spread = |starts: Vec<usize>, back: bool| {
            let mut seen: BTreeSet<usize> = starts.iter().copied().collect();
            let mut left = starts;
            while let Some(at) = left.pop() {
                for arrow in &arrows {
                    let (from, to) =
                        if back { (arrow.to, arrow.from) } else { (arrow.from, arrow.to) };
                    if from == at && seen.insert(to) {
                        left.push(to);
                    }
                }
            }
            seen
        };
        let count = self.steps.len();
        let reached = spread(if count > 0 { vec![0] } else { Vec::new() }, false);
        let ending = spread((0..count).filter(|at| self.is_end(*at)).collect(), true);
        let mut found = BTreeMap::new();
        for (at, step) in self.steps.iter().enumerate() {
            let two = step.shape == Shape::Decision;
            let trouble = if two && self.target(at, 1).is_none() {
                Trouble::Unset
            } else if !self.is_end(at) && self.target(at, 0).is_none() {
                Trouble::NoNext
            } else if !reached.contains(&at) {
                Trouble::Unreached
            } else if !ending.contains(&at) {
                Trouble::Endless
            } else {
                continue;
            };
            found.insert(at, trouble);
        }
        found
    }

    /// 書き出しても変わらない形。番号を並び順にし、順番どおりの行き先をまとめる。
    pub fn plain(&self) -> Self {
        let mut plain = self.clone();
        for (at, step) in plain.steps.iter_mut().enumerate() {
            let two = self.steps[at].shape == Shape::Decision;
            step.id = at;
            step.text = unescape(&escape(step.text.trim()));
            let target = self.target(at, 0);
            step.next = match target {
                Some(to) if Some(to) != self.follow(at) => Next::To(to),
                _ => Next::Follow,
            };
            step.other = self.target(at, 1).map_or(Next::Unset, Next::To);
            if two {
                step.labels = step.labels.clone().map(|text| unescape(&escape(text.trim())));
            } else {
                step.labels = ["はい".into(), "いいえ".into()];
            }
        }
        plain
    }
}

// ---- 位置 ----

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
    /// 判断の、高さに対する幅。
    aspect: f32,
}

/// 箱。`x` と `y` は中心で、`y` は下へ行くほど大きい。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Block {
    pub x: f32,
    pub y: f32,
    pub size: Size,
}

/// 箱のどこから線が出るか。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    South,
    East,
    West,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub arrow: Arrow,
    pub side: Side,
    /// 出る所から、入る所（箱の上）まで。
    pub points: Vec<(f32, f32)>,
}

/// 位置を決めた図。
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub blocks: Vec<Block>,
    pub routes: Vec<Route>,
    /// 左、上、右、下。縮める前の大きさ。
    pub bounds: (f32, f32, f32, f32),
    pub style: Style,
}

impl Layout {
    /// 紙の上での幅と高さ。
    pub fn size(&self) -> (f32, f32) {
        let (left, top, right, bottom) = self.bounds;
        ((right - left) * self.style.scale, (bottom - top) * self.style.scale)
    }
}

fn round(value: f32, digits: i32) -> f32 {
    let part = 10_f32.powi(digits);
    (value * part).round() / part
}

/// 文字の幅の見積もり（em）。
fn breadth(text: &str) -> f32 {
    let mut total = 0.;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c == '\\' {
            // 命令は1文字分とみなす。
            rest = rest.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            total += 0.7;
        } else if !matches!(c, '$' | '{' | '}' | '^' | '_') {
            total += if c.is_ascii_uppercase() {
                0.75
            } else if c.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&c) {
                0.52
            } else {
                1.
            };
        }
    }
    total
}

/// 文字を置く幅。
pub fn inner(shape: Shape) -> f32 {
    match shape {
        Shape::Decision => INNER,
        Shape::Data => DATA,
        Shape::Connector => 8.,
        _ => WIDTH - 4.,
    }
}

pub fn measure(step: &Step) -> Size {
    let inner = inner(step.shape);
    let lines = (breadth(&step.text) * EM / (inner * 0.97)).ceil().max(1.);
    let height = lines * LINE;
    match step.shape {
        Shape::Decision => {
            let aspect = round(((DIAMOND - INNER) / height).min(3.), 2);
            let width = round(INNER + aspect * height, 1);
            Size { width, height: width / aspect, aspect }
        }
        Shape::Connector => Size { width: 8., height: 8., aspect: 1. },
        _ => Size { width: WIDTH, height: round(height + 4., 1), aspect: 1. },
    }
}

/// それぞれの手順の段。矢印が来る手順は、出どころより下に置く。
fn rows(flow: &Flow, arrows: &[Arrow]) -> Vec<usize> {
    let mut rows = vec![0; flow.steps.len()];
    let mut free = [0; COLUMNS];
    for at in 0..flow.steps.len() {
        let column = flow.steps[at].column;
        let above = arrows.iter().filter(|a| a.to == at && a.from < at).map(|a| rows[a.from] + 1);
        // 字下げの始まりは、手前の手順より下。
        let parent = (0..at).rev().find(|before| flow.steps[*before].column < column);
        let row = above.chain(parent.map(|p| rows[p] + 1)).chain([free[column]]).max();
        rows[at] = row.unwrap_or(0);
        free[column] = rows[at] + 1;
    }
    // 使わなかった段を詰める。
    let used: Vec<usize> = rows.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
    rows.iter().map(|row| used.binary_search(row).unwrap_or(0)).collect()
}

/// 高さがなるべくそろうように、段を `parts` 個に分ける。それぞれの始まりを返す。
fn divide(heights: &[f32], parts: usize) -> Vec<usize> {
    let count = heights.len();
    let parts = parts.clamp(1, count.max(1));
    let mut best = vec![vec![f32::MAX; count + 1]; parts + 1];
    let mut from = vec![vec![0; count + 1]; parts + 1];
    best[0][0] = 0.;
    for part in 1..=parts {
        for end in part..=count {
            for start in part - 1..end {
                let tall = best[part - 1][start].max(heights[start..end].iter().sum());
                if tall < best[part][end] {
                    (best[part][end], from[part][end]) = (tall, start);
                }
            }
        }
    }
    let mut starts = Vec::new();
    let mut end = count;
    for part in (1..=parts).rev() {
        end = from[part][end];
        starts.push(end);
    }
    starts.reverse();
    starts
}

pub fn layout(flow: &Flow, style: Style) -> Layout {
    arrange(flow, style, flow.steps.iter().map(measure).collect())
}

struct Places {
    /// 手順の段、折り返しの何番目か、列。
    row: Vec<usize>,
    part: Vec<usize>,
    column: Vec<usize>,
    tops: Vec<f32>,
    pitch: f32,
}

impl Places {
    fn x(&self, part: usize, column: usize) -> f32 {
        part as f32 * self.pitch + column as f32 * PITCH
    }

    /// その列の、`from` より後ろで `to` より前の段が空いているか。
    fn is_free(&self, part: usize, column: usize, rows: std::ops::Range<usize>) -> bool {
        !(0..self.row.len()).any(|at| {
            self.part[at] == part && self.column[at] == column && rows.contains(&self.row[at])
        })
    }
}

/// 列の間を縦に通る線。
struct Lane {
    part: usize,
    /// 左の端が 0。
    number: usize,
    from: f32,
    to: f32,
    target: usize,
    level: usize,
}

fn arrange(flow: &Flow, style: Style, sizes: Vec<Size>) -> Layout {
    let arrows = flow.arrows();
    let row = rows(flow, &arrows);
    let count = row.iter().max().map_or(0, |last| last + 1);
    let mut heights = vec![0_f32; count];
    for (at, size) in sizes.iter().enumerate() {
        heights[row[at]] = heights[row[at]].max(size.height);
    }
    let with_gap: Vec<f32> = heights.iter().map(|height| height + style.gap).collect();
    let starts = divide(&with_gap, style.fold);
    let part_of = |row: usize| starts.iter().rposition(|start| *start <= row).unwrap_or(0);
    let mut tops = vec![0.; count];
    for number in 0..count {
        if !starts.contains(&number) {
            tops[number] = tops[number - 1] + with_gap[number - 1];
        }
    }
    let columns = flow.steps.iter().map(|step| step.column + 1).max().unwrap_or(1);
    let places = Places {
        part: row.iter().map(|row| part_of(*row)).collect(),
        column: flow.steps.iter().map(|step| step.column).collect(),
        tops,
        pitch: columns as f32 * PITCH + 4.,
        row,
    };
    let blocks: Vec<Block> = sizes
        .iter()
        .enumerate()
        .map(|(at, size)| Block {
            x: places.x(places.part[at], places.column[at]),
            y: round(places.tops[places.row[at]] + heights[places.row[at]] / 2., 1),
            size: *size,
        })
        .collect();
    let mut lanes: Vec<Lane> = Vec::new();
    let mut routes = Vec::new();
    for arrow in arrows {
        routes.push(route(flow, &places, &blocks, style, arrow, &mut lanes));
    }
    let mut bounds = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut widen = |x: f32, y: f32| {
        bounds = (bounds.0.min(x), bounds.1.min(y), bounds.2.max(x), bounds.3.max(y));
    };
    for block in &blocks {
        let (w, h) = (block.size.width / 2., block.size.height / 2.);
        widen(block.x - w, block.y - h);
        widen(block.x + w, block.y + h);
    }
    for route in &routes {
        route.points.iter().for_each(|(x, y)| widen(*x, *y));
        if let Some(branch) = route.arrow.branch {
            let text = &flow.steps[route.arrow.from].labels[branch];
            let (x, y) = route.points[0];
            let wide = breadth(text) * EM + 1.5;
            widen(if route.side == Side::West { x - wide } else { x + wide }, y);
        }
    }
    if blocks.is_empty() {
        bounds = (0., 0., 0., 0.);
    }
    Layout { blocks, routes, bounds, style }
}

/// 線の道筋。段の間と列の間だけを通るので、箱に重ならない。
fn route(
    flow: &Flow,
    places: &Places,
    blocks: &[Block],
    style: Style,
    arrow: Arrow,
    lanes: &mut Vec<Lane>,
) -> Route {
    let (from, to) = (arrow.from, arrow.to);
    let (a, b) = (blocks[from], blocks[to]);
    let (part, column) = (places.part[from], places.column[from]);
    let same = part == places.part[to];
    let (first, last) = (places.row[from], places.row[to]);
    let below = same && last > first;
    let end = (b.x, b.y - b.size.height / 2.);
    let south = (a.x, a.y + a.size.height / 2.);
    // 段の上の、横に通す高さ。行き先の列ごとにずらす。
    let level = |at: usize| {
        let share = 0.45 + 0.17 * places.column[at] as f32;
        round(places.tops[places.row[at]] - style.gap * share, 1)
    };
    let other = arrow.branch == Some(1);
    if !other && below && places.is_free(part, column, first + 1..last) {
        if places.column[to] == column {
            return Route { arrow, side: Side::South, points: vec![south, end] };
        }
        let y = level(to);
        let points = vec![south, (a.x, y), (b.x, y), end];
        return Route { arrow, side: Side::South, points };
    }
    if other
        && below
        && places.column[to] > column
        && (column + 1..=places.column[to]).all(|c| places.is_free(part, c, first..first + 1))
        && places.is_free(part, places.column[to], first + 1..last)
    {
        let points = vec![(a.x + a.size.width / 2., a.y), (b.x, a.y), end];
        return Route { arrow, side: Side::East, points };
    }
    // 横から出て、列の間を縦に通り、行き先の段の上へ回る。
    // 判断の「はい」は左、「いいえ」は右。読み直すときも、これで見分ける。
    let east = match arrow.branch {
        Some(branch) => branch == 1,
        None => !same || column > 0,
    };
    let side = if east { Side::East } else { Side::West };
    let sign = if side == Side::East { 1. } else { -1. };
    let slant = if flow.steps[from].shape == Shape::Data { a.size.height * 0.182 } else { 0. };
    let start = (a.x + sign * (a.size.width / 2. - slant), a.y);
    let mut lane = |part: usize, number: usize, y: (f32, f32)| {
        let (low, high) = (y.0.min(y.1), y.0.max(y.1));
        let beside: Vec<usize> = lanes
            .iter()
            .filter(|l| l.part == part && l.number == number && l.target != to)
            .filter(|l| l.from < high + 0.5 && low < l.to + 0.5)
            .map(|l| l.level)
            .collect();
        let level = (0..).find(|level| !beside.contains(level)).unwrap_or(0);
        lanes.push(Lane { part, number, from: low, to: high, target: to, level });
        let away = LANE + APART * level as f32;
        // 左の端だけは、列の左を外へ向かって使う。
        if number == 0 { places.x(part, 0) - away } else { places.x(part, number - 1) + away }
    };
    let columns = places.column.iter().max().map_or(1, |last| last + 1);
    let mut number = if side == Side::East { column + 1 } else { column };
    // 右が空いていれば外側を回り、ほかの線や文字をよける。
    if side == Side::East && (number..columns).all(|c| places.is_free(part, c, first..first + 1)) {
        number = columns;
    }
    let mut points = vec![start];
    if same {
        let y = level(to);
        let x = lane(part, number, (a.y, y));
        points.extend([(x, a.y), (x, y), (b.x, y)]);
    } else {
        // 折り返した先へは、図の上を通る。
        let top = round(-style.gap * 0.45, 1);
        let x = lane(part, number, (a.y, top));
        points.extend([(x, a.y), (x, top)]);
        let y = level(to);
        if places
            .row
            .iter()
            .enumerate()
            .any(|(at, row)| places.part[at] == places.part[to] && *row < last)
        {
            let x = lane(places.part[to], 0, (top, y));
            points.extend([(x, top), (x, y), (b.x, y)]);
        } else {
            points.push((b.x, top));
        }
    }
    points.push(end);
    Route { arrow, side, points }
}

// ---- 文字 ----

const MARKS: [(char, &str); 13] = [
    ('\\', "\\textbackslash{}"),
    ('~', "\\textasciitilde{}"),
    ('^', "\\textasciicircum{}"),
    ('&', "\\&"),
    ('%', "\\%"),
    ('_', "\\_"),
    ('#', "\\#"),
    ('{', "\\{"),
    ('}', "\\}"),
    ('$', "\\$"),
    // 古いフォントの指定では、別の文字になる。
    ('<', "$<$"),
    ('>', "$>$"),
    ('|', "$|$"),
];

/// `$` で始まる文字の先頭にある数式の長さ。括弧の対応が崩れていれば、数式とみなさない。
fn formula(text: &str) -> Option<usize> {
    let mut depth = 0_i32;
    let mut skip = false;
    for (at, c) in text.char_indices().skip(1) {
        if std::mem::take(&mut skip) {
            continue;
        }
        match c {
            '\\' => skip = true,
            '{' => depth += 1,
            '}' => depth -= 1,
            '%' | '#' | '&' => return None,
            '$' => return (depth == 0 && at > 1).then_some(at + 1),
            _ => {}
        }
        if depth < 0 {
            return None;
        }
    }
    None
}

/// 本文の文字にする。`$…$` の数式は残す。
pub fn escape(text: &str) -> String {
    let mut written = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '$'
            && let Some(length) = formula(rest)
        {
            written.push_str(&rest[..length]);
            rest = &rest[length..];
            continue;
        }
        match MARKS.iter().find(|(mark, _)| *mark == c) {
            Some((_, command)) => written.push_str(command),
            None if c.is_control() => written.push(' '),
            None => written.push(c),
        }
        rest = &rest[c.len_utf8()..];
    }
    written
}

pub fn unescape(text: &str) -> String {
    let mut read = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some((mark, command)) = MARKS.iter().find(|(_, command)| rest.starts_with(command)) {
            read.push(*mark);
            rest = &rest[command.len()..];
        } else if c == '$'
            && let Some(length) = formula(rest)
        {
            read.push_str(&rest[..length]);
            rest = &rest[length..];
        } else {
            read.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    read
}

// ---- 書き出しと読み直し ----

fn number(value: f32) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.to_owned() }
}

const STYLES: &str = r"x=1mm, y=1mm, >={Stealth[length=1.8mm]},
every node/.style={font=\fontsize{10pt}{13pt}\selectfont},
box/.style={draw, align=center, inner sep=0pt, text width=36mm, minimum width=40mm},
terminal/.style={box, rounded corners=4mm},
process/.style={box},
decision/.style={box, diamond, text width=24mm},
data/.style={box, trapezium, trapezium left angle=70, trapezium right angle=110,
  trapezium stretches=true, text width=30mm},
routine/.style={box, path picture={
  \draw ([xshift=1.5mm]path picture bounding box.north west)
    -- ([xshift=1.5mm]path picture bounding box.south west)
    ([xshift=-1.5mm]path picture bounding box.north east)
    -- ([xshift=-1.5mm]path picture bounding box.south east);}},
connector/.style={draw, circle, inner sep=0pt, minimum size=8mm},
branch/.style={pos=0, inner sep=0.7mm}";

/// 印の行から `\end{tikzpicture}` まで。行の頭には `indent` を付ける。
pub fn write(flow: &Flow, style: Style, indent: &str, newline: &str) -> String {
    write_sized(flow, style, flow.steps.iter().map(measure).collect(), indent, newline)
}

fn write_sized(flow: &Flow, style: Style, sizes: Vec<Size>, indent: &str, newline: &str) -> String {
    let made = arrange(flow, style, sizes);
    let columns = flow.steps.iter().map(|step| step.column + 1).max().unwrap_or(1);
    let mut lines =
        vec![format!("{MARK} gap={} fold={} columns={columns}", number(style.gap), style.fold)];
    lines.push("\\begin{tikzpicture}[".into());
    if style.scale < 1. {
        lines.push(format!("    scale={}, transform shape,", number(style.scale)));
    }
    lines.extend(STYLES.lines().map(|line| format!("    {line}")));
    lines.push("  ]".into());
    for (at, (step, block)) in flow.steps.iter().zip(&made.blocks).enumerate() {
        let size = match step.shape {
            Shape::Decision => format!(
                ", aspect={}, minimum width={}mm",
                number(block.size.aspect),
                number(block.size.width)
            ),
            Shape::Connector => String::new(),
            _ => format!(", minimum height={}mm", number(block.size.height)),
        };
        lines.push(format!(
            "  \\node[{}{size}] (s{}) at ({}, {}) {{{}}};",
            step.shape.style(),
            at + 1,
            number(block.x),
            number(-block.y),
            escape(step.text.trim())
        ));
    }
    for route in &made.routes {
        let side = match route.side {
            Side::South => "south",
            Side::East => "east",
            Side::West => "west",
        };
        let label = route.arrow.branch.map_or(String::new(), |branch| {
            let place = place_of(route);
            let text = escape(flow.steps[route.arrow.from].labels[branch].trim());
            format!("node[branch, {place}] {{{text}}} ")
        });
        let middle: String = route.points[1..route.points.len() - 1]
            .iter()
            .map(|(x, y)| format!("({}, {}) -- ", number(*x), number(-y)))
            .collect();
        lines.push(format!(
            "  \\draw[->] (s{}.{side}) -- {label}{middle}(s{}.north);",
            route.arrow.from + 1,
            route.arrow.to + 1
        ));
    }
    lines.push("\\end{tikzpicture}".into());
    lines.iter().map(|line| format!("{indent}{line}")).collect::<Vec<_>>().join(newline)
}

/// 矢印の文字を、出る所のどちらに置くか。
pub fn place_of(route: &Route) -> &'static str {
    let up = route.points.get(2).is_some_and(|next| next.1 < route.points[1].1);
    match (route.side, up) {
        (Side::South, _) => "below right",
        (Side::East, false) => "above right",
        (Side::East, true) => "below right",
        (Side::West, false) => "above left",
        (Side::West, true) => "below left",
    }
}

/// ソースにある図。
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub flow: Flow,
    pub style: Style,
}

/// 印の行から `\end{tikzpicture}` までの範囲。`span` は図か `tikzpicture` の範囲。
pub fn locate(text: &str, span: &Span) -> Option<Span> {
    let line = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
    let before = text[..line].trim_end();
    let last = before.rfind('\n').map_or(0, |at| at + 1);
    // `tikzpicture` だけを渡されたときは、印がその前の行にある。
    let from = if text[last..line].trim_start().starts_with(MARK) { last } else { span.start };
    let start = from + text.get(from..span.end)?.find(MARK)?;
    let end = "\\end{tikzpicture}";
    let end = start + text[start..span.end].find(end)? + end.len();
    Some(start..end)
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 波括弧で始まる文字の中身と、その後ろ。
fn braced(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    let mut skip = false;
    for (at, c) in text.char_indices() {
        if std::mem::take(&mut skip) {
            continue;
        }
        match c {
            '\\' => skip = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[1..at], &text[at + 1..]));
                }
            }
            _ if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// TikZ の本体から手順を読む。手で変えられて、書き直すと失われるものがあれば理由を返す。
pub fn read(source: &str) -> Result<Found, &'static str> {
    const CHANGED: &str = "手で変えたところがあり、ここでは直せません";
    let (mark, body) = source.split_once('\n').ok_or(CHANGED)?;
    let settings: BTreeMap<&str, f32> = mark
        .trim()
        .strip_prefix(MARK)
        .ok_or(CHANGED)?
        .split_whitespace()
        .filter_map(|part| part.split_once('='))
        .filter_map(|(key, value)| Some((key, value.parse().ok()?)))
        .collect();
    let get = |key: &str| settings.get(key).copied().ok_or(CHANGED);
    let mut style = Style { gap: get("gap")?, fold: get("fold")? as usize, scale: 1. };
    let columns = get("columns")?;
    if !(1. ..=100.).contains(&style.gap) || !(1..=9).contains(&style.fold) || columns < 1. {
        return Err(CHANGED);
    }
    if let Some((_, rest)) = body.split_once("scale=")
        && let Some((scale, _)) = rest.split_once(", transform shape")
    {
        style.scale = scale.parse().map_err(|_| CHANGED)?;
    }
    let pitch = columns * PITCH + 4.;
    let mut flow = Flow::default();
    let mut sizes = Vec::new();
    let mut targets: BTreeMap<usize, Vec<(usize, Option<String>, bool)>> = BTreeMap::new();
    for line in body.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("\\node[") {
            let step = (|| {
                let (options, rest) = rest.split_once("] (s")?;
                let mut options = options.split(", ");
                let shape = Shape::of(options.next()?)?;
                let sizes: BTreeMap<&str, f32> = options
                    .filter_map(|part| part.split_once('='))
                    .filter_map(|(key, v)| Some((key, v.trim_end_matches("mm").parse().ok()?)))
                    .collect();
                let (name, rest) = rest.split_once(") at (")?;
                let (place, rest) = rest.split_once(") ")?;
                let x: f32 = place.split_once(", ")?.0.parse().ok()?;
                let (text, end) = braced(rest)?;
                let size = match shape {
                    Shape::Decision => {
                        let (width, aspect) = (*sizes.get("minimum width")?, *sizes.get("aspect")?);
                        Size { width, height: width / aspect, aspect }
                    }
                    Shape::Connector => Size { width: 8., height: 8., aspect: 1. },
                    _ => Size { width: WIDTH, height: *sizes.get("minimum height")?, aspect: 1. },
                };
                let column = ((x + 1.).rem_euclid(pitch) / PITCH) as usize;
                let good = end == ";" && size.height.is_finite() && size.height > 0.;
                (good && column < COLUMNS).then(|| (name.parse().ok(), shape, text, column, size))
            })();
            let (name, shape, text, column, size) = step.ok_or(CHANGED)?;
            let at = flow.steps.len();
            if name != Some(at + 1) {
                return Err(CHANGED);
            }
            flow.insert(at, shape);
            flow.steps[at].text = unescape(text);
            flow.steps[at].column = column;
            sizes.push(size);
        } else if let Some(rest) = line.strip_prefix("\\draw[->] (s") {
            let arrow = (|| {
                let (from, rest) = rest.split_once('.')?;
                let from: usize = from.parse().ok()?;
                let (_, last) = rest.rsplit_once("(s")?;
                let to: usize = last.strip_suffix(".north);")?.parse().ok()?;
                let label = rest
                    .split_once("node[branch, ")
                    .and_then(|(_, rest)| Some(unescape(braced(rest.split_once("] ")?.1)?.0)));
                Some((from.checked_sub(1)?, to.checked_sub(1)?, label, rest.starts_with("east")))
            })();
            let (from, to, label, east) = arrow.ok_or(CHANGED)?;
            targets.entry(from).or_default().push((to, label, east));
        }
    }
    let count = flow.steps.len();
    if count == 0 {
        return Err(CHANGED);
    }
    for (from, found) in targets {
        if from >= count || found.iter().any(|(to, ..)| *to >= count) {
            return Err(CHANGED);
        }
        for (to, label, east) in found {
            let next = Next::To(flow.steps[to].id);
            let step = &mut flow.steps[from];
            let branch = usize::from(east && step.shape == Shape::Decision);
            if branch == 0 {
                step.next = next
            } else {
                step.other = next
            }
            if let Some(label) = label {
                step.labels[branch] = label;
            }
        }
    }
    let flow = flow.plain();
    let again = write_sized(&flow, style, sizes, "", "\n");
    if squeeze(&again) != squeeze(source) {
        return Err(CHANGED);
    }
    Ok(Found { flow, style })
}

// ---- はみ出しの直し方 ----

/// 図に使える幅と高さ。題の分は引いてある。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    pub width: f32,
    pub height: f32,
}

impl Limit {
    pub fn holds(&self, layout: &Layout) -> bool {
        let (width, height) = layout.size();
        width <= self.width && height <= self.height
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Remedy {
    pub label: String,
    /// 気を付けること。
    pub risk: String,
    pub style: Style,
    /// 分けた図。1つなら元のまま。
    pub flows: Vec<Flow>,
}

/// 当てはまる直し方を、軽いものから順に。
pub fn remedies(flow: &Flow, limit: Limit, shrink: bool, split: bool) -> Vec<Remedy> {
    let fits = |flow: &Flow, style: Style| limit.holds(&layout(flow, style));
    let plain = Style::default();
    let tight = Style { gap: SMALLEST_GAP, ..plain };
    let mut found = Vec::new();
    if flow.steps.is_empty() || fits(flow, plain) {
        return found;
    }
    let mut add = |label: String, risk: String, style: Style, flows: Vec<Flow>| {
        found.push(Remedy { label, risk, style, flows });
    };
    let one = || vec![flow.clone()];
    let gap = (SMALLEST_GAP as usize..GAP as usize)
        .rev()
        .map(|gap| Style { gap: gap as f32, ..plain })
        .find(|style| fits(flow, *style));
    if let Some(style) = gap {
        add("間隔を詰める".into(), String::new(), style, one());
    }
    let fold =
        |base: Style| (2..=3).map(|fold| Style { fold, ..base }).find(|style| fits(flow, *style));
    let folded = fold(plain);
    if let Some(style) = folded {
        add(format!("{}列に折り返す", style.fold), String::new(), style, one());
    }
    let scale = |base: Style| {
        let (width, height) = layout(flow, base).size();
        let scale = (limit.width / width).min(limit.height / height).min(1.);
        // 小さくするほうへ丸める。
        let scale = (scale * 100.).floor() / 100.;
        (scale * FONT >= 6.).then_some(Style { scale, ..base })
    };
    let risk = |style: Style| {
        let size = style.scale * FONT;
        let small = size < 8.;
        if small {
            format!("文字が小さくなります（{size:.1}pt）")
        } else {
            String::new()
        }
    };
    let scaled = scale(plain).filter(|_| shrink);
    if let Some(style) = scaled {
        add("全体を縮める".into(), risk(style), style, one());
    }
    if split {
        let parts = [plain, tight]
            .into_iter()
            .find_map(|style| self::split(flow, style, limit).map(|flows| (style, flows)));
        if let Some((style, flows)) = parts {
            add("2つの図に分ける".into(), String::new(), style, flows);
        }
    }
    if gap.is_none() {
        if folded.is_none()
            && let Some(style) = fold(tight)
        {
            let label = format!("間隔を詰めて、{}列に折り返す", style.fold);
            add(label, String::new(), style, one());
        }
        if scaled.is_none_or(|style| style.scale * FONT < 8.)
            && shrink
            && let Some(style) = scale(tight)
        {
            add("間隔を詰めて、全体を縮める".into(), risk(style), style, one());
        }
    }
    found
}

/// それぞれが収まるように、2つの図に分ける。
pub fn split(flow: &Flow, style: Style, limit: Limit) -> Option<Vec<Flow>> {
    divided(flow, |part| limit.holds(&layout(part, style)))
}

/// 前半がなるべく長くなるように、2つに分ける。つなぎの印は1組だけ使う。
fn divided(flow: &Flow, fits: impl Fn(&Flow) -> bool) -> Option<Vec<Flow>> {
    let flow = flow.plain();
    let arrows = flow.arrows();
    let used: BTreeSet<&str> = flow
        .steps
        .iter()
        .filter(|step| step.shape == Shape::Connector)
        .map(|step| step.text.as_str())
        .collect();
    let letter = ('A'..='Z').map(String::from).find(|letter| !used.contains(letter.as_str()))?;
    (1..flow.steps.len()).rev().find_map(|cut| {
        if flow.steps[cut].column > 0 {
            return None;
        }
        let mut entry = None;
        for arrow in &arrows {
            match (arrow.from < cut, arrow.to < cut) {
                (true, true) | (false, false) => {}
                (true, false) if entry.is_none_or(|entry| entry == arrow.to) => {
                    entry = Some(arrow.to);
                }
                // 戻る矢印や、行き先が2つある所では切らない。
                _ => return None,
            }
        }
        let entry = entry?;
        let mut first = Flow { steps: flow.steps[..cut].to_vec() };
        let sign = first.insert(cut, Shape::Connector);
        first.steps[cut].text = letter.clone();
        first.steps[cut].column = 0;
        for (at, step) in first.steps[..cut].iter_mut().enumerate() {
            if flow.target(at, 0) == Some(entry) {
                step.next = Next::To(sign);
            }
            if flow.target(at, 1) == Some(entry) {
                step.other = Next::To(sign);
            }
        }
        let mut second = Flow { steps: flow.steps[cut..].to_vec() };
        let start = second.insert(0, Shape::Connector);
        let start = second.steps.iter().position(|step| step.id == start)?;
        second.steps[start].text = letter.clone();
        second.steps[start].next = Next::To(entry);
        let parts = [first.plain(), second.plain()];
        (parts.iter().all(&fits) && joined(&parts) == Some(connections(&flow)))
            .then(|| parts.to_vec())
    })
}

/// 手順と矢印。つなぎの印を取り除いて、元の図と比べる。
type Connections = (Vec<(Shape, String)>, Vec<Arrow>);

pub fn connections(flow: &Flow) -> Connections {
    let steps = flow.steps.iter().map(|step| (step.shape, step.text.clone())).collect();
    (steps, flow.arrows())
}

fn joined(parts: &[Flow; 2]) -> Option<Connections> {
    let [first, second] = parts;
    let cut = first.steps.len() - 1;
    let entry = second.target(0, 0)?;
    let (mut steps, mut arrows) = connections(first);
    steps.pop();
    for arrow in &mut arrows {
        if arrow.to == cut {
            arrow.to = cut + entry - 1;
        }
    }
    let (more, next) = connections(second);
    steps.extend(more.into_iter().skip(1));
    arrows.extend(next.into_iter().filter(|arrow| arrow.from > 0).map(|arrow| Arrow {
        from: arrow.from + cut - 1,
        to: arrow.to + cut - 1,
        ..arrow
    }));
    Some((steps, arrows))
}

/// 直した後の図に、手順と矢印がすべて残っているか。
pub fn is_whole(flow: &Flow, remedy: &Remedy, written: &[String]) -> bool {
    let read: Option<Vec<Flow>> =
        written.iter().map(|text| read(text).ok().map(|found| found.flow)).collect();
    let Some(read) = read else { return false };
    let whole = connections(&flow.plain());
    match (read.as_slice(), remedy.flows.len()) {
        ([one], 1) => connections(one) == whole,
        ([first, second], 2) => joined(&[first.clone(), second.clone()]) == Some(whole),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `形 字下げ 文字 > 行き先 / 行き先` を1行に1つ。行き先は行の番号（1から）。
    pub(super) fn flow(text: &str) -> Flow {
        let mut flow = Flow::default();
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        for (at, line) in lines.iter().enumerate() {
            let (kind, rest) = line.split_once(' ').unwrap();
            let shape = match kind.trim_start_matches('-') {
                "t" => Shape::Terminal,
                "p" => Shape::Process,
                "d" => Shape::Decision,
                "i" => Shape::Data,
                _ => Shape::Routine,
            };
            flow.insert(at, shape);
            let step = &mut flow.steps[at];
            step.column = kind.chars().filter(|c| *c == '-').count();
            let (words, goals) = rest.split_once(" > ").unwrap_or((rest, ""));
            step.text = words.into();
            let mut goals = goals.split(" / ").map(|goal| goal.trim().parse::<usize>().ok());
            if let Some(Some(goal)) = goals.next() {
                step.next = Next::To(goal - 1);
            }
            if let Some(Some(goal)) = goals.next() {
                step.other = Next::To(goal - 1);
            }
        }
        flow
    }

    const LOOP: &str = "t 開始\ni データを読む\nd 残りがあるか > _ / 7\np 1件を処理する\n\
        d 正しいか > 3 / 6\n-p 記録する_1 > 3\nt 終了";
    const BRANCH: &str =
        "t 開始\nd $x > 0$ か > 4 / 3\n-p 負の処理 & 100% > 5\np 正の処理\nr 保存\nt 終了";

    fn long(count: usize) -> Flow {
        let mut flow = Flow::new();
        for at in 0..count {
            flow.insert(at + 1, Shape::Process);
            flow.steps[at + 1].text = format!("手順 {at}");
        }
        flow
    }

    /// 線は、つながる箱のほかの箱に重ならない。
    fn check_lines(flow: &Flow, style: Style) {
        let made = layout(flow, style);
        for route in &made.routes {
            for (number, pair) in route.points.windows(2).enumerate() {
                let ((ax, ay), (bx, by)) = (pair[0], pair[1]);
                assert!((ax - bx).abs() < 0.01 || (ay - by).abs() < 0.01, "斜めの線：{route:?}");
                for (at, block) in made.blocks.iter().enumerate() {
                    let ends = number == 0 && at == route.arrow.from
                        || number + 2 == route.points.len() && at == route.arrow.to;
                    let (w, h) = (block.size.width / 2. - 0.1, block.size.height / 2. - 0.1);
                    let apart = ax.max(bx) < block.x - w
                        || block.x + w < ax.min(bx)
                        || ay.max(by) < block.y - h
                        || block.y + h < ay.min(by);
                    assert!(ends || apart, "{:?} が {at} に重なる\n{made:?}", route);
                }
            }
        }
        for (at, a) in made.blocks.iter().enumerate() {
            for b in &made.blocks[at + 1..] {
                let apart = (a.x - b.x).abs() >= (a.size.width + b.size.width) / 2.
                    || (a.y - b.y).abs() + 0.2 >= (a.size.height + b.size.height) / 2.;
                assert!(apart, "箱が重なる");
            }
        }
    }

    fn round_trip(flow: &Flow, style: Style) {
        for newline in ["\n", "\r\n"] {
            let written = write(flow, style, "  ", newline);
            let found = read(written.trim_start()).unwrap_or_else(|e| panic!("{e}\n{written}"));
            assert_eq!(found, Found { flow: flow.plain(), style }, "{written}");
            assert_eq!(write(&found.flow, style, "  ", newline), written);
        }
    }

    #[test]
    fn flows_are_read_back() {
        for text in [LOOP, BRANCH] {
            for gap in [8., 4.] {
                for fold in 1..=3 {
                    for scale in [1., 0.73] {
                        let style = Style { gap, fold, scale };
                        check_lines(&flow(text), style);
                        round_trip(&flow(text), style);
                    }
                }
            }
        }
    }

    #[test]
    fn random_flows_survive() {
        let mut seed = 7_u64;
        let mut roll = |limit: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963);
            (seed >> 33) as usize % limit
        };
        let words = [
            "処理",
            "$a_{1}<b$",
            "100% & #1_x",
            "a<b|c",
            "\\alpha ~^{}",
            "$",
            "",
            "長い文字の入った手順です",
        ];
        for _ in 0..600 {
            let mut flow = Flow::new();
            for _ in 0..roll(12) {
                let at = 1 + roll(flow.steps.len());
                flow.insert(at, Shape::CHOICES[roll(5)].0);
                flow.steps[at].text = words[roll(words.len())].into();
                if roll(2) == 0 {
                    flow.indent(at, true);
                }
                let ids: Vec<usize> = flow.steps.iter().map(|step| step.id).collect();
                if roll(3) == 0 {
                    flow.steps[at].next = Next::To(ids[roll(ids.len())]);
                }
                flow.steps[at].other = Next::To(ids[roll(ids.len())]);
                match roll(6) {
                    0 => _ = flow.shift(at, roll(2) == 0),
                    1 if flow.steps.len() > 3 => flow.remove(at),
                    _ => {}
                }
            }
            for step in &mut flow.steps {
                if step.shape == Shape::Decision && step.other == Next::Unset {
                    step.other = Next::To(step.id);
                }
            }
            let style = Style { fold: 1 + roll(3), ..Style::default() };
            check_lines(&flow, style);
            round_trip(&flow, style);
        }
    }

    #[test]
    fn hand_edits_are_not_lost() {
        let source = write(&flow(LOOP), Style::default(), "", "\n");
        // 文字だけの変更は、読める。
        let edited = source.replace("1件を処理する", "2件をまとめて処理する");
        assert_eq!(read(&edited).unwrap().flow.steps[3].text, "2件をまとめて処理する");
        for (from, to) in [
            ("(s4) at (0,", "(s4) at (3,"),
            ("minimum width=40mm", "minimum width=40mm, fill=red"),
            ("\\end{tikz", "\\draw (0,0) circle (1);\n\\end{tikz"),
            ("{1件を処理する};", "{1件を処理する}; % 大事"),
            ("gap=8", "gap=x"),
        ] {
            assert!(source.contains(from), "{from}");
            assert!(read(&source.replace(from, to)).is_err(), "{to}");
        }
        assert!(read("\\begin{tikzpicture}\n\\end{tikzpicture}").is_err());
    }

    #[test]
    fn pictures_are_located_by_the_mark() {
        let source = write(&Flow::new(), Style::default(), "  ", "\n");
        let text = format!("a\n\\begin{{figure}}\n{source}\n\\end{{figure}}\n");
        let start = text.find("\\begin{figure}").unwrap();
        let found = locate(&text, &(start..text.len())).unwrap();
        assert_eq!(&text[found.clone()], source.trim_start());
        let inner = text.find("\\begin{tikz").unwrap();
        assert_eq!(locate(&text, &(inner..found.end)), Some(found));
        let own = "\\begin{tikzpicture}\\end{tikzpicture}";
        assert_eq!(locate(own, &(0..own.len())), None);
    }

    #[test]
    fn mistakes_are_found() {
        assert!(Flow::new().troubles().is_empty());
        assert!(flow(LOOP).troubles().is_empty());
        let found = |text: &str| flow(text).troubles();
        assert_eq!(found("t 始\nd 判断\nt 終")[&1], Trouble::Unset);
        assert_eq!(found("t 始\np a > 4\np b\nt 終")[&2], Trouble::Unreached);
        assert_eq!(found("t 始\np a")[&1], Trouble::NoNext);
        assert_eq!(found("t 始\np a > 2\nt 終")[&1], Trouble::Endless);
    }

    #[test]
    fn rows_can_be_edited() {
        let mut flow = flow("t 始\nd 判断\np a\np b\nt 終");
        assert!(flow.indent(2, true));
        assert_eq!(flow.steps[1].other, Next::To(2));
        assert_eq!((flow.target(1, 0), flow.target(2, 0)), (Some(3), Some(3)));
        assert!(!flow.indent(2, true), "2つ以上は深くできない");
        flow.remove(2);
        assert_eq!(flow.target(1, 1), Some(2));
        assert_eq!(flow.shift(0, false), None);
        assert_eq!(flow.shift(1, true), Some(2));
        assert_eq!(flow.steps[2].text, "判断");
    }

    #[test]
    fn text_is_escaped_and_read_back() {
        assert_eq!(escape("a_1 & 50% #2"), "a\\_1 \\& 50\\% \\#2");
        assert_eq!(escape("$x_1$ が 5$"), "$x_1$ が 5\\$");
        assert_eq!(escape("x>0"), "x$>$0");
        for text in ["a_1 & 50% #2", "$x_1$ が 5$", "x>0", "\\n~^{}", "${$"] {
            assert_eq!(unescape(&escape(text)), text);
        }
    }

    #[test]
    fn tall_flows_have_remedies() {
        let limit = Limit { width: 160., height: 220. };
        assert!(remedies(&Flow::new(), limit, true, true).is_empty());
        let labels = |count: usize, limit: Limit| {
            let flow = long(count);
            let found = remedies(&flow, limit, true, true);
            for remedy in &found {
                let written: Vec<String> =
                    remedy.flows.iter().map(|flow| write(flow, remedy.style, "", "\n")).collect();
                for flow in &remedy.flows {
                    assert!(limit.holds(&layout(flow, remedy.style)), "{}", remedy.label);
                }
                assert!(is_whole(&flow, remedy, &written), "{}", remedy.label);
            }
            found.into_iter().map(|remedy| remedy.label).collect::<Vec<_>>()
        };
        let all = ["間隔を詰める", "2列に折り返す", "全体を縮める", "2つの図に分ける"];
        assert_eq!(labels(13, limit), all);
        let both = "間隔を詰めて、全体を縮める";
        assert_eq!(labels(17, limit), [all[1], all[2], all[3], both]);
        // 6pt を下回るほどは縮めない。
        assert_eq!(labels(20, limit), [all[1], all[3], both]);
        let narrow = Limit { width: 90., height: 220. };
        assert_eq!(
            labels(16, narrow),
            ["全体を縮める", "2つの図に分ける", "間隔を詰めて、全体を縮める"]
        );
        assert_eq!(remedies(&long(13), limit, false, false).len(), 2);
    }

    #[test]
    fn loops_are_not_cut() {
        let mut flow = long(24);
        let id = flow.steps[1].id;
        let last = flow.steps.len() - 2;
        flow.steps[last].shape = Shape::Decision;
        flow.steps[last].other = Next::To(id);
        let limit = Limit { width: 90., height: 220. };
        let found = remedies(&flow, limit, true, true);
        assert!(found.iter().all(|remedy| remedy.flows.len() == 1));
    }
}
