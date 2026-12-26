//! A video that plays in the window, in the place of its preview: the
//! pictures, the bar below them, and what the keys do.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use drive_daemon::reel::{self, Clock, Reel, Take};
use gpui::{Bounds, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, Size, canvas};

use super::scrub::clock as spoken;
use super::*;
use crate::sound::{Speaker, Volume};

/// The height of the bar below the pictures.
pub(super) const CONTROLS: f32 = 44.;

/// The height of the row that says and changes the quality.
pub(super) const QUALITY: f32 = 40.;

/// After this long the daemon may have closed the address.
const RESTED: Duration = Duration::from_secs(60);

/// A short wait shows nothing, so that a jump does not flicker.
const PATIENCE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Form {
    Copy,
    Original,
    Low,
    /// The server converts it, to so many lines. The person agreed to it for
    /// this one video.
    Server(u64),
}

/// Why a quality cannot be chosen.
const NO_COPY: &str = "There is no smaller copy yet. A computer of this vault with FFmpeg makes it.";

/// What the window says when a video that the server converts ends early.
const LOST: &str = "The server no longer sends this video. It forgets a video after a pause of a few minutes.";

/// Which knob of the bar the pointer holds.
#[derive(Clone, Copy, PartialEq)]
enum Knob {
    Place,
    Volume,
}

/// The video that plays.
pub(super) struct Playing {
    /// Which run of the player this is: an answer to an older one is late.
    run: u64,
    key: String,
    path: String,
    /// Where the daemon serves it.
    url: String,
    pub(super) form: Form,
    /// What the daemon said about what plays.
    facts: Value,
    clock: Arc<Clock>,
    reel: Option<Arc<Reel>>,
    take: Option<Take>,
    speaker: Option<Speaker>,
    picture: Option<Arc<RenderImage>>,
    /// The person wants it to go on.
    on: bool,
    /// Since when no picture came that is due.
    waits: Option<Instant>,
    rests: Option<Instant>,
    ended: bool,
    silent: bool,
    /// The place that the pointer or a key chose and that is not shown yet.
    aim: Option<f64>,
}

/// What stays when another video plays.
pub(super) struct Player {
    pub(super) now: Option<Playing>,
    runs: u64,
    volume: Volume,
    muted: Option<u32>,
    held: Option<Knob>,
    places: [Rc<Cell<Bounds<Pixels>>>; 2],
    bar: FocusHandle,
    /// The video for which that was asked last, and what the daemon said:
    /// which smaller copies there are, and whether the server converts.
    ways: Option<(String, Value)>,
    /// Whether this window can play, for the program that was looked at.
    inside: Option<(PathBuf, bool)>,
}

impl Player {
    pub(super) fn new(cx: &mut Context<Drive>) -> Self {
        Self { bar: cx.focus_handle(), now: None, runs: 0, volume: Arc::new(AtomicU32::new(100)), muted: None, held: None, places: Default::default(), ways: None, inside: None }
    }
}

#[cfg(test)]
impl Player {
    pub(super) fn has_copies(&self) -> bool {
        self.ways.as_ref().is_some_and(|w| w.1["copies"].is_object())
    }
}

/// How far along a bar a pointer is.
fn along(b: Bounds<Pixels>, x: Pixels) -> f64 {
    let wide = f64::from(b.size.width).max(1.);
    ((f64::from(x) - f64::from(b.origin.x)) / wide).clamp(0., 1.)
}

fn picture(p: reel::Picture, f: reel::Facts) -> Option<Arc<RenderImage>> {
    let pixels = image::RgbaImage::from_raw(f.width, f.height, p.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

impl Playing {
    /// The place in the video, in seconds.
    pub(super) fn at(&self) -> f64 {
        self.clock.now()
    }

    /// The server has the key of it now, and forgets it by itself after a
    /// while. The person is asked before it gets the key again.
    pub(super) fn lent(&self) -> bool {
        matches!(self.form, Form::Server(_))
    }
}

impl Drive {
    /// Plays in the window where that is possible, or else in another
    /// program, from a place in the video.
    pub(super) fn play_from(&mut self, path: &str, form: Form, seconds: f64, cx: &mut Context<Self>) {
        let shown = self.shown_file().filter(|e| self.list.path_of(e) == path);
        let Some(e) = shown.filter(|_| reel::ready(&self.program)) else {
            return self.play_outside(path, form, seconds as u64, cx);
        };
        let run = self.player.runs + 1;
        self.player.runs = run;
        // The last picture stays until the next one comes.
        if !self.plays(&e) {
            self.stop_playing(cx);
        }
        let before = self.player.now.take().and_then(|n| n.picture);
        let clock = Arc::<Clock>::default();
        clock.set(seconds);
        self.player.now = Some(Playing {
            run, key: key(&e), path: path.into(), url: String::new(), form, facts: Value::Null, clock, reel: None, take: None, speaker: None, picture: before,
            on: true, waits: Some(Instant::now()), rests: None, ended: false, silent: false, aim: None,
        });
        self.moment = None;
        self.enlarged = false;
        let (program, folder) = (self.program.clone(), self.paths.runtime.clone());
        self.ask(ask_for(path, form), cx, move |this, r, cx| {
            if this.playing(run).is_none() {
                // The person left it while the server opened it.
                if let (Ok(v), Form::Server(_)) = (&r, form) {
                    this.end_serving(text(v, "url"), cx);
                }
                return;
            }
            let facts = match r {
                Ok(v) => v,
                Err(e) => {
                    this.stop_playing(cx);
                    return this.fail(&e, cx);
                }
            };
            let url = text(&facts, "url").to_string();
            if let Some(now) = this.playing(run) {
                now.url = url.clone();
                now.facts = facts.clone();
            }
            let told = matches!(form, Form::Server(_)).then(|| reel::Facts::told(&facts));
            let opened = cx.background_spawn(async move {
                match told {
                    Some(told) => Reel::lent(&program, &folder, &url, told?),
                    None => Reel::open(&program, &folder, &url, (1920, 1080)),
                }
            });
            cx.spawn(async move |this, cx| {
                let opened = opened.await;
                let _ = this.update(cx, |this, cx| this.opened(run, facts, opened, cx));
            }).detach();
        });
        cx.notify();
    }

    fn playing(&mut self, run: u64) -> Option<&mut Playing> {
        self.player.now.as_mut().filter(|n| n.run == run)
    }

    fn opened(&mut self, run: u64, facts: Value, opened: Result<Reel, String>, cx: &mut Context<Self>) {
        let Some(now) = self.playing(run) else { return };
        let (at, now_form) = (now.clock.now(), now.form);
        let started = opened.map(|r| now.reel = Some(Arc::new(r))).and_then(|()| self.decode(at, cx));
        if let (Err(_), Form::Server(_)) = (&started, now_form) {
            self.stop_playing(cx);
            return self.fail(LOST, cx);
        }
        if started.is_err() {
            // The address is good; only this window cannot read the file.
            self.stop_playing(cx);
            return self.outside(&facts, at as u64, cx);
        }
        cx.notify();
        cx.spawn(async move |this, cx| loop {
            let Ok(Some(wait)) = this.update(cx, |this, cx| this.step_video(run, cx)) else { break };
            cx.background_executor().timer(wait).await;
        }).detach();
    }

    /// Decodes from a place on.
    fn decode(&mut self, at: f64, cx: &mut Context<Self>) -> Result<(), String> {
        let volume = self.player.volume.clone();
        let Some(now) = &mut self.player.now else { return Ok(()) };
        let Some(reel) = now.reel.clone() else { return Ok(()) };
        // The one before ends first, so that two never work at a time.
        (now.take, now.speaker) = (None, None);
        now.clock.set(at);
        (now.waits, now.ended, now.aim) = (Some(Instant::now()), false, None);
        let take = reel.start(at)?;
        if reel.facts().sound {
            now.speaker = Speaker::start(take.sound(), now.clock.clone(), at, volume).ok();
            now.silent = now.speaker.is_none();
        }
        now.take = Some(take);
        cx.notify();
        Ok(())
    }

    /// Shows the picture whose time has come, and says when to look again.
    fn step_video(&mut self, run: u64, cx: &mut Context<Self>) -> Option<Duration> {
        self.playing(run)?;
        let same = self.shown_file().map(|e| key(&e));
        let now = self.playing(run)?;
        if same.as_ref() != Some(&now.key) {
            self.stop_playing(cx);
            return None;
        }
        let facts = now.reel.as_ref()?.facts();
        let look = now.take.as_mut()?.look(now.clock.now());
        let late = now.waits.is_some_and(|w| w.elapsed() > PATIENCE);
        let mut old = None;
        if let Some(p) = look.picture {
            old = now.picture.take();
            now.picture = picture(p, facts);
            cx.notify();
        }
        if look.more || (old.is_some() && now.waits.is_some()) {
            // There is something to go on with.
            if now.waits.take().is_some() {
                cx.notify();
            }
            if now.on {
                now.clock.start();
            }
        } else if look.ended {
            now.waits = None;
            if !now.ended && (now.clock.now() >= facts.seconds || !now.clock.runs()) {
                now.clock.stop();
                (now.ended, now.on) = (true, false);
                cx.notify();
            }
        } else if now.waits.is_none() {
            // Nothing is ready: the pictures and the sound wait.
            now.clock.stop();
            now.waits = Some(Instant::now());
        } else if now.waits.is_some_and(|w| w.elapsed() > PATIENCE) != late {
            cx.notify();
        }
        let lost = look.ended && now.lent() && now.clock.now() < facts.seconds - 3.;
        let failed = look.ended && now.picture.is_none();
        if let Some(old) = old {
            cx.drop_image(old, None);
        }
        if lost {
            self.stop_playing(cx);
            self.fail(LOST, cx);
            return None;
        }
        if failed {
            let (path, form) = (now.path.clone(), now.form);
            self.stop_playing(cx);
            self.play_outside(&path, form, 0, cx);
            return None;
        }
        Some(Duration::from_secs_f64(if self.playing(run)?.on { (0.5 / facts.rate).clamp(0.004, 0.02) } else { 0.05 }))
    }

    /// Ends the video, and with it the decoder and the sound.
    pub(super) fn stop_playing(&mut self, cx: &mut Context<Self>) {
        self.player.held = None;
        if let Some(now) = self.player.now.take() {
            if now.lent() && !now.url.is_empty() {
                self.end_serving(&now.url, cx);
            }
            if let Some(p) = now.picture {
                cx.drop_image(p, None);
            }
            cx.notify();
        }
    }

    /// The bar had the keyboard and goes away with this frame. Without this
    /// the keys of the next moment would reach nothing.
    pub(super) fn bar_leaves(&self, window: &Window, cx: &gpui::App) -> bool {
        self.player.bar.contains_focused(window, cx) && !self.shown_file().is_some_and(|e| self.plays(&e))
    }

    /// Where this file is, when it plays. What is over begins anew.
    pub(super) fn place_of(&self, path: &str) -> f64 {
        self.player.now.as_ref().filter(|n| n.path == path && !n.ended).map_or(0., |n| n.at())
    }

    /// Whether this file plays in the window.
    pub(super) fn plays(&self, e: &Value) -> bool {
        self.player.now.as_ref().is_some_and(|n| n.key == key(e))
    }

    pub(super) fn play_or_pause(&mut self, cx: &mut Context<Self>) {
        let Some(now) = &mut self.player.now else { return };
        if now.on {
            now.on = false;
            now.rests = Some(Instant::now());
            now.clock.stop();
            return cx.notify();
        }
        let rested = now.rests.take().is_some_and(|r| r.elapsed() > RESTED) && !now.lent();
        let at = if now.ended { 0. } else { now.clock.now() };
        if now.ended && now.lent() {
            return self.go_to(at, cx);
        }
        if now.ended || rested {
            let (path, form) = (now.path.clone(), now.form);
            return self.play_from(&path, form, at, cx);
        }
        now.on = true;
        if now.waits.is_none() {
            now.clock.start();
        }
        cx.notify();
    }

    pub(super) fn go_to(&mut self, at: f64, cx: &mut Context<Self>) {
        let Some(now) = &mut self.player.now else { return };
        let Some(f) = now.reel.as_ref().map(|r| r.facts()) else { return };
        let at = at.clamp(0., (f.seconds - 0.1).max(0.));
        let rested = now.rests.is_some_and(|r| r.elapsed() > RESTED) && !now.lent();
        if rested {
            let (path, form) = (now.path.clone(), now.form);
            return self.play_from(&path, form, at, cx);
        }
        if let Err(e) = self.decode(at, cx) {
            self.stop_playing(cx);
            self.fail(&e, cx);
        }
    }

    pub(super) fn go_by(&mut self, by: f64, cx: &mut Context<Self>) {
        if let Some(at) = self.player.now.as_ref().map(|n| n.clock.now()) {
            self.go_to(at + by, cx);
        }
    }

    fn set_volume(&mut self, percent: u32, cx: &mut Context<Self>) {
        self.player.muted = None;
        self.player.volume.store(percent.min(100), Ordering::Relaxed);
        cx.notify();
    }

    pub(super) fn mute(&mut self, cx: &mut Context<Self>) {
        let p = &mut self.player;
        match p.muted.take() {
            Some(before) => p.volume.store(before, Ordering::Relaxed),
            None => p.muted = Some(p.volume.swap(0, Ordering::Relaxed)),
        }
        cx.notify();
    }

    /// The keys of the view over the whole window. True when it was one.
    pub(super) fn video_key(&mut self, k: &str, cx: &mut Context<Self>) -> bool {
        if self.player.now.is_none() {
            return false;
        }
        match k {
            "space" => self.play_or_pause(cx),
            "left" => self.go_by(-5., cx),
            "right" => self.go_by(5., cx),
            "m" => self.mute(cx),
            _ => return false,
        }
        true
    }

    // -- the server converts it ----------------------------------------------------------

    /// The server forgets the video now, and not when it notices.
    fn end_serving(&mut self, url: &str, cx: &mut Context<Self>) {
        self.ask_across(json!({"op": "stop-playing", "url": url}), cx, |_, _, _| {});
    }

    /// Which smaller copies of this video there are, and whether the server
    /// converts it. That is asked once for each that is chosen.
    fn copies_of(&mut self, e: &Value, cx: &mut Context<Self>) -> Value {
        let key = key(e);
        if let Some((_, ways)) = self.player.ways.as_ref().filter(|(k, _)| *k == key) {
            return ways.clone();
        }
        if !self.online {
            return Value::Null;
        }
        self.player.ways = Some((key.clone(), Value::Null));
        let path = self.list.path_of(e);
        self.ask(json!({"op": "convertible", "path": path}), cx, move |this, r, cx| {
            if let Some(known) = this.player.ways.as_mut().filter(|(k, _)| *k == key) {
                known.1 = r.unwrap_or_default();
                cx.notify();
            }
        });
        Value::Null
    }

    /// Another file shows, so the next video asks anew.
    pub(super) fn other_shows(&mut self, e: &Value) {
        let key = key(e);
        self.player.ways.take_if(|(k, _)| *k != key);
    }

    /// Whether a video plays in this window. Each frame asks, and the answer
    /// needs the disk.
    pub(super) fn plays_inside(&mut self) -> bool {
        if self.player.inside.as_ref().is_none_or(|(of, _)| *of != self.program) {
            self.player.inside = Some((self.program.clone(), reel::ready(&self.program)));
        }
        self.player.inside.as_ref().is_some_and(|i| i.1)
    }

    /// The qualities of a video, of which the one that plays is pressed in,
    /// and in words where it comes from. Without a player in this window it
    /// is always there, and another program plays what one presses.
    pub(super) fn quality(&mut self, t: Theme, e: &Value, cx: &mut Context<Self>) -> Option<El> {
        let inside = self.plays_inside();
        if inside && !self.plays(e) {
            return None;
        }
        let ways = self.copies_of(e, cx);
        let now = self.player.now.as_ref().filter(|n| n.key == key(e));
        let shown = now.map(|n| match (n.form, text(&n.facts, "playing")) {
            (Form::Server(lines), _) => lines,
            (_, "copy") => if n.facts["low"] == true { 360 } else { 720 },
            (_, "original") | (Form::Original, _) => 0,
            (Form::Low, _) => 360,
            _ => 720,
        });
        let lent = now.is_some_and(Playing::lent);
        let words = now.map(|n| if n.facts.is_null() { "Opening…".to_string() } else { form_words(&n.facts) });
        let path = self.list.path_of(e);
        let online = self.online;
        // Only this window can play what the server sends.
        let server = inside && ways["convertible"] == true;
        let all: Vec<(u64, &'static str, &'static str, bool)> = [(0, "quality-original", "Original"), (720, "quality-720", "720p"), (360, "quality-360", "360p")].into_iter().filter_map(|(lines, id, label)| {
            let copy = text(&ways["copies"], &lines.to_string()).to_string();
            // The original is as small as such a copy would be.
            (copy != "not-needed" || shown == Some(lines)).then(|| (lines, id, label, lines == 0 || copy == "ready" || server || shown == Some(lines)))
        }).collect();
        let last = all.len() - 1;
        let keys = all.into_iter().enumerate().map(|(i, (lines, id, label, may))| {
            let on = shown == Some(lines);
            let may_now = may && online;
            let path = path.clone();
            let ready = ways["copies"][lines.to_string()] == "ready";
            ui::unless(map::spot_if(div().id(id), id, label, may_now).role(Role::RadioButton).aria_label(label)
                .aria_toggled(if on { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                .h_full().px(em(12.)).flex().items_center().text_size(em(12.)).tab_index(0)
                .when(i == 0, |d| d.rounded_l(em(3.))).when(i == last, |d| d.rounded_r(em(3.)))
                .when(i > 0, |d| d.border_l_1().border_color(t.edge))
                .map(|d| if on { d.bg(t.chosen()).text_color(t.text).shadow(vec![theme::sunk()]) } else {
                    d.bg(t.face()).text_color(t.ink).shadow(theme::raised().into_iter().take(1).collect()).when(may_now, |d| d.cursor_pointer().hover(move |s| s.bg(t.face_hover())))
                })
                .when(!may_now && !on, |d| d.opacity(0.55))
                .focus_visible(move |s| s.shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), if on { t.text } else { t.ink }).spread_radius(px(2.)).inset()]))
                .when(may_now && !on, |d| d.on_click(cx.listener(move |this, _, _, cx| {
                    let form = match lines {
                        0 => Form::Original,
                        720 if ready => Form::Copy,
                        _ if ready => Form::Low,
                        _ if lent => Form::Server(lines),
                        _ => return this.ask_lend(&path, lines, cx),
                    };
                    let at = this.place_of(&path);
                    this.play_from(&path, form, at, cx);
                })))
                .child(label), may_now, if online { NO_COPY } else { AWAY })
        }).collect::<Vec<_>>();
        Some(div().h(em(QUALITY)).flex_none().px(em(12.)).pb(em(8.)).flex().items_center().gap(em(12.)).bg(t.stage).overflow_hidden()
            // One alone is no choice.
            .when(last > 0, |d| d.child(div().id("quality").role(Role::RadioGroup).aria_label("Quality").flex_none().h(em(26.)).flex().rounded(em(4.)).border_1().border_color(t.edge)
                .shadow(vec![gpui::BoxShadow::new(px(0.), px(1.), theme::black(0.32)).blur_radius(px(3.))]).children(keys)))
            .children(words.map(|w| map::spot(div().id("quality-words"), "quality-words", w.clone()).role(Role::Status).aria_label(w.clone()).flex_1().min_w(em(0.)).line_clamp(2).text_size(em(12.)).line_height(em(15.)).text_color(t.soft).child(w)))
            .into_any_element())
    }

    pub(super) fn ask_lend(&mut self, path: &str, lines: u64, cx: &mut Context<Self>) {
        self.dialogs.show(Modal::Lend { path: path.into(), lines });
        cx.notify();
    }

    fn lend(&mut self, path: &str, lines: u64, cx: &mut Context<Self>) {
        if let Some(number) = self.dialogs.open().map(|o| o.number) {
            self.dialogs.close(number);
        }
        let at = self.place_of(path);
        self.play_from(path, Form::Server(lines), at, cx);
    }

    pub(super) fn lend_dialog(&self, t: Theme, path: &str, lines: u64, cx: &mut Context<Self>) -> (String, Vec<El>, Vec<El>) {
        let p = |s: &'static str| div().child(s).into_any_element();
        let first = format!("This video has no {lines}p copy yet. The server can make it smaller while you watch, and saves nothing. For that it gets the key of this one video, and no other key.");
        let body = vec![div().child(first).into_any_element(),
            p("It forgets the key when you stop, choose Original or lock, or after 3 minutes without a player."),
            p("Whoever controls the server can read the video meanwhile, and could copy its key. A copied key goes on opening this version of this file, and nothing else.")];
        let path = path.to_string();
        ("Let the server convert it while you watch?".into(), body, vec![
            button(t, "modal-cancel", "Cancel", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element(),
            button(t, "modal-ok", format!("Play in {lines}p"), Kind::Primary, true, cx.listener(move |this, _, _, cx| this.lend(&path, lines, cx))).into_any_element(),
        ])
    }

    // -- another program ---------------------------------------------------------------

    /// What plays here goes on in another program. That cannot jump in what
    /// the server sends, so it gets a copy or the original.
    pub(super) fn play_elsewhere(&mut self, path: &str, cx: &mut Context<Self>) {
        let now = self.player.now.as_ref().filter(|n| n.path == path).map(|n| n.form);
        let form = now.filter(|f| !matches!(f, Form::Server(_))).unwrap_or(Form::Copy);
        let at = self.place_of(path);
        self.play_outside(path, form, at as u64, cx);
    }

    /// Opens the player of this computer on the verified video and says
    /// which form of it plays.
    pub(super) fn play_outside(&mut self, path: &str, form: Form, seconds: u64, cx: &mut Context<Self>) {
        self.stop_playing(cx);
        self.ask(ask_for(path, form), cx, move |this, r, cx| match r {
            Ok(v) => this.outside(&v, seconds, cx),
            Err(e) => this.fail(&e, cx),
        });
    }

    fn outside(&mut self, facts: &Value, seconds: u64, cx: &mut Context<Self>) {
        self.say(form_words(facts), cx);
        let url = text(facts, "url");
        // Many players know the place in an address.
        cx.open_url(&if seconds > 0 { format!("{url}#t={seconds}") } else { url.into() });
    }

    // -- what shows --------------------------------------------------------------------

    /// The pictures in this room.
    pub(super) fn screen(&self, e: &Value, room: Size<f32>, cx: &mut Context<Self>) -> Option<El> {
        let now = self.player.now.as_ref().filter(|n| n.key == key(e))?;
        let slow = now.waits.is_some_and(|w| w.elapsed() > PATIENCE);
        let words = if slow { "Loading…" } else { "" };
        let name = format!("Video {}", text(e, "name"));
        let body = now.picture.clone().map(|p| {
            let own = p.size(0).map(|n| i32::from(n) as f32);
            // A small video grows to its room: it was made to be watched.
            let by = (room.width / own.width).min(room.height / own.height).max(0.01);
            div().w(em(own.width * by)).h(em(own.height * by)).child(gpui::img(p).size_full())
        });
        Some(map::spot(div().id("video"), "video", name.clone()).role(Role::Image).aria_label(name).relative().flex().items_center().justify_center().cursor_pointer()
            .min_w(em(120.)).min_h(em(60.))
            .on_click(cx.listener(|this, c: &gpui::ClickEvent, w, cx| {
                cx.stop_propagation();
                this.play_or_pause(cx);
                if c.click_count() == 2 {
                    if this.full { this.close_full(cx) } else { this.show_full(w, cx) }
                }
            }))
            .children(body)
            .when(slow, |d| d.child(map::spot(div().id("video-waits"), "video-waits", words).role(Role::Status).aria_label(words).absolute().px(em(12.)).py(em(6.)).rounded(em(4.)).bg(theme::black(0.6)).text_color(gpui::white()).child(words)))
            .into_any_element())
    }

    /// The bar below: pause, the place, and how loud it is.
    pub(super) fn controls(&self, t: Theme, e: &Value, cx: &mut Context<Self>) -> Option<El> {
        let now = self.player.now.as_ref().filter(|n| n.key == key(e))?;
        let facts = now.reel.as_ref().map(|r| r.facts());
        let all = facts.map_or(0., |f| f.seconds);
        let at = now.aim.unwrap_or_else(|| now.clock.now()).min(if all > 0. { all } else { f64::MAX });
        let part = if all > 0. { (at / all) as f32 } else { 0. };
        let (sign, words) = if now.on { ("pause", "Pause") } else { ("play", "Go on") };
        let time = |id: &'static str, s: f64| { let s = spoken(s as u64); map::spot(div().id(id), id, s.clone()).flex_none().min_w(em(34.)).text_center().text_size(em(12.)).child(s) };
        let loud = self.player.volume.load(Ordering::Relaxed);
        let place = format!("Place in the video. {} of {}", spoken(at as u64), spoken(all as u64));
        let sound = facts.is_none_or(|f| f.sound);
        Some(div().track_focus(&self.player.bar).h(em(CONTROLS)).flex_none().px(em(12.)).flex().items_center().gap(em(8.)).bg(t.bar()).border_t_1().border_color(t.seam)
            .child(ui::square(t, "video-pause", sign, words, true, cx.listener(|this, _, _, cx| this.play_or_pause(cx))))
            .child(time("video-at", at))
            .child(self.knob(t, "video-place", place, Knob::Place, part, cx).flex_1())
            .child(time("video-length", all))
            .map(|d| if !sound || now.silent {
                let why = if sound { "No device for sound" } else { "No sound" };
                d.child(map::spot(div().id("video-silent"), "video-silent", why).flex_none().text_size(em(12.)).text_color(t.soft).child(why))
            } else {
                d.child(ui::square(t, "video-mute", if loud == 0 { "mute" } else { "loud" }, if loud == 0 { "Sound on" } else { "Mute" }, true, cx.listener(|this, _, _, cx| this.mute(cx))))
                    .child(self.knob(t, "video-volume", format!("Volume. {loud} percent"), Knob::Volume, loud as f32 / 100., cx).w(em(72.)).flex_none())
            })
            .into_any_element())
    }

    /// A line with a knob that the pointer and the arrow keys move.
    fn knob(&self, t: Theme, id: &'static str, words: String, knob: Knob, part: f32, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let place = self.player.places[knob as usize].clone();
        let seen = place.clone();
        let me = cx.entity().downgrade();
        map::spot(div().id(id), id, words.clone()).role(Role::Slider).aria_label(words).tab_index(0).relative().h(em(24.)).flex().items_center().cursor_pointer().rounded(em(4.))
            .border_1().border_color(gpui::transparent_black()).focus_visible(move |s| ui::ring(s, t.text))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, m: &gpui::MouseDownEvent, _, cx| {
                this.player.held = Some(knob);
                this.turn(knob, along(place.get(), m.position.x), cx);
            }))
            .on_key_down(cx.listener(move |this, k: &KeyDownEvent, _, cx| {
                let by = match k.keystroke.key.as_str() { "left" | "down" => -1., "right" | "up" => 1., _ => return };
                match knob {
                    Knob::Place => this.go_by(by * 5., cx),
                    Knob::Volume => {
                        let v = this.player.volume.load(Ordering::Relaxed) as f64 + by * 5.;
                        this.set_volume(v.max(0.) as u32, cx);
                    }
                }
                cx.stop_propagation();
            }))
            .child(div().w_full().h(em(4.)).rounded(em(2.)).bg(t.well).child(div().h_full().w(gpui::relative(part)).rounded(em(2.)).bg(t.text)))
            .child(div().absolute().left(gpui::relative(part)).ml(em(-6.)).size(em(12.)).rounded_full().bg(t.text).border_1().border_color(t.edge))
            .child(canvas(move |b, _, _| seen.set(b), move |_, _, window, _| {
                // The pointer may leave the line while it holds the knob. A
                // short press ends before the next frame, so this listens
                // always and not only while the knob is held.
                let (moves, ends) = (me.clone(), me);
                window.on_mouse_event(move |m: &MouseMoveEvent, phase, _, cx| if phase.bubble() {
                    let _ = moves.update(cx, |this, cx| if this.player.held == Some(knob) {
                        let b = this.player.places[knob as usize].get();
                        this.turn(knob, along(b, m.position.x), cx);
                    });
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| if phase.bubble() {
                    let _ = ends.update(cx, |this, cx| if this.player.held == Some(knob) { this.let_go(cx) });
                });
            }).absolute().inset_0())
    }

    /// The knob goes to a part of its line.
    fn turn(&mut self, knob: Knob, part: f64, cx: &mut Context<Self>) {
        match knob {
            Knob::Volume => self.set_volume((part * 100.).round() as u32, cx),
            Knob::Place => if let Some(now) = &mut self.player.now {
                now.aim = now.reel.as_ref().map(|r| part * r.facts().seconds);
                cx.notify();
            },
        }
    }

    /// A video goes to the place only now, so that it is not opened anew at
    /// every place on the way.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        self.player.held = None;
        if let Some(at) = self.player.now.as_mut().and_then(|n| n.aim.take()) {
            self.go_to(at, cx);
        }
        cx.notify();
    }
}

fn ask_for(path: &str, form: Form) -> Value {
    if let Form::Server(lines) = form {
        return json!({"op": "play", "path": path, "server": lines});
    }
    json!({"op": "play", "path": path, "original": form == Form::Original, "low": form == Form::Low})
}

fn form_words(v: &Value) -> String {
    if v["playing"] == "server" {
        return format!("Converted live by the server, {} by {}. It can read this video until you stop or choose Original.", v["width"], v["height"]);
    }
    let bytes = ui::size(v["size"].as_u64().unwrap_or(0));
    if v["playing"] == "copy" {
        format!("Smaller copy, {} by {}, {bytes}.", v["width"], v["height"])
    } else {
        format!("Original, {bytes}.")
    }
}
