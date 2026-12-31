//! Squarified treemap layout (Bruls, Huizing, van Wijk): items become rectangles whose areas
//! are proportional to their weights and whose shapes stay as close to squares as possible, so
//! labels fit and small items stay visible.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    /// The rectangle shrunk by `d` on every side (never below zero size).
    pub fn inset(&self, d: f32) -> Rect {
        let w = (self.w - 2.0 * d).max(0.0);
        let h = (self.h - 2.0 * d).max(0.0);
        Rect { x: self.x + (self.w - w) / 2.0, y: self.y + (self.h - h) / 2.0, w, h }
    }
}

/// Worst aspect ratio (>= 1) of a row of areas laid along a side of length `side`, from the row's smallest and largest area.
fn worst(min: f64, max: f64, sum: f64, side: f64) -> f64 {
    if sum <= 0.0 || side <= 0.0 {
        return f64::MAX;
    }
    let s2 = side * side;
    ((s2 * max) / (sum * sum)).max((sum * sum) / (s2 * min))
}

/// Lays `weights` out inside `bounds`. `weights` should be sorted descending (the algorithm
/// still works otherwise, with worse shapes); zero weights get an empty rectangle.
/// The result has one rectangle per weight, in the same order. The rectangles tile `bounds`
/// without overlap; their areas are proportional to the weights.
pub fn squarify(weights: &[u64], bounds: Rect) -> Vec<Rect> {
    let mut out = vec![Rect::new(bounds.x, bounds.y, 0.0, 0.0); weights.len()];
    let total: f64 = weights.iter().map(|&w| w as f64).sum();
    if total <= 0.0 || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return out;
    }
    let scale = bounds.area() as f64 / total;
    // work in f64 so long lists of tiny items do not drift
    let (mut x, mut y, mut w, mut h) = (bounds.x as f64, bounds.y as f64, bounds.w as f64, bounds.h as f64);
    let areas: Vec<f64> = weights.iter().map(|&v| v as f64 * scale).collect();
    let n = areas.iter().position(|&a| a <= 0.0).unwrap_or(areas.len());
    let mut i = 0;
    while i < n {
        // the row goes along the shorter side
        let side = w.min(h);
        let mut j = i + 1;
        let mut sum = areas[i];
        // the row only grows, so its smallest and largest area and its current worst are kept, not rescanned per candidate
        let (mut min, mut max) = (areas[i], areas[i]);
        let mut row_worst = worst(min, max, sum, side);
        while j < n {
            let next = sum + areas[j];
            let (next_min, next_max) = (min.min(areas[j]), max.max(areas[j]));
            let next_worst = worst(next_min, next_max, next, side);
            if next_worst <= row_worst {
                sum = next;
                min = next_min;
                max = next_max;
                row_worst = next_worst;
                j += 1;
            } else {
                break;
            }
        }
        // thickness of the row; the last row takes what is left exactly
        let last = j == n;
        if w >= h {
            // a column on the left, items stacked top to bottom
            let cw = if last { w } else { (sum / h).min(w) };
            let mut cy = y;
            for k in i..j {
                let ch = if k == j - 1 { y + h - cy } else { areas[k] / cw };
                out[k] = Rect::new(x as f32, cy as f32, cw as f32, ch as f32);
                cy += ch;
            }
            x += cw;
            w -= cw;
        } else {
            let rh = if last { h } else { (sum / w).min(h) };
            let mut cx = x;
            for k in i..j {
                let cw = if k == j - 1 { x + w - cx } else { areas[k] / rh };
                out[k] = Rect::new(cx as f32, y as f32, cw as f32, rh as f32);
                cx += cw;
            }
            y += rh;
            h -= rh;
        }
        i = j;
    }
    out
}

/// One drawn rectangle of a nested treemap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cell {
    pub id: u32,
    pub rect: Rect,
    /// A folder's name strip (its children are separate cells inside it, after it in the list).
    pub head: bool,
    /// How many folders of the map it lies in: 0 for the items of the folder shown.
    pub depth: u8,
    /// The small items of the folder `id` in one rectangle: how many they are, and what they weigh together.
    pub rest: Option<(u32, u64)>,
}

/// Rectangles smaller than this (either side) are not drawn.
const MIN_RECT: f32 = 3.;
/// Items that would get less room than this (in square pixels, about a readable label) are drawn as one rectangle together.
const SMALL: f64 = 3600.;
/// Height of a folder's name strip.
pub const HEAD_H: f32 = 17.;
/// A folder shows its children when it is at least this big.
const NEST_MIN: (f32, f32) = (150., 100.);
/// A folder inside another one also has to take this share of the whole map: only where the space really goes is worth the detail.
const DEEP_SHARE: f32 = 1. / 8.;
const DEEP_LEVELS: u8 = 12;

/// The treemap of `top`, the children of `root`, in `bounds`, with the children of the big folders inside them, level under level.
/// `children` gives a folder's items, biggest first, and `None` for a file. A folder comes before what is in it.
pub fn nested(root: u32, top: &[u32], bounds: Rect, weight: impl Fn(u32) -> u64, children: impl Fn(u32) -> Option<Vec<u32>>) -> Vec<Cell> {
    let mut out = Vec::new();
    lay(&mut out, root, top, bounds, 0, &weight);
    let mut i = 0;
    while let Some(&Cell { id, rect: r, head, depth, rest }) = out.get(i) {
        i += 1;
        if head || rest.is_some() || r.w < NEST_MIN.0 || r.h < NEST_MIN.1 || depth >= DEEP_LEVELS || depth > 0 && r.area() < bounds.area() * DEEP_SHARE {
            continue;
        }
        let Some(sub) = children(id) else { continue };
        // the children go below the folder's name strip, which is put in once there is something to show
        let at = out.len();
        out.push(Cell { id, rect: Rect::new(r.x, r.y, r.w, HEAD_H), head: true, depth, rest: None });
        if !lay(&mut out, id, &sub, Rect::new(r.x + 3., r.y + HEAD_H, r.w - 6., r.h - HEAD_H - 3.), depth + 1, &weight) {
            out.truncate(at);
        }
    }
    out
}

/// The items of one folder in `bounds`, the small ones as one rectangle at the end. `false`: all of them are small, nothing is drawn
/// (except at the top, where the map would be empty).
fn lay(out: &mut Vec<Cell>, folder: u32, ids: &[u32], bounds: Rect, depth: u8, weight: &impl Fn(u32) -> u64) -> bool {
    let mut weights: Vec<u64> = ids.iter().map(|&k| weight(k)).take_while(|&w| w > 0).collect();
    let total: u64 = weights.iter().sum();
    let big = weights.partition_point(|&w| w as f64 * bounds.area() as f64 >= SMALL * total as f64);
    let (small, small_sum) = (weights.len() - big, weights[big..].iter().sum::<u64>());
    if depth > 0 && big == 0 {
        return false;
    }
    // (a folder shown that is mostly small items keeps them: there is nothing else to see in it)
    let together = small > 1 && (depth > 0 || small_sum <= total / 2);
    if together {
        weights.truncate(big);
        weights.push(small_sum);
    }
    for (i, r) in squarify(&weights, bounds).into_iter().enumerate() {
        if r.w >= MIN_RECT && r.h >= MIN_RECT {
            let rest = (together && i == big).then_some((small as u32, small_sum));
            out.push(Cell { id: if rest.is_some() { folder } else { ids[i] }, rect: r.inset(1.), head: false, depth, rest });
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 holds only 2, which holds 3 (big) and 4 (a tenth); 3 holds the file 5, 4 the file 6.
    fn cells(w: f32, h: f32) -> Vec<Cell> {
        let weight = |i: u32| [0, 1000, 1000, 900, 100, 900, 100][i as usize];
        let children = |i: u32| [None, Some(vec![2]), Some(vec![3, 4]), Some(vec![5]), Some(vec![6]), None, None][i as usize].clone();
        nested(0, &[1], Rect::new(0., 0., w, h), weight, children)
    }

    #[test]
    fn a_folder_with_much_of_the_space_opens_level_under_level_and_a_lesser_one_does_not() {
        let c = cells(1600., 1600.);
        let find = |id, head| c.iter().find(|x| x.id == id && x.head == head);
        assert_eq!(find(5, false).expect("three folders deep").depth, 3);
        assert!(find(2, true).is_some() && find(3, true).is_some());
        let four = find(4, false).unwrap().rect;
        assert!(four.w >= NEST_MIN.0 && four.h >= NEST_MIN.1 && find(4, true).is_none(), "big enough, but a tenth of the map");
        // each lies in its folder, under its name strip, and comes after it
        for (id, up) in [(2, 1), (3, 2), (5, 3)] {
            let (a, b) = (find(id, false).unwrap().rect, find(up, false).unwrap().rect);
            assert!(a.x >= b.x && a.x + a.w <= b.x + b.w + 0.01 && a.y >= b.y + HEAD_H && a.y + a.h <= b.y + b.h + 0.01, "{id}");
            assert!(c.iter().position(|x| x.id == id) > c.iter().position(|x| x.id == up && x.head));
        }
    }

    #[test]
    fn small_items_are_one_rectangle_with_their_number() {
        // 1 (a folder) has one big file and 500 tiny ones
        let weight = |i: u32| match i { 1 => 1500, 2 => 1000, _ => 1 };
        let c = nested(0, &[1], Rect::new(0., 0., 600., 500.), weight, |i| (i == 1).then(|| (2..503).collect()));
        let rest: Vec<_> = c.iter().filter(|x| x.rest.is_some()).collect();
        assert_eq!((rest.len(), rest[0].id, rest[0].rest, rest[0].depth), (1, 1, Some((500, 500)), 1));
        assert_eq!(c.len(), 4, "the folder, its strip, the big file and the rest");
        // its room is what they take together: a third
        assert!((rest[0].rect.area() / c[2..].iter().map(|x| x.rect.area()).sum::<f32>() - 1. / 3.).abs() < 0.02);
        // only small ones: the folder stays closed, but the folder shown itself is drawn
        let c = nested(0, &[1], Rect::new(0., 0., 600., 500.), |i| if i == 1 { 1000 } else { 1 }, |i| (i == 1).then(|| (2..1002).collect()));
        assert_eq!(c.len(), 1);
        let top: Vec<u32> = (1..=1000).collect();
        assert_eq!(nested(0, &top, Rect::new(0., 0., 600., 500.), |_| 1, |_| None).len(), 1000);
        assert!(nested(0, &[1, 2], Rect::new(0., 0., 600., 500.), |_| 0, |_| None).is_empty());
    }

    #[test]
    fn folders_in_one_another_have_an_end() {
        let c = nested(0, &[1], Rect::new(0., 0., 4000., 4000.), |_| 1, |_| Some(vec![1]));
        assert_eq!(c.iter().map(|x| x.depth).max(), Some(DEEP_LEVELS));
    }

    fn overlap(a: &Rect, b: &Rect) -> f32 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    }

    fn check(weights: &[u64], bounds: Rect) {
        let r = squarify(weights, bounds);
        assert_eq!(r.len(), weights.len());
        let total: u64 = weights.iter().sum();
        let mut sum = 0.0;
        for (i, (rc, &w)) in r.iter().zip(weights).enumerate() {
            let want = bounds.area() * (w as f32 / total as f32);
            assert!((rc.area() - want).abs() <= want * 0.001 + 0.05, "item {i}: area {} want {want}", rc.area());
            assert!(rc.x >= bounds.x - 0.01 && rc.y >= bounds.y - 0.01);
            assert!(rc.x + rc.w <= bounds.x + bounds.w + 0.01 && rc.y + rc.h <= bounds.y + bounds.h + 0.01);
            sum += rc.area();
        }
        assert!((sum - bounds.area()).abs() <= bounds.area() * 0.001, "fill: {sum} of {}", bounds.area());
        for a in 0..r.len() {
            for b in a + 1..r.len() {
                assert!(overlap(&r[a], &r[b]) <= 0.5, "overlap {a}/{b}: {:?} {:?}", r[a], r[b]);
            }
        }
    }

    #[test]
    fn fills_the_area_without_overlap() {
        check(&[6, 6, 4, 3, 2, 2, 1], Rect::new(0.0, 0.0, 600.0, 400.0));
        check(&[100, 50, 25, 12, 6, 3, 1, 1, 1], Rect::new(10.0, 20.0, 300.0, 700.0));
        check(&[1], Rect::new(0.0, 0.0, 50.0, 80.0));
        let many: Vec<u64> = (1..=500u64).rev().collect();
        check(&many, Rect::new(0.0, 0.0, 1000.0, 600.0));
    }

    #[test]
    fn zero_weights_and_empty_bounds() {
        let r = squarify(&[10, 5, 0, 0], Rect::new(0.0, 0.0, 100.0, 100.0));
        assert_eq!(r[2].area(), 0.0);
        assert!((r[0].area() + r[1].area() - 10000.0).abs() < 1.0);
        assert!(squarify(&[], Rect::new(0.0, 0.0, 10.0, 10.0)).is_empty());
        assert!(squarify(&[1, 2], Rect::new(0.0, 0.0, 0.0, 10.0)).iter().all(|r| r.area() == 0.0));
    }

    #[test]
    fn shapes_stay_reasonable() {
        let r = squarify(&[6, 6, 4, 3, 2, 2, 1], Rect::new(0.0, 0.0, 600.0, 400.0));
        for rc in &r {
            let ar = (rc.w / rc.h).max(rc.h / rc.w);
            assert!(ar < 4.0, "{rc:?}");
        }
    }
}
