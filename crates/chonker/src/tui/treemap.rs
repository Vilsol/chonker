//! Squarified treemap layout (Bruls, Huizing, van Wijk) on a grid of half-cells: one column wide and
//! half a row tall, which is close to square in most terminal fonts.

use super::app::{size_of, Unit};
use chonker_core::memtree::MemTree;
use chonker_core::meta::NodeId;

const MAX_TILES: usize = 60;
const MIN_AREA: f64 = 10.0; // half-cells; smaller items are pooled into one "more" tile

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Area {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

pub struct Tile {
    pub area: Area,
    pub node: Option<NodeId>, // None: the pooled remainder
    pub pooled: usize,
    pub size: u64,
    pub ranks: Vec<usize>, // size rank at each level, outermost first; empty when pooled
    pub header_only: bool, // has tiles drawn on top, below its label
}

/// Tiles for the children of `node`, each followed by the ones nested in it, `levels` deep.
pub fn layout(t: &MemTree, node: NodeId, unit: Unit, w: u16, h: u16, levels: usize) -> Vec<Tile> {
    let mut out = Vec::new();
    fill(t, node, unit, Area { x: 0, y: 0, w, h }, levels, &[], &mut out);
    out
}

fn fill(
    t: &MemTree,
    node: NodeId,
    unit: Unit,
    area: Area,
    levels: usize,
    ranks: &[usize],
    out: &mut Vec<Tile>,
) {
    for (rank, (area, (node, size, pooled))) in place(t, node, unit, area).into_iter().enumerate() {
        let ranks = if node.is_some() { [ranks, &[rank]].concat() } else { vec![] };
        let nest = node
            .filter(|&n| ranks.len() < levels && area.w >= 18 && area.h >= 12 && !t.children(n).is_empty());
        out.push(Tile { area, node, pooled, size, ranks: ranks.clone(), header_only: nest.is_some() });
        if let Some(n) = nest {
            // Below the label's text row, inset so the parent shows as a frame.
            let top = area.y.div_ceil(2) * 2 + 2;
            let inner =
                Area { x: area.x + 1, y: top, w: area.w - 2, h: (area.y + area.h).saturating_sub(top + 1) };
            fill(t, n, unit, inner, levels, &ranks, out);
        }
    }
}

/// One level of tiles for plain (size, key) pairs, largest first. `node` carries the key.
pub fn flat(items: Vec<(u64, u32)>, w: u16, h: u16) -> Vec<Tile> {
    pack(items, Area { x: 0, y: 0, w, h })
        .into_iter()
        .enumerate()
        .map(|(rank, (area, (node, size, pooled)))| Tile {
            area,
            node,
            pooled,
            size,
            ranks: node.map_or(vec![], |_| vec![rank]),
            header_only: false,
        })
        .collect()
}

type Item = (Option<NodeId>, u64, usize);

fn place(t: &MemTree, node: NodeId, unit: Unit, area: Area) -> Vec<(Area, Item)> {
    pack(t.children(node).iter().map(|&c| (size_of(t, c, unit), c)).filter(|k| k.0 > 0).collect(), area)
}

fn pack(mut kids: Vec<(u64, u32)>, area: Area) -> Vec<(Area, Item)> {
    let total: u64 = kids.iter().map(|k| k.0).sum();
    let count = kids.len();
    if total == 0 || area.w == 0 || area.h == 0 {
        return Vec::new();
    }
    let by_size = |a: &(u64, NodeId), b: &(u64, NodeId)| b.cmp(a);
    if kids.len() > MAX_TILES {
        kids.select_nth_unstable_by(MAX_TILES, by_size);
        kids.truncate(MAX_TILES);
    }
    kids.sort_unstable_by(by_size);
    let min = total as f64 * MIN_AREA / (area.w as f64 * area.h as f64);
    kids.truncate(kids.iter().take_while(|k| k.0 as f64 >= min).count());
    let rest = total - kids.iter().map(|k| k.0).sum::<u64>();
    let mut items: Vec<Item> = kids.iter().map(|&(s, n)| (Some(n), s, 0)).collect();
    if rest as f64 >= min {
        items.push((None, rest, count - kids.len()));
    }
    let sizes: Vec<u64> = items.iter().map(|i| i.1).collect();
    // Slivers with no room for the gap around them would smear into their neighbors.
    squarify(&sizes, area).into_iter().zip(items).filter(|(a, _)| a.w > 1 && a.h > 1).collect()
}

/// Split `area` in proportion to `sizes` (in the given order), keeping the pieces near-square.
/// Shared edges are rounded once, so the pieces tile `area` exactly.
fn squarify(sizes: &[u64], area: Area) -> Vec<Area> {
    let total: f64 = sizes.iter().map(|&s| s as f64).sum();
    let scale = area.w as f64 * area.h as f64 / total;
    let (mut x, mut y) = (area.x as f64, area.y as f64);
    let (right, bottom) = (x + area.w as f64, y + area.h as f64);
    let mut out = Vec::with_capacity(sizes.len());
    let mut rest = sizes;
    while !rest.is_empty() {
        let (w, h) = (right - x, bottom - y);
        let side = w.min(h).max(f64::MIN_POSITIVE);
        // Grow the strip along the short side while its worst aspect ratio improves.
        let worst = |sum: f64, max: f64, min: f64| {
            (side * side * max / (sum * sum)).max(sum * sum / (side * side * min))
        };
        let (first, mut sum, mut n, mut best) = (rest[0] as f64 * scale, 0.0, 0, f64::INFINITY);
        for &s in rest {
            let s = s as f64 * scale;
            let ratio = worst(sum + s, first, s);
            if ratio > best {
                break;
            }
            (sum, n, best) = (sum + s, n + 1, ratio);
        }
        let n = n.max(1);
        let last = n == rest.len();
        let depth = if last { w.max(h) } else { sum / side };
        let mut at = 0.0;
        for (i, &s) in rest[..n].iter().enumerate() {
            let len = if i + 1 == n { side - at } else { s as f64 * scale / sum * side };
            let (x0, y0, x1, y1) = if w >= h {
                (x, y + at, x + depth, y + at + len)
            } else {
                (x + at, y, x + at + len, y + depth)
            };
            let (x0, y0, x1, y1) = (x0.round(), y0.round(), x1.min(right).round(), y1.min(bottom).round());
            out.push(Area {
                x: x0 as u16,
                y: y0 as u16,
                w: (x1 - x0).max(0.0) as u16,
                h: (y1 - y0).max(0.0) as u16,
            });
            at += len;
        }
        if w >= h {
            x += depth
        } else {
            y += depth
        }
        rest = &rest[n..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chonker_core::memtree::MemTreeBuilder;
    use chonker_core::meta::{Kind, ROOT_ID};

    #[test]
    fn squarify_tiles_the_area_exactly() {
        for sizes in
            [vec![1], vec![6, 6, 4, 3, 2, 2, 1], vec![1000, 1, 1, 1], (1..50).rev().collect(), vec![7; 13]]
        {
            for (w, h) in [(60, 40), (7, 90), (90, 7), (1, 1), (3, 200)] {
                let area = Area { x: 5, y: 3, w, h };
                let tiles = squarify(&sizes, area);
                assert_eq!(tiles.len(), sizes.len());
                let mut seen = vec![0u8; w as usize * h as usize];
                for t in &tiles {
                    for y in t.y..t.y + t.h {
                        for x in t.x..t.x + t.w {
                            seen[(y - 3) as usize * w as usize + (x - 5) as usize] += 1;
                        }
                    }
                }
                assert!(seen.iter().all(|&c| c == 1), "gap or overlap for {sizes:?} in {w}x{h}");
            }
        }
    }

    #[test]
    fn tile_area_is_proportional_to_size() {
        let tiles = squarify(&[500, 300, 200], Area { x: 0, y: 0, w: 100, h: 100 });
        for (t, want) in tiles.iter().zip([5000.0, 3000.0, 2000.0]) {
            assert!((t.w as f64 * t.h as f64 - want).abs() < 110.0, "{t:?}");
        }
    }

    #[test]
    fn pools_small_items_and_nests_big_dirs() {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        let d = b.add(ROOT_ID, "d", Kind::Dir, 1, 9, 1, 0, 0, 0, 0, 0);
        for i in 0..5 {
            b.add(d, format!("in{i}"), Kind::File, 10 + i, 9, 1, 0, 100_000, 0, 0, 0);
        }
        for i in 0..500 {
            b.add(ROOT_ID, format!("tiny{i}"), Kind::File, 100 + i, 9, 1, 0, 100, 0, 0, 0);
        }
        let t = b.finish();
        let tiles = layout(&t, ROOT_ID, Unit::Alloc, 80, 60, 3);
        let more = tiles.iter().find(|t| t.node.is_none()).expect("a pooled tile");
        assert_eq!((more.pooled, more.size), (500, 50_000));
        let outer = tiles.iter().find(|x| x.node == Some(d)).unwrap();
        assert!(outer.header_only);
        let nested: Vec<_> = tiles.iter().filter(|t| t.ranks.len() == 2).collect();
        assert_eq!(nested.len(), 5);
        for n in nested {
            assert!(n.area.x > outer.area.x && n.area.y > outer.area.y);
            assert!(
                n.area.x + n.area.w < outer.area.x + outer.area.w
                    && n.area.y + n.area.h < outer.area.y + outer.area.h
            );
        }
        assert!(layout(&t, ROOT_ID, Unit::Alloc, 0, 5, 3).is_empty());
    }
}
