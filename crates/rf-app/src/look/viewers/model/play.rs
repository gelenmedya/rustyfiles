//! The time of a model that moves: which picture is due, the keys, and the strip under the model.
//!
//! The time is the wall clock's. A picture that comes late is left out and the next one is shown when it should be, so a model that is
//! too heavy for this computer moves less smoothly, but not slower.
use super::{Model, motion::Take};
use crate::t;
use futures::StreamExt as _;
use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};
use std::{cell::Cell, rc::Rc, sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}}, time::{Duration, Instant}};

/// Nobody has seen the strip for so long: the window is minimised. (While the model moves it is drawn with every picture.)
const UNSEEN: Duration = Duration::from_secs(2);
/// So long the picture takes to make room for the whole motion, once the model begins to move.
const WIDEN: Duration = Duration::from_millis(400);
const HEIGHT: f32 = 40.;
const BAR: u32 = 0x202833;
/// Of the list of takes.
const ROW: f32 = 26.;
/// Below this width only the button, the number and the line are left.
const NARROW: f32 = 520.;

pub struct Play {
    takes: Vec<Take>,
    rate: f64,
    take: usize,
    /// The picture that is shown, counted from 0.
    now: usize,
    /// When it started to move, and from which picture.
    since: Option<(Instant, usize)>,
    /// How far the picture has made room, from 0 to 1, and when that was.
    near: f32,
    ticked: Instant,
    clock: Option<Clock>,
    /// It moves on when somebody sees it again, or when the line of time is let go.
    goes_on: bool,
    held: bool,
    drawn: Instant,
    width: Rc<Cell<f32>>,
    track: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The picture under the pointer on the line of time.
    aimed: Option<usize>,
    /// The list of takes is open, and where its button is.
    choosing: bool,
    chooser: Rc<Cell<Option<Bounds<Pixels>>>>,
}

/// Wakes the model when a picture is due, from a thread of its own: the interface's timers come up to 15 ms late on Windows.
struct Clock { stop: Arc<AtomicBool>, _task: Task<()> }

impl Drop for Clock {
    fn drop(&mut self) { self.stop.store(true, Relaxed); }
}

impl Clock {
    fn new(start: Instant, rate: f64, cx: &mut Context<Model>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (mut send, mut ticks) = futures::channel::mpsc::channel(0);
        let stopped = stop.clone();
        let _ = std::thread::Builder::new().name("rf-model-clock".into()).spawn(move || while !stopped.load(Relaxed) {
            let now = Instant::now();
            std::thread::sleep(next(start, rate, now).saturating_duration_since(now));
            // (one that still waits there is enough)
            if send.try_send(()).is_err_and(|e| e.is_disconnected()) { return; }
        });
        let task = cx.spawn(async move |this, cx| while ticks.next().await.is_some() {
            if this.update(cx, |v, cx| v.tick(cx)).is_err() { return; }
        });
        Self { stop, _task: task }
    }
}

/// How many pictures have been due since the start. (A hair is added: a tick that comes exactly on a picture's time is that picture.)
fn passed(start: Instant, rate: f64, now: Instant) -> usize {
    (now.saturating_duration_since(start).as_secs_f64()*rate + 1e-4) as usize
}

fn next(start: Instant, rate: f64, now: Instant) -> Instant {
    start + Duration::from_secs_f64((passed(start,rate,now)+1) as f64/rate)
}

impl Play {
    pub fn new(mut takes: Vec<Take>, rate: f64) -> Self {
        shorten(&mut takes);
        Self { takes, rate, take: 0, now: 0, since: None, near: 0., ticked: Instant::now(), clock: None, goes_on: false, held: false, drawn: Instant::now(), width: Rc::default(), track: Rc::default(), aimed: None, choosing: false, chooser: Rc::default() }
    }

    /// The number of the last picture of the take. It shows the end; the one after it is the first again.
    fn last(&self) -> usize { ((self.takes[self.take].long*self.rate).round() as usize).max(1) }

    /// The number that the file gives to a picture: a take can begin at 1001, or before 0.
    fn number(&self, picture: usize) -> i64 { ((self.takes[self.take].from*self.rate).round() as i64).saturating_add(picture as i64) }

    /// The take and the time in it that are shown, and how far the picture has made room for all of it.
    pub fn moment(&self) -> (usize, f64, f32) { (self.take, (self.now as f64/self.rate).min(self.takes[self.take].long), self.near) }

    pub fn moves(&self) -> bool { self.since.is_some() }

    /// The time that a picture may take while the model moves.
    pub fn time(&self) -> f32 { (1./self.rate) as f32 }

    fn due(&self, now: Instant) -> usize {
        self.since.map_or(self.now, |(start, from)| (from+passed(start,self.rate,now)) % (self.last()+1))
    }

    fn stop(&mut self) { (self.since, self.clock, self.goes_on) = (None, None, false); }
}

impl Model {
    /// The model can move from now on, and does so at once.
    pub fn plays(&mut self, play: Play, cx: &mut Context<Self>) {
        self.play = Some(play);
        self.start(cx);
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(play) = &mut self.play else { return };
        if play.now >= play.last() { play.now = 0; }
        let now = Instant::now();
        (play.since, play.goes_on, play.drawn, play.ticked) = (Some((now,play.now)), false, now, now);
        play.clock = Some(Clock::new(now, play.rate, cx));
        self.draw(cx);
        cx.notify();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(play) = &mut self.play else { return };
        let now = Instant::now();
        if now.saturating_duration_since(play.drawn) > UNSEEN {
            play.stop();
            play.goes_on = true;
            return;
        }
        let due = play.due(now);
        if due != play.now {
            play.now = due;
            play.near = (play.near+(now-play.ticked).as_secs_f32()/WIDEN.as_secs_f32()).min(1.);
            play.ticked = now;
            // (the window is drawn anew when the picture is there, with its number)
            self.draw(cx);
        }
    }

    /// Shows one picture of the take, and stays there.
    fn stay(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(play) = &mut self.play else { return };
        play.stop();
        let at = at.min(play.last());
        if at != play.now { play.near = 1.; }
        play.now = at;
        self.draw(cx);
        cx.notify();
    }

    fn hold(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(play) = &mut self.play else { return };
        let moved = play.moves() || play.held && play.goes_on;
        play.held = true;
        self.stay(at, cx);
        if let Some(play) = &mut self.play { play.goes_on = moved; }
    }

    fn aim(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        let Some(play) = self.play.as_mut().filter(|p| p.aimed != at) else { return };
        play.aimed = at;
        cx.notify();
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        let Some(play) = &mut self.play else { return };
        if !std::mem::take(&mut play.held) { return; }
        play.aimed = None;
        if play.goes_on { self.start(cx); } else { cx.notify(); }
    }

    fn choose(&mut self, take: usize, cx: &mut Context<Self>) {
        let Some(play) = &mut self.play else { return };
        let moved = play.moves();
        play.stop();
        (play.take, play.now, play.near, play.aimed, play.choosing) = (take, 0, 1., None, false);
        if moved { self.start(cx); } else { self.draw(cx); cx.notify(); }
    }

    /// True if the key was meant for the motion.
    pub fn key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(play) = &self.play else { return false };
        let (now, last) = (play.now, play.last());
        match key {
            "k" if play.moves() => self.stay(now, cx),
            "k" => self.start(cx),
            "left" => self.stay(if now == 0 { last } else { now-1 }, cx),
            "right" => self.stay(if now >= last { 0 } else { now+1 }, cx),
            "home" => self.stay(0, cx),
            "end" => self.stay(last, cx),
            _ => return false,
        }
        true
    }

    /// The strip with the time, under the model and never on it.
    pub fn time_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.awaited { return Some(div().w_full().h(px(HEIGHT)).flex_none().bg(rgb(BAR)).into_any_element()); }
        let play = self.play.as_mut()?;
        play.drawn = Instant::now();
        // (seen again: it goes on from where it was)
        if play.goes_on && !play.held { cx.spawn(async move |this, cx| { let _ = this.update(cx, |v, cx| if v.play.as_ref().is_some_and(|p| p.goes_on && !p.held) { v.start(cx); }); }).detach(); }
        let play = self.play.as_ref()?;
        let on = |alpha: f32| hsla(0., 0., 1., alpha);
        let (text, faint, line, hover): (Hsla, _, _, _) = (rgb(0xf0f0f0).into(), on(0.6), on(0.2), on(0.1));
        let accent = cx.global::<rf_ui::Theme>().accent;
        let (now, last, wide) = (play.now, play.last(), !(1. ..NARROW).contains(&play.width.get()));
        let (first, end) = (play.number(0).to_string(), play.number(last).to_string());
        let digits = first.len().max(end.len());
        let button = |id: &'static str, icon: L, tip: &'static str, does: fn(&mut Self, &mut Context<Self>), cx: &mut Context<Self>| {
            div().id(id).size(px(30.)).flex_none().flex().items_center().justify_center().rounded(px(6.)).hover(move |s| s.bg(hover))
                .child(Icon::new(icon).size(rf_ui::tokens::icon::MD).text_color(text))
                .tooltip(move |_, cx| rf_ui::tooltip::text(SharedString::from(tip), cx))
                .on_click(cx.listener(move |v, _, _, cx| does(v,cx)))
        };
        let width = play.width.clone();
        let mut bar = h_flex().id("model-time").relative().w_full().h(px(HEIGHT)).flex_none().px_2().gap_2().bg(rgb(BAR)).text_xs().text_color(text)
            .child(canvas(move |b, _, _| width.set(f32::from(b.size.width)), |_, _, _, _| {}).absolute().size_full());
        if wide { bar = bar.child(button("model-back", L::SkipBack, t!("Hareketin önceki karesi (←)"), |v, cx| { v.key("left",cx); }, cx)); }
        bar = bar.child(button("model-play", if play.moves() || play.goes_on { L::Pause } else { L::Play }, t!("Hareketi oynat ya da duraklat (K)"), |v, cx| { v.key("k",cx); }, cx));
        if wide { bar = bar.child(button("model-on", L::SkipForward, t!("Hareketin sonraki karesi (→)"), |v, cx| { v.key("right",cx); }, cx)); }
        // (as wide as the longest number: the line beside it must not move while the numbers run)
        bar = bar.child(div().flex_none().px_1().min_w(px(7.2*digits as f32+12.)).font_weight(FontWeight::SEMIBOLD).child(play.number(now).to_string()))
            .child(self.track(now as f32/last as f32, last, line, accent, text, cx));
        if wide { bar = bar.child(div().flex_none().text_right().text_color(faint).child(format!("{end} • {}", t!("saniyede {n} kare").replace("{n}",&rate_text(play.rate))))); }
        if play.takes.len() > 1 {
            let chooser = play.chooser.clone();
            bar = bar.child(div().id("model-take").flex_none().max_w(px(180.)).truncate().px_2().py_0p5().rounded(px(5.)).border_1().border_color(line).cursor_pointer()
                .hover(move |s| s.bg(hover)).tooltip(|_, cx| rf_ui::tooltip::text(SharedString::from(t!("Dosyadaki hareketler")), cx))
                .on_click(cx.listener(|v, _, _, cx| { if let Some(p) = &mut v.play { p.choosing = !p.choosing; } cx.notify(); }))
                .relative().child(canvas(move |b, _, _| chooser.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
                .child(name(&play.takes, play.take)));
        }
        if play.choosing {
            // (only the rows that are seen are made: a file can have any number of takes)
            let rows = uniform_list("model-takes", play.takes.len(), cx.processor(move |v, seen: std::ops::Range<usize>, _, cx| {
                let Some(play) = &v.play else { return Vec::new() };
                seen.map(|i| div().id(("model-take",i)).w_full().h(px(ROW)).px_3().flex().items_center().rounded(px(5.)).cursor_pointer().hover(move |s| s.bg(hover))
                    .when(i == play.take, |d| d.font_weight(FontWeight::SEMIBOLD)).child(div().truncate().child(name(&play.takes,i)))
                    .on_click(cx.listener(move |v, _, _, cx| v.choose(i,cx)))).collect()
            })).w_full().h(px(ROW*play.takes.len().min(12) as f32));
            bar = bar.child(deferred(v_flex().absolute().bottom(px(HEIGHT-4.)).right(px(8.)).w(px(260.))
                .p_1().rounded(px(8.)).border_1().border_color(line).bg(rgb(0x2a2a2a)).shadow_lg().occlude().child(rows)
                .on_mouse_down_out(cx.listener(|v, e: &MouseDownEvent, _, cx| {
                    let Some(p) = &mut v.play else { return };
                    // (a press on the button closes it with the click, and would open it again if it were closed here)
                    if p.chooser.get().is_some_and(|b| b.contains(&e.position)) { return; }
                    p.choosing = false;
                    cx.notify();
                }))));
        }
        Some(bar.into_any_element())
    }

    /// The line of time, with the place that is shown.
    fn track(&self, at: f32, last: usize, line: Hsla, accent: Hsla, knob: Hsla, cx: &mut Context<Self>) -> AnyElement {
        struct TimeDrag;
        struct Nothing;
        impl Render for Nothing { fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement { div() } }
        let place = self.play.as_ref().map(|p| p.track.clone()).unwrap_or_default();
        let picture = move |x: Pixels, b: Bounds<Pixels>| ((f32::from(x-b.origin.x)/f32::from(b.size.width).max(1.)).clamp(0.,1.)*last as f32).round() as usize;
        let (known, seen) = (place.clone(), place.clone());
        let aimed = self.play.as_ref().and_then(|p| Some((p.aimed? as f32/last as f32, p.number(p.aimed?))));
        div().id("model-track").relative().flex_1().min_w(px(40.)).h_full().cursor_pointer()
            .child(canvas(move |b, _, _| place.set(Some(b)), move |b, _, window, _| {
                let (wide, middle) = (f32::from(b.size.width), b.origin.y+b.size.height/2.);
                let mut part = |to: f32, colour: Hsla| window.paint_quad(fill(Bounds::new(point(b.origin.x,middle-px(2.)), size(px((to*wide).max(2.)),px(4.))), colour).corner_radii(px(2.)));
                part(1., line);
                part(at, accent);
                window.paint_quad(fill(Bounds::centered_at(point(b.origin.x+px(at*wide),middle), size(px(12.),px(12.))), knob).corner_radii(px(6.)));
            }).absolute().size_full())
            .children(aimed.map(|(at, number)| number_card(at,number,cx)))
            .on_mouse_move(cx.listener(move |v, e: &MouseMoveEvent, _, cx| if let Some(b) = seen.get() { v.aim(Some(picture(e.position.x,b)), cx); }))
            .on_hover(cx.listener(|v, over: &bool, _, cx| if !over && v.play.as_ref().is_some_and(|p| !p.held) { v.aim(None,cx); }))
            .on_mouse_down(MouseButton::Left, cx.listener(move |v, e: &MouseDownEvent, _, cx| if let Some(b) = known.get() { v.hold(picture(e.position.x,b), cx); }))
            // the moves keep coming when the pointer leaves the strip and the window, and the button going up anywhere ends it
            .on_drag(TimeDrag, |_, _, _, cx| cx.new(|_| Nothing))
            .on_drag_move(cx.listener(move |v, e: &DragMoveEvent<TimeDrag>, _, cx| {
                if !v.play.as_ref().is_some_and(|p| p.held) { return; }
                if e.event.pressed_button == Some(MouseButton::Left) {
                    let at = picture(e.event.position.x,e.bounds);
                    v.aim(Some(at), cx);
                    v.hold(at, cx);
                } else { v.let_go(cx); }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, cx| v.let_go(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|v, _, _, cx| v.let_go(cx)))
            .into_any_element()
    }
}

/// The number of the picture under the pointer, `at` that share of the line of time.
fn number_card(at: f32, number: i64, cx: &App) -> AnyElement {
    const WIDE: f32 = 120.;
    deferred(div().absolute().left(relative(at)).bottom(px(HEIGHT-8.)).child(
        div().ml(px(-WIDE/2.)).w(px(WIDE)).flex().justify_center().child(rf_ui::tooltip::card(cx).child(number.to_string())))).into_any_element()
}

/// Blender writes the skeleton before the name of every motion (`Armature|Run`). If it is the same one for all, it says nothing.
fn shorten(takes: &mut [Take]) {
    let parts = |t: &Take| t.name.split_once('|').map(|(before, own)| (before.to_string(), own.trim().to_string())).filter(|(_, own)| !own.is_empty());
    let Some((first, _)) = takes.first().and_then(parts) else { return };
    let Some(own) = takes.iter().map(|t| parts(t).filter(|(before, _)| *before == first).map(|(_, own)| own)).collect::<Option<Vec<_>>>() else { return };
    for (take, own) in takes.iter_mut().zip(own) { take.name = own; }
}

fn name(takes: &[Take], i: usize) -> SharedString {
    let name = takes[i].name.trim();
    if name.is_empty() { t!("Hareket {n}").replace("{n}",&(i+1).to_string()).into() } else { name.to_string().into() }
}

fn rate_text(rate: f64) -> String {
    let text = format!("{rate:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    // (named one by one: gpui has a `test` of its own)
    use super::{Duration, Instant, Play, Take, next, passed, rate_text};

    #[test]
    fn model_time_follows_the_clock_and_begins_again() {
        let mut play = Play::new(vec![Take { name: String::new(), from: 0., long: 0.4 }], 25.);
        let start = Instant::now();
        play.since = Some((start,8));
        let at = |ms: u64| play.due(start+Duration::from_millis(ms));
        // (11 pictures: 0 to 10)
        assert_eq!([at(0), at(39), at(40), at(80), at(120), at(600)], [8,8,9,10,0,1]);
        // an hour later it has not drifted
        assert_eq!(at(3_600_000), (8+90_000)%11);
        for rate in [23.976, 24., 25., 29.97, 30., 120.] {
            let mut now = start;
            for i in 1..500 { now = next(start,rate,now); assert_eq!(passed(start,rate,now), i, "{rate}"); }
        }
    }

    #[test]
    fn model_motions_are_named_without_the_skeleton_they_share() {
        let of = |names: &[&str]| Play::new(names.iter().map(|n| Take { name: n.to_string(), from: 0., long: 1. }).collect(), 24.).takes.into_iter().map(|t| t.name).collect::<Vec<_>>();
        assert_eq!(of(&["Armature|Jump","Armature|Run"]), ["Jump","Run"]);
        assert_eq!(of(&["Armature|mixamo.com|Layer0"]), ["mixamo.com|Layer0"]);
        // two skeletons, a name without one, and nothing after it: as the file says
        for names in [&["Cat|Run","Dog|Run"][..], &["Armature|Run","Take 001"], &["Armature|Run","Armature|"], &[""]] { assert_eq!(of(names), names); }
        assert!(of(&[]).is_empty());
    }

    #[test]
    fn model_time_ends_at_the_end_of_the_take() {
        let mut play = Play::new(vec![Take { name: String::new(), from: 0., long: 1.01 }, Take { name: String::new(), from: 0., long: 0. }], 24.);
        play.now = play.last();
        assert_eq!((play.now, play.moment()), (24, (0,1.,0.)));
        play.takes[0].long = 0.99;
        assert_eq!((play.last(), play.moment()), (24, (0,0.99,0.)));
        play.take = 1;
        assert_eq!((play.last(), play.moment()), (1, (1,0.,0.)));
        assert_eq!([24., 24_000./1001., 29.97].map(rate_text), ["24", "23.976", "29.97"]);
    }

    #[test]
    fn model_time_has_the_numbers_of_the_file() {
        let ends = |from: f64, to: f64, rate: f64| {
            let play = Play::new(vec![Take { name: String::new(), from: from/rate, long: (to-from)/rate }], rate);
            (play.number(0), play.number(play.last()))
        };
        for rate in [24., 25., 24_000./1001., 30_000./1001., 60.] {
            for (from, to) in [(1001,1200), (0,60), (-10,14), (1,2), (86_400,100_000)] { assert_eq!(ends(from as f64,to as f64,rate), (from,to), "{rate}"); }
        }
    }
}
