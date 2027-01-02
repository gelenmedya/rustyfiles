//! Önizleme penceresinin boyut ve konum kuralları (saf hesaplar, mantıksal piksel).

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Yapışma eşiği: çalışma alanı boyutunun bu oranından yakın kenara yapışılır.
const SNAP: f32 = 0.10;

/// The smallest DirectLook window. The bar needs this width and the window itself refuses to go
/// below it on a resize so a small picture must open at this size too (issue 6321).
pub const MIN_SIZE: (f32, f32) = (320.0, 180.0);

fn round1(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

/// İçeriğin istediği boyut, en-boy korunarak çalışma alanının `ratio` katına sığdırılır (büyütülmez).
pub fn fit(preferred: (f32, f32), work: Rect, ratio: f32) -> (f32, f32) {
    let (w, h) = (preferred.0.max(1.0), preferred.1.max(1.0));
    let s = (work.w * ratio / w).min(work.h * ratio / h).min(1.0);
    (round1(w * s).max(MIN_SIZE.0.min(work.w)), round1(h * s).max(MIN_SIZE.1.min(work.h)))
}

/// [`fit`] for content with something `below` high under it: the content gets the size it would have alone, and the window is higher by
/// that much. Only where the screen has no room for both is the content smaller.
pub fn fit_above(preferred: (f32, f32), below: f32, work: Rect, ratio: f32) -> (f32, f32) {
    let left = Rect { h: work.h.min((work.h - below) / ratio.max(0.01)).max(1.0), ..work };
    let (w, h) = fit(preferred, left, ratio);
    (w, (h + below).min(work.h))
}

/// İlk açılış: çalışma alanında ortalanır.
pub fn first_rect(size: (f32, f32), work: Rect) -> Rect {
    clamp(Rect { x: work.x + (work.w - size.0) / 2.0, y: work.y + (work.h - size.1) / 2.0, w: size.0, h: size.1 }, work)
}

/// Pencere yeni boyuta geçerken: eski merkez korunur; eski pencere bir kenara yakınsa (ve o kenara karşı kenardan belirgin biçimde
/// daha yakınsa) o kenara yapışır; sonuç çalışma alanına sıkıştırılır.
///
/// NEDEN "karşı kenardan daha yakın" (issue 178: "the DirectLook window snaps to the top edge of the screen" when going to the next
/// picture): a tall picture is fitted to 80% of the screen and opened in the middle, which leaves a gap of 10% above and below, just
/// at the snapping distance. A pixel less (the frame, the rounding) and the centred window counted as "at the top edge" and stuck to
/// it with the next picture. A window as far from both edges is in the middle, not at an edge.
/// The outer size a window needs for a client area of `client`, given its outer rectangle `old_outer` and its client size `old_client`
/// now: the frame around the client area (the invisible resize borders) stays as it is. Issue 1262: the picture's size was given as
/// the OUTER size when DirectLook moved to the next file, the client area came out 16 px narrower and 8 px lower than the picture,
/// and bars stood beside it (a freshly opened window is made by its client size, so the first picture fitted).
pub fn outer_for_client(client: (f32, f32), old_outer: Rect, old_client: (f32, f32)) -> (f32, f32) {
    let frame = ((old_outer.w - old_client.0).clamp(0.0, 64.0), (old_outer.h - old_client.1).clamp(0.0, 64.0));
    (client.0 + frame.0, client.1 + frame.1)
}

pub fn relocate(old: Rect, new_size: (f32, f32), work: Rect) -> Rect {
    let (w, h) = new_size;
    let (cx, cy) = (old.x + old.w / 2.0, old.y + old.h / 2.0);
    let mut r = Rect { x: cx - w / 2.0, y: cy - h / 2.0, w, h };
    let (sx, sy) = (work.w * SNAP, work.h * SNAP);
    let (left, right) = (old.x - work.x, work.x + work.w - (old.x + old.w));
    let (top, bottom) = (old.y - work.y, work.y + work.h - (old.y + old.h));
    // nearer to one edge than to the other by more than this: at that edge
    const SIDE: f32 = 24.0;
    if left < sx && left + SIDE < right {
        r.x = work.x;
    } else if right < sx && right + SIDE < left {
        r.x = work.x + work.w - w;
    }
    if top < sy && top + SIDE < bottom {
        r.y = work.y;
    } else if bottom < sy && bottom + SIDE < top {
        r.y = work.y + work.h - h;
    }
    clamp(r, work)
}

/// The window with `more` added under its content (or taken away). What it shows stays where it is, unless the screen ends there.
pub fn grow_down(old: Rect, more: f32, work: Rect) -> Rect {
    clamp(Rect { h: (old.h + more).min(work.h.max(old.h)), ..old }, work)
}

fn clamp(mut r: Rect, work: Rect) -> Rect {
    r.x = r.x.min(work.x + work.w - r.w).max(work.x);
    r.y = r.y.min(work.y + work.h - r.h).max(work.y);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_with_its_layers_under_it_is_as_large_as_without() {
        let work = Rect { x: 0.0, y: 0.0, w: 2560.0, h: 1400.0 };
        for picture in [(1920.0, 1080.0), (3840.0, 2160.0), (400.0, 300.0), (1000.0, 4000.0)] {
            let alone = fit(picture, work, 0.8);
            assert_eq!(fit_above(picture, 0.0, work, 0.8), alone);
            assert_eq!(fit_above(picture, 102.0, work, 0.8), (alone.0, alone.1 + 102.0));
        }
        // a screen too low for both: the window stays on it, and the picture keeps its shape
        let low = Rect { h: 400.0, ..work };
        let (w, h) = fit_above((1920.0, 1080.0), 102.0, low, 0.8);
        assert_eq!(h, 400.0);
        assert!((w / (h - 102.0) - 1920.0 / 1080.0).abs() < 0.01);
    }

    #[test]
    fn the_next_picture_gets_its_client_size_and_the_frame_stays() {
        // a window of 2064 x 307 outside with a 2048 x 299 client area: the next picture's 1000 x 700 is the client area's size
        let old = Rect { x: 100.0, y: 100.0, w: 2064.0, h: 307.0 };
        assert_eq!(outer_for_client((1000.0, 700.0), old, (2048.0, 299.0)), (1016.0, 708.0));
        // a nonsense frame (a client size larger than the window) adds nothing
        assert_eq!(outer_for_client((1000.0, 700.0), old, (2100.0, 320.0)), (1000.0, 700.0));
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn room_under_the_picture_leaves_the_picture_where_it_is() {
        let work = rect(0., 0., 1920., 1040.);
        assert_eq!(grow_down(rect(220., 104., 1479., 832.), 40., work), rect(220., 104., 1479., 872.));
        assert_eq!(grow_down(rect(0., 400., 800., 640.), 40., work), rect(0., 360., 800., 680.), "at the bottom edge it goes up");
        assert_eq!(grow_down(rect(0., 0., 800., 1030.), 40., work), rect(0., 0., 800., 1040.), "and never beyond the screen");
        // there and back again, any number of times: nothing moves
        let (alone, with) = (rect(220., 104., 1479., 832.), rect(220., 104., 1479., 872.));
        assert_eq!((grow_down(alone, 40., work), grow_down(with, -40., work)), (with, alone));
    }

    #[test] fn fits_to_80_percent() { assert_eq!(fit((3840., 2160.), rect(0.,0.,1920.,1040.), 0.8), (1479.1, 832.0)); }
    #[test] fn small_stays_small() { assert_eq!(fit((400., 300.), rect(0.,0.,1920.,1040.), 0.8), (400., 300.)); }
    #[test] fn a_small_picture_opens_at_the_window_minimum() {
        let work = rect(0., 0., 1920., 1040.);
        assert_eq!(fit((240., 160.), work, 0.8), (320., 180.));
        assert_eq!(fit((600., 100.), work, 0.8), (600., 180.));
        assert_eq!(fit((100., 500.), work, 0.8), (320., 500.));
    }
    #[test] fn centered_first() { assert_eq!(first_rect((800., 600.), rect(0.,0.,1920.,1040.)), rect(560., 220., 800., 600.)); }
    #[test] fn keeps_center() { assert_eq!(relocate(rect(500.,200.,800.,600.), (400.,300.), rect(0.,0.,1920.,1040.)), rect(700.,350.,400.,300.)); }
    #[test] fn snaps_to_right_edge() { let r = relocate(rect(1100.,200.,800.,600.), (1000.,600.), rect(0.,0.,1920.,1040.)); assert_eq!(r.x + r.w, 1920.); }
    #[test] fn a_centred_tall_window_stays_centred() {
        // 80% of the height, a few pixels off the middle (the frame): no edge
        let work = rect(0., 0., 1920., 1040.);
        let r = relocate(rect(700., 102., 520., 834.), (700., 834.), work);
        assert_eq!(r, rect(610., 102., 700., 834.));
    }
    #[test] fn a_window_put_at_the_top_stays_there() {
        let r = relocate(rect(500., 30., 800., 600.), (400., 300.), rect(0., 0., 1920., 1040.));
        assert_eq!(r.y, 0.);
    }
    #[test] fn clamps_inside() { let r = relocate(rect(1800.,900.,100.,100.), (900.,700.), rect(0.,0.,1920.,1040.)); assert!(r.x >= 0. && r.y >= 0. && r.x + r.w <= 1920. && r.y + r.h <= 1040.); }
}
