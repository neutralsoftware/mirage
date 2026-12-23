//! Graphs drawn with box characters, so they look the same on screen, in a terminal and in notes.

use std::collections::BTreeMap;

use crate::flow::EdgeKind;
use crate::types::Address;

/// What a character of the drawing belongs to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ink {
    #[default]
    Blank,
    Border(usize),
    Text(usize),
    Edge(EdgeKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextGraph {
    pub rows: Vec<Vec<(char, Ink)>>,
    /// Position of each node, border included.
    pub nodes: Vec<Placed>,
    pub width: usize,
}

impl std::fmt::Display for TextGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for row in &self.rows {
            let line: String = row.iter().map(|(c, _)| c).collect();
            writeln!(f, "{}", line.trim_end())?;
        }
        Ok(())
    }
}

const GAP: i64 = 3;

/// A node, or the vertical line of an edge passing through a layer.
#[derive(Clone, Debug)]
struct Item {
    node: Option<usize>,
    layer: usize,
    width: i64,
    x: i64,
    above: Vec<usize>,
    below: Vec<usize>,
    kind: EdgeKind,
}

impl Item {
    fn center(&self) -> i64 {
        self.x + self.width / 2
    }
}

/// A line inside the channel between two layers. Channel `n` lies above layer `n`.
struct Net {
    channel: usize,
    /// Item and whether the line leaves it downwards.
    ends: [(usize, bool); 2],
    x: [i64; 2],
    kind: EdgeKind,
    /// The second end is the top of a node.
    arrow: bool,
    track: usize,
}

impl TextGraph {
    /// Draws nodes in layers from top to bottom. The first node is the entry.
    pub fn draw(texts: &[Vec<String>], edges: &[(usize, usize, EdgeKind)]) -> Self {
        if texts.is_empty() {
            return Self::default();
        }
        let layers = assign_layers(texts.len(), edges);
        let depth = layers.iter().max().map_or(0, |l| l + 1);
        let mut items: Vec<Item> = texts
            .iter()
            .enumerate()
            .map(|(n, text)| {
                let longest = text
                    .iter()
                    .map(|line| line.chars().count())
                    .max()
                    .unwrap_or(0);
                Item {
                    node: Some(n),
                    layer: layers[n],
                    width: longest.max(5) as i64 + 4,
                    x: 0,
                    above: Vec::new(),
                    below: Vec::new(),
                    kind: EdgeKind::Always,
                }
            })
            .collect();
        let mut nets = Vec::new();
        for &(from, to, kind) in edges {
            connect(&mut items, &mut nets, from, to, kind);
        }

        let mut order: Vec<Vec<usize>> = vec![Vec::new(); depth];
        for (n, item) in items.iter().enumerate() {
            order[item.layer].push(n);
        }
        sort_layers(&items, &mut order);
        place(&mut items, &order);
        attach(&items, &mut nets);
        let tracks: Vec<usize> = (0..=depth)
            .map(|channel| assign_tracks(&mut nets, channel))
            .collect();
        paint(texts, &items, &nets, &order, &tracks)
    }
}

/// Longest path from the entry, ignoring edges that go back.
fn assign_layers(count: usize, edges: &[(usize, usize, EdgeKind)]) -> Vec<usize> {
    let mut next = vec![Vec::new(); count];
    let mut reached = vec![false; count];
    for &(from, to, _) in edges {
        next[from].push(to);
        reached[to] = true;
    }
    // Blocks only reached through a jump table go below the code in front of them.
    for node in 1..count {
        if !reached[node] {
            next[node - 1].push(node);
        }
    }
    // Depth-first, without recursion. Finished nodes come out in reverse topological order.
    let mut state = vec![0u8; count];
    let mut finished = Vec::with_capacity(count);
    let mut forward = vec![Vec::new(); count];
    for root in 0..count {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        let mut stack = vec![(root, 0)];
        while let Some((node, at)) = stack.last_mut() {
            if let Some(&to) = next[*node].get(*at) {
                let from = *node;
                *at += 1;
                if state[to] != 1 {
                    forward[from].push(to);
                }
                if state[to] == 0 {
                    state[to] = 1;
                    stack.push((to, 0));
                }
            } else {
                state[*node] = 2;
                finished.push(*node);
                stack.pop();
            }
        }
    }
    let mut layers = vec![0; count];
    for &node in finished.iter().rev() {
        for &to in &forward[node] {
            layers[to] = layers[to].max(layers[node] + 1);
        }
    }
    layers
}

/// Adds the lines of an edge, with an item for every layer it passes.
fn connect(items: &mut Vec<Item>, nets: &mut Vec<Net>, from: usize, to: usize, kind: EdgeKind) {
    let (top, bottom) = (items[from].layer, items[to].layer);
    let pass = |items: &mut Vec<Item>, layer: usize| {
        items.push(Item {
            node: None,
            layer,
            width: 1,
            x: 0,
            above: Vec::new(),
            below: Vec::new(),
            kind,
        });
        items.len() - 1
    };
    let net = |channel, a: (usize, bool), b: (usize, bool), arrow| Net {
        channel,
        ends: [a, b],
        x: [0; 2],
        kind,
        arrow,
        track: usize::MAX,
    };
    if top < bottom {
        let mut last = from;
        for layer in top + 1..=bottom {
            let item = if layer == bottom {
                to
            } else {
                pass(items, layer)
            };
            items[last].below.push(item);
            items[item].above.push(last);
            nets.push(net(layer, (last, true), (item, false), layer == bottom));
            last = item;
        }
        return;
    }
    // Back edges leave below, climb past every layer in between and enter from above.
    let mut last = pass(items, top);
    nets.push(net(top + 1, (from, true), (last, true), false));
    for layer in (bottom..top).rev() {
        let item = pass(items, layer);
        items[item].below.push(last);
        items[last].above.push(item);
        nets.push(net(layer + 1, (item, true), (last, false), false));
        last = item;
    }
    nets.push(net(bottom, (last, false), (to, false), true));
}

/// Reduces crossings by moving items towards the average position of their neighbours.
fn sort_layers(items: &[Item], order: &mut [Vec<usize>]) {
    let mut position = vec![0.0f64; items.len()];
    let number = |layer: &[usize], position: &mut [f64]| {
        for (at, &item) in layer.iter().enumerate() {
            position[item] = (at as f64 + 0.5) / layer.len() as f64;
        }
    };
    for layer in order.iter() {
        number(layer, &mut position);
    }
    for round in 0..8 {
        let downwards = round % 2 == 0;
        let count = order.len();
        for step in 0..count {
            let layer = if downwards { step } else { count - 1 - step };
            let weight = |item: usize| {
                let near = if downwards {
                    &items[item].above
                } else {
                    &items[item].below
                };
                match near.len() {
                    0 => position[item],
                    n => near.iter().map(|&other| position[other]).sum::<f64>() / n as f64,
                }
            };
            let mut weighted: Vec<(f64, usize)> = order[layer]
                .iter()
                .map(|&item| (weight(item), item))
                .collect();
            weighted.sort_by(|a, b| a.0.total_cmp(&b.0));
            order[layer] = weighted.into_iter().map(|(_, item)| item).collect();
            number(&order[layer], &mut position);
        }
    }
}

/// Positions close to the wanted ones, in order and at least `space(a, b)` apart.
fn spread(wanted: &[i64], space: impl Fn(usize) -> i64) -> Vec<i64> {
    let mut left = wanted.to_vec();
    let mut right = wanted.to_vec();
    for n in 1..wanted.len() {
        left[n] = left[n].max(left[n - 1] + space(n - 1));
    }
    for n in (0..wanted.len().saturating_sub(1)).rev() {
        right[n] = right[n].min(right[n + 1] - space(n));
    }
    left.iter()
        .zip(&right)
        .map(|(l, r)| (l + r).div_euclid(2))
        .collect()
}

fn place(items: &mut [Item], order: &[Vec<usize>]) {
    for round in 0..7 {
        let downwards = round % 2 == 0;
        for step in 0..order.len() {
            let layer = &order[if downwards {
                step
            } else {
                order.len() - 1 - step
            }];
            let wanted: Vec<i64> = layer
                .iter()
                .map(|&n| {
                    let item = &items[n];
                    let near = if downwards { &item.above } else { &item.below };
                    let center = match near.len() as i64 {
                        0 => item.center(),
                        count => near
                            .iter()
                            .map(|&o| items[o].center())
                            .sum::<i64>()
                            .div_euclid(count),
                    };
                    center - item.width / 2
                })
                .collect();
            let placed = spread(&wanted, |n| items[layer[n]].width + GAP);
            // Rounding may leave neighbours one short.
            let mut free = i64::MIN;
            for (&n, x) in layer.iter().zip(placed) {
                items[n].x = x.max(free);
                free = items[n].x + items[n].width + GAP;
            }
        }
    }
    let first = items.iter().map(|item| item.x).min().unwrap_or(0);
    for item in items {
        item.x -= first - 1;
    }
}

/// Decides where lines touch the borders of their nodes.
fn attach(items: &[Item], nets: &mut [Net]) {
    for net in nets.iter_mut() {
        for end in 0..2 {
            net.x[end] = items[net.ends[end].0].center();
        }
    }
    // Lower borders first, so that upper ones can line up with them.
    for downwards in [true, false] {
        let mut ports: BTreeMap<usize, Vec<(i64, usize, usize)>> = BTreeMap::new();
        for (n, net) in nets.iter().enumerate() {
            for end in 0..2 {
                let (item, down) = net.ends[end];
                if items[item].node.is_some() && down == downwards {
                    ports
                        .entry(item)
                        .or_default()
                        .push((net.x[1 - end], n, end));
                }
            }
        }
        for (item, mut ports) in ports {
            ports.sort_unstable();
            let (low, high) = (items[item].x + 1, items[item].x + items[item].width - 2);
            let count = ports.len() as i64;
            let apart = if count > 1 {
                ((high - low) / (count - 1)).clamp(0, 2)
            } else {
                0
            };
            let wanted: Vec<i64> = ports.iter().map(|p| p.0.clamp(low, high)).collect();
            for (n, (x, &(_, net, end))) in spread(&wanted, |_| apart)
                .into_iter()
                .zip(&ports)
                .enumerate()
            {
                let n = n as i64;
                nets[net].x[end] = x.clamp(low + n * apart, high - (count - 1 - n) * apart);
            }
        }
    }
}

/// Gives every line that bends a row of its own where it would touch another. Returns the rows.
fn assign_tracks(nets: &mut [Net], channel: usize) -> usize {
    let mut open: Vec<usize> = (0..nets.len())
        .filter(|&n| {
            let net = &nets[n];
            net.channel == channel && (net.x[0] != net.x[1] || net.ends[0].1 == net.ends[1].1)
        })
        .collect();
    open.sort_by_key(|&n| {
        (
            nets[n].x[0].min(nets[n].x[1]),
            nets[n].x[0].max(nets[n].x[1]),
        )
    });
    // Where one line comes down and another starts to go down, the first has to turn earlier.
    let column = |net: &Net, down: bool| {
        (0..2)
            .filter(|&end| net.ends[end].1 == down)
            .map(|end| net.x[end])
            .collect::<Vec<_>>()
    };
    let mut track = 0;
    while !open.is_empty() {
        let blocked = |n: usize| {
            let lower = column(&nets[n], false);
            open.iter().any(|&other| {
                other != n && column(&nets[other], true).iter().any(|x| lower.contains(x))
            })
        };
        let mut chosen: Vec<usize> = Vec::new();
        let mut free = i64::MIN;
        for &n in &open {
            let start = nets[n].x[0].min(nets[n].x[1]);
            if start > free && !blocked(n) {
                free = nets[n].x[0].max(nets[n].x[1]) + 1;
                chosen.push(n);
            }
        }
        if chosen.is_empty() {
            chosen.push(open[0]);
        }
        for &n in &chosen {
            nets[n].track = track;
        }
        open.retain(|n| !chosen.contains(n));
        track += 1;
    }
    track
}

const NORTH: u8 = 1;
const EAST: u8 = 2;
const SOUTH: u8 = 4;
const WEST: u8 = 8;

fn line_char(mask: u8) -> char {
    match mask {
        m if m == NORTH | SOUTH || m == NORTH || m == SOUTH => '│',
        m if m == EAST | WEST || m == EAST || m == WEST => '─',
        m if m == SOUTH | EAST => '╭',
        m if m == SOUTH | WEST => '╮',
        m if m == NORTH | EAST => '╰',
        m if m == NORTH | WEST => '╯',
        m if m == NORTH | SOUTH | EAST => '├',
        m if m == NORTH | SOUTH | WEST => '┤',
        m if m == SOUTH | EAST | WEST => '┬',
        m if m == NORTH | EAST | WEST => '┴',
        _ => '┼',
    }
}

struct Sheet {
    rows: Vec<Vec<(char, Ink)>>,
    lines: Vec<Vec<u8>>,
}

impl Sheet {
    fn put(&mut self, x: i64, y: usize, c: char, ink: Ink) {
        self.rows[y][x as usize] = (c, ink);
    }

    fn line(&mut self, x: i64, y: usize, mask: u8, kind: EdgeKind) {
        let x = x as usize;
        let old = self.lines[y][x];
        let (straight_up, straight_across) = (NORTH | SOUTH, EAST | WEST);
        // Where lines cross, the vertical one passes in front.
        let mask = match (old, mask) {
            (0, _) => mask,
            (old, new) if old == straight_up && new == straight_across => return,
            (old, new) if old == straight_across && new == straight_up => mask,
            _ => old | mask,
        };
        self.lines[y][x] = mask;
        self.rows[y][x] = (line_char(mask), Ink::Edge(kind));
    }

    fn vertical(&mut self, x: i64, rows: std::ops::Range<usize>, kind: EdgeKind) {
        for y in rows {
            self.line(x, y, NORTH | SOUTH, kind);
        }
    }
}

fn paint(
    texts: &[Vec<String>],
    items: &[Item],
    nets: &[Net],
    order: &[Vec<usize>],
    tracks: &[usize],
) -> TextGraph {
    // Rows of each channel and layer.
    let mut y = 0;
    let mut channels = Vec::new();
    let mut layers = Vec::new();
    for (n, &count) in tracks.iter().enumerate() {
        let is_outer = n == 0 || n == order.len();
        let height = if is_outer && count == 0 { 0 } else { count + 2 };
        channels.push(y..y + height);
        y += height;
        if let Some(layer) = order.get(n) {
            let tallest = layer
                .iter()
                .filter_map(|&i| items[i].node)
                .map(|n| texts[n].len() + 2);
            let height = tallest.max().unwrap_or(1);
            layers.push(y..y + height);
            y += height;
        }
    }
    let width = items
        .iter()
        .map(|item| item.x + item.width)
        .max()
        .unwrap_or(0) as usize
        + 1;
    let mut sheet = Sheet {
        rows: vec![vec![(' ', Ink::Blank); width]; y],
        lines: vec![vec![0; width]; y],
    };

    for net in nets {
        let rows = &channels[net.channel];
        let bend = rows.start + 1 + net.track.min(rows.len());
        for end in 0..2 {
            let (_, down) = net.ends[end];
            let x = net.x[end];
            if net.track == usize::MAX {
                sheet.vertical(x, rows.clone(), net.kind);
                break;
            }
            if down {
                sheet.vertical(x, rows.start..bend, net.kind);
            } else {
                sheet.vertical(x, bend + 1..rows.end, net.kind);
            }
        }
        if net.track != usize::MAX {
            let (left, right) = (net.x[0].min(net.x[1]), net.x[0].max(net.x[1]));
            for x in left + 1..right {
                sheet.line(x, bend, EAST | WEST, net.kind);
            }
            for end in 0..2 {
                let up_or_down = if net.ends[end].1 { NORTH } else { SOUTH };
                let sideways = match net.x[end] {
                    _ if left == right => 0,
                    x if x == left => EAST,
                    _ => WEST,
                };
                sheet.line(net.x[end], bend, up_or_down | sideways, net.kind);
            }
        }
    }

    let mut nodes = vec![
        Placed {
            x: 0,
            y: 0,
            width: 0,
            height: 0
        };
        texts.len()
    ];
    for item in items {
        let rows = layers[item.layer].clone();
        let Some(node) = item.node else {
            sheet.vertical(item.x, rows, item.kind);
            continue;
        };
        let height = texts[node].len() + 2;
        nodes[node] = Placed {
            x: item.x as usize,
            y: rows.start,
            width: item.width as usize,
            height,
        };
        let bottom = rows.start + height - 1;
        let (first, last) = (item.x, item.x + item.width - 1);
        let border = Ink::Border(node);
        for x in first + 1..last {
            sheet.put(x, rows.start, '─', border);
            sheet.put(x, bottom, '─', border);
        }
        for (x, y, c) in [
            (first, rows.start, '┌'),
            (last, rows.start, '┐'),
            (first, bottom, '└'),
            (last, bottom, '┘'),
        ] {
            sheet.put(x, y, c, border);
        }
        for (n, line) in texts[node].iter().enumerate() {
            let y = rows.start + 1 + n;
            sheet.put(first, y, '│', border);
            sheet.put(last, y, '│', border);
            for (at, c) in line.chars().enumerate() {
                sheet.put(first + 2 + at as i64, y, c, Ink::Text(node));
            }
        }
    }
    for net in nets {
        for end in 0..2 {
            let (item, down) = net.ends[end];
            let Some(node) = items[item].node else {
                continue;
            };
            let placed = nodes[node];
            if down {
                let bottom = placed.y + placed.height - 1;
                sheet.put(net.x[end], bottom, '┬', Ink::Border(node));
                sheet.vertical(
                    net.x[end],
                    bottom + 1..channels[net.channel].start,
                    net.kind,
                );
            } else if net.arrow {
                sheet.put(net.x[end], placed.y - 1, '▼', Ink::Edge(net.kind));
            }
        }
    }
    TextGraph {
        rows: sheet.rows,
        nodes,
        width,
    }
}

/// One line of a call tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// `│  ├─ ` and the like.
    pub prefix: String,
    pub address: Address,
    /// Already expanded further up.
    pub repeated: bool,
}

/// Functions `next` leads to from `root` and from those, up to `depth` levels and `limit` lines.
pub fn call_tree(
    next: &dyn Fn(Address) -> Vec<Address>,
    root: Address,
    depth: usize,
    limit: usize,
) -> Vec<Branch> {
    let mut out = vec![Branch {
        prefix: String::new(),
        address: root,
        repeated: false,
    }];
    let mut seen = std::collections::HashSet::from([root]);
    walk(next, root, "", (depth, limit), &mut seen, &mut out);
    out
}

fn walk(
    next: &dyn Fn(Address) -> Vec<Address>,
    at: Address,
    prefix: &str,
    (depth, limit): (usize, usize),
    seen: &mut std::collections::HashSet<Address>,
    out: &mut Vec<Branch>,
) {
    let children = next(at);
    for (n, &child) in children.iter().enumerate() {
        if out.len() >= limit {
            return;
        }
        let is_last = n + 1 == children.len();
        let repeated = !seen.insert(child);
        out.push(Branch {
            prefix: format!("{prefix}{}", if is_last { "└─ " } else { "├─ " }),
            address: child,
            repeated,
        });
        if depth > 1 && !repeated {
            let prefix = format!("{prefix}{}", if is_last { "   " } else { "│  " });
            walk(next, child, &prefix, (depth - 1, limit), seen, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CallEdge, CallGraph};

    fn boxes(names: &[&str]) -> Vec<Vec<String>> {
        names.iter().map(|name| vec![name.to_string()]).collect()
    }

    #[test]
    fn draws_a_branch() {
        use EdgeKind::*;
        let graph = TextGraph::draw(
            &boxes(&["entry", "then", "else", "leave"]),
            &[
                (0, 1, NotTaken),
                (0, 2, Taken),
                (1, 3, Always),
                (2, 3, Always),
            ],
        );
        let text = graph.to_string();
        let expected = "       ┌───────┐
       │ entry │
       └┬─────┬┘
        │     │
        ▼     ▼
 ┌───────┐   ┌───────┐
 │ then  │   │ else  │
 └──────┬┘   └┬──────┘
        │     │
        ▼     ▼
       ┌───────┐
       │ leave │
       └───────┘
";
        assert_eq!(text, expected, "\n{text}");
    }

    #[test]
    fn loops_climb_back_up() {
        use EdgeKind::*;
        let graph = TextGraph::draw(
            &boxes(&["entry", "test", "body", "leave"]),
            &[
                (0, 1, Always),
                (1, 2, NotTaken),
                (1, 3, Taken),
                (2, 1, Always),
            ],
        );
        let text = graph.to_string();
        assert_eq!(text.matches('▼').count(), 4, "\n{text}");
        for name in ["entry", "test", "body", "leave"] {
            assert_eq!(text.matches(name).count(), 1, "\n{text}");
        }
        // Nothing is drawn over a node.
        for (n, placed) in graph.nodes.iter().enumerate() {
            for x in placed.x..placed.x + placed.width {
                assert_eq!(graph.rows[placed.y][x].1, Ink::Border(n), "\n{text}");
            }
        }
    }

    #[test]
    fn survives_odd_graphs() {
        use EdgeKind::*;
        assert!(TextGraph::draw(&[], &[]).rows.is_empty());
        // A block that jumps to itself, and one nothing leads to.
        let text = TextGraph::draw(&boxes(&["spin", "lost"]), &[(0, 0, Always)]).to_string();
        assert!(
            text.contains("spin") && text.contains("lost") && text.contains('▼'),
            "\n{text}"
        );
        // Many edges between the same nodes.
        let edges: Vec<_> = (0..40).map(|n| (n % 7, (n * 3 + 1) % 7, Always)).collect();
        TextGraph::draw(&boxes(&["a", "b", "c", "d", "e", "f", "g"]), &edges);
    }

    #[test]
    fn call_trees_stop_at_repeats() {
        let edge = |caller, callee| CallEdge {
            caller,
            callee,
            call_site: caller,
        };
        let graph = CallGraph::new(vec![
            edge(1, 2),
            edge(1, 3),
            edge(2, 3),
            edge(3, 1),
            edge(3, 4),
        ]);
        let lines: Vec<String> = call_tree(&|at| graph.callees_of(at), 1, 5, 100)
            .iter()
            .map(|b| {
                format!(
                    "{}{}{}",
                    b.prefix,
                    b.address,
                    if b.repeated { " ↑" } else { "" }
                )
            })
            .collect();
        assert_eq!(
            lines,
            [
                "1",
                "├─ 2",
                "│  └─ 3",
                "│     ├─ 1 ↑",
                "│     └─ 4",
                "└─ 3 ↑"
            ]
        );
        assert_eq!(call_tree(&|at| graph.callees_of(at), 1, 5, 3).len(), 3);
    }
}
